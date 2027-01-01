//! ShowConnections (Vencord `src/plugins/showConnections`, GPL-3.0-or-later): a person's connected accounts as a row
//! of platform icons in the profile popout and the DM sidebar (and with `showOnModal` in the full profile), each with
//! its name as the tooltip; a click opens the account's page, or copies the name where there is none. With
//! `showGithubOrgs` a GitHub account is followed by the organisations it shows, which api.github.com is asked for once a
//! session when such an account is drawn. Not part of the pinned client.

use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, color};
use crate::net::{Request, ServiceBody};
use crate::plugins::State;
use dc_state::Id;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, ClipboardItem, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, img, px,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;

const ID: &str = "ShowConnections";
const ORGS_KEY: &str = "plugin-github-orgs:";
/// A page of the answer has 30.
const MAX_ORGS: usize = 30;

thread_local! {
    /// The organisations of the GitHub accounts drawn this session; `None` while the answer is on its way.
    static ORGS: RefCell<HashMap<String, Option<Vec<String>>>> = RefCell::default();
}

/// A GitHub user or organisation name: letters, digits and hyphens (a managed user's name also has an underscore).
fn github_login(name: &str) -> bool {
    (1..=39).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// The names in the answer of `GET /users/{name}/orgs`.
fn org_names(body: &Value) -> Vec<String> {
    body.as_array()
        .into_iter()
        .flatten()
        .filter_map(|org| org["login"].as_str())
        .filter(|login| github_login(login))
        .take(MAX_ORGS)
        .map(str::to_owned)
        .collect()
}

fn shows_orgs(state: &State) -> bool {
    state.is_on(ID) && state.value(ID, "showGithubOrgs") == Value::Bool(true)
}

/// `getSpacingPx`: Compact 4, Cozy 6, Roomy 8.
pub(super) fn spacing_px(spacing: i64) -> f32 {
    (spacing.clamp(0, 2) * 2 + 4) as f32
}

/// The settings that shape the row: icon size, spacing, and whether the full profile shows it.
fn read(state: &State) -> Option<(f32, f32, bool)> {
    state.is_on(ID).then(|| {
        (
            state.value(ID, "iconSize").as_f64().unwrap_or(32.) as f32,
            spacing_px(state.value(ID, "iconSpacing").as_i64().unwrap_or(1)),
            state.value(ID, "showOnModal") == Value::Bool(true),
        )
    })
}

impl Root {
    /// The organisations of a GitHub account, asked for the first time it is drawn (`GithubOrgIcons`).
    fn github_orgs(&self, account: &str) -> Vec<String> {
        if !github_login(account) || !crate::plugins::with(shows_orgs) {
            return Vec::new();
        }
        if let Some(known) = ORGS.with_borrow(|orgs| orgs.get(account).cloned()) {
            return known.unwrap_or_default();
        }
        ORGS.with_borrow_mut(|orgs| orgs.insert(account.to_owned(), None));
        let _ = self.requests.send(Request::PluginService {
            key: format!("{ORGS_KEY}{account}"),
            method: reqwest::Method::GET,
            url: format!("https://api.github.com/users/{account}/orgs"),
            bearer: None,
            body: ServiceBody::None,
            exchange: false,
        });
        Vec::new()
    }

    /// The answer with an account's organisations; none after a failure. True when the key was the plugin's.
    pub(in crate::ui) fn github_orgs_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(account) = key.strip_prefix(ORGS_KEY) else {
            return false;
        };
        let names = if body["ok"] == true {
            org_names(&body["body"])
        } else {
            Vec::new()
        };
        ORGS.with_borrow_mut(|orgs| orgs.insert(account.to_owned(), Some(names)));
        cx.notify();
        true
    }

    /// The row for `user`, or nothing. `modal`: the full profile, shown only with `showOnModal`.
    pub(in crate::ui) fn connections_row(
        &self,
        user: Id,
        modal: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if crate::plugins::bypassed() {
            return None;
        }
        let (size, gap, on_modal) = crate::plugins::with(read)?;
        if modal && !on_modal {
            return None;
        }
        let dark = !matches!(super::super::theme(), dc_tokens::Theme::Light);
        let accounts = self.connected_account_icons(user, dark, cx);
        if accounts.is_empty() {
            return None;
        }
        // Each account, and after a GitHub one its organisations under the same icon.
        let shown = accounts
            .into_iter()
            .flat_map(|(kind, name, verified, url, picture)| {
                let orgs = if kind == "github" {
                    self.github_orgs(&name)
                } else {
                    Vec::new()
                };
                let orgs: Vec<_> = orgs
                    .into_iter()
                    .map(|org| {
                        let page = format!("https://github.com/{org}");
                        (None, org, false, Some(page), picture.clone())
                    })
                    .collect();
                std::iter::once((Some(kind), name, verified, url, picture)).chain(orgs)
            });
        let icons = shown.enumerate().map(
            |(index, (kind, name, verified, url, picture))| {
                let tip = if kind.is_some() {
                    Body::Connection {
                        name: name.clone().into(),
                        verified,
                        link: url.is_some(),
                    }
                } else {
                    Body::Text(name.clone().into())
                };
                let loading = picture.is_none();
                let target = div()
                    .id(SharedString::from(format!("connection-{user}-{index}")))
                    .size(px(size))
                    .cursor_pointer()
                    // A placeholder square while the platform icon loads.
                    .when(loading, |this| {
                        this.rounded(px(4.)).bg(color("--background-mod-subtle"))
                    })
                    .children(picture.map(|picture| img(picture).size(px(size))))
                    .on_click(cx.listener(move |this, _, _, cx| match (&url, kind.as_deref()) {
                        (Some(url), Some(_)) if this.open_in_app(url, cx) => {}
                        (Some(url), _) => cx.open_url(url),
                        (None, Some("xbox")) => cx.open_url(&format!(
                            "https://www.xbox.com/en-US/play/user/{}",
                            dc_http::percent_encode(&name)
                        )),
                        (None, _) => {
                            cx.write_to_clipboard(ClipboardItem::new_string(name.clone()));
                            this.show_success_toast(dc_intl::tr("Copied to clipboard!").to_owned(), cx);
                        }
                    }));
                self.with_tip(
                    format!("connection-tip-{user}-{index}"),
                    Tip::body(tip, Side::Top),
                    target,
                    cx,
                )
                .into_any_element()
            },
        );
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(px(gap))
                .children(icons)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spacing_and_settings_read_as_the_original() {
        assert_eq!((spacing_px(0), spacing_px(1), spacing_px(2)), (4., 6., 8.));
        assert_eq!(read(&State::default()), None);
        let mut state = State::default();
        state.set_enabled(ID, true);
        assert_eq!(read(&state), Some((32., 6., true)));
        state.set_value(ID, "iconSize", &json!(20));
        state.set_value(ID, "showOnModal", &json!(false));
        assert_eq!(read(&state), Some((20., 6., false)));
    }

    #[test]
    fn organisations_are_asked_for_with_the_setting_and_read_as_names() {
        let mut state = State::default();
        assert!(!shows_orgs(&state));
        state.set_enabled(ID, true);
        assert!(shows_orgs(&state));
        state.set_value(ID, "showGithubOrgs", &json!(false));
        assert!(!shows_orgs(&state));
        assert!(github_login("some-body1"));
        for name in ["", "a/b", "a?b", "a.b", "..", &"a".repeat(40)] {
            assert!(!github_login(name), "{name}");
        }
        assert_eq!(
            org_names(&json!([{"login": "one"}, {"login": "../x"}, {"id": 1}, {"login": "two"}])),
            ["one", "two"]
        );
        assert!(org_names(&json!({"message": "Not Found"})).is_empty());
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::*;

    #[test]
    fn an_account_s_organisations_are_asked_for_once() {
        super::super::test_root::run(ID, |root, cx| {
            assert!(root.github_orgs("someone").is_empty());
            assert_eq!(
                ORGS.with_borrow(|orgs| orgs.get("someone").cloned()),
                Some(None)
            );
            let key = format!("{ORGS_KEY}someone");
            let answer = serde_json::json!({"ok": true, "body": [{"login": "one"}]});
            assert!(root.github_orgs_fetched(&key, &answer, cx));
            assert_eq!(root.github_orgs("someone"), ["one"]);
            assert!(!root.github_orgs_fetched("other", &answer, cx));
            crate::plugins::update_on_this_thread(|state| {
                state.set_value(ID, "showGithubOrgs", &Value::Bool(false));
            });
            assert!(root.github_orgs("someone").is_empty());
            assert!(root.github_orgs("another").is_empty());
            assert!(ORGS.with_borrow(|orgs| !orgs.contains_key("another")));
        });
    }
}

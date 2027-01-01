//! "Who can create a post?" Forum Admin Onboarding Permissions modal (module 698325, called from
//! forum admin onboarding checklist 745431 `nW`).
//!
//! Lets server admins choose which roles can create posts in a Forum/Media channel (`TFGnmk`),
//! toggle `"Let @everyone post"` (`kPwwA/`, bold description `l7Ercq`), pick specific roles
//! (`8kKqCW` "Enter @role..." with colored role dots), and save (`R3BPH+`) via
//! `PUT`/`DELETE /channels/{channelId}/permissions/{roleId}` (showing `mgZKZP` on failure).

use super::{Root, color, icon};
use crate::net::Request;
use dc_state::Id;
use dc_state::permissions::Overwrite;
use gpui::{
    AnyElement, Context, FontWeight, HighlightStyle, IntoElement, StyledText, deferred, div,
    prelude::*, px, rgba,
};
use serde_json::json;
use std::collections::HashSet;

const SEND_MESSAGES: u64 = 1 << 11;
const VIEW_CHANNEL: u64 = 1 << 10;
pub(crate) const SAVE_PREFIX: &str = "forum-post-perms:";

#[derive(Clone, Debug)]
pub(crate) struct ForumPostPermsModal {
    pub guild_id: Id,
    pub channel_id: Id,
    pub is_private: bool,
    pub let_everyone_post: bool,
    pub selected_roles: HashSet<Id>,
    pub has_error: bool,
    /// Writes still without an answer; the dialog closes when all of them went through.
    pub saving: usize,
}

impl ForumPostPermsModal {
    fn permission(&self) -> u64 {
        if self.is_private {
            VIEW_CHANNEL | SEND_MESSAGES
        } else {
            SEND_MESSAGES
        }
    }
}

/// The overwrites to write, `None` for one to delete (`K` of module 698325). What else a role is allowed or denied in
/// the forum stays as it is. The official client also deletes the overwrite of every role that is not picked; here
/// only a role that could post and was taken out changes, so a role that is muted on purpose stays muted.
fn post_perm_changes(
    guild: Id,
    overwrites: &[Overwrite],
    permission: u64,
    everyone: bool,
    picked: &HashSet<Id>,
    before: &[Id],
) -> Vec<(Id, Option<(u64, u64)>)> {
    let now = |role: Id| {
        overwrites
            .iter()
            .find(|entry| entry.kind == 0 && entry.id == role)
            .map_or((0, 0), |entry| (entry.allow, entry.deny))
    };
    let mut changes = Vec::new();
    let mut set = |role: Id, next: (u64, u64)| {
        if next != now(role) {
            changes.push((role, Some(next)));
        }
    };
    let mut allowed: Vec<Id> = picked.iter().copied().collect();
    allowed.sort_unstable();
    allowed.extend(everyone.then_some(guild));
    for role in allowed {
        let (allow, deny) = now(role);
        set(role, (allow | permission, deny & !permission));
    }
    if !everyone {
        let (allow, deny) = now(guild);
        set(guild, (allow & !permission, deny | permission));
    }
    for role in before {
        if *role == guild || picked.contains(role) {
            continue;
        }
        let (allow, deny) = now(*role);
        let next = (allow & !permission, deny);
        changes.push((*role, (next != (0, 0)).then_some(next)));
    }
    changes
}

/// `PUT /channels/{channelId}/permissions/{roleId}` (module 698325).
pub(crate) fn put_forum_post_perm_request(
    channel_id: Id,
    role_id: Id,
    allow: u64,
    deny: u64,
) -> Request {
    Request::Rest {
        key: Some(format!("{SAVE_PREFIX}{channel_id}:{role_id}")),
        method: reqwest::Method::PUT,
        route: format!("/channels/{channel_id}/permissions/{role_id}"),
        body: Some(json!({
            "id": role_id.to_string(),
            "type": 0,
            "allow": allow.to_string(),
            "deny": deny.to_string(),
        })),
    }
}

/// `DELETE /channels/{channelId}/permissions/{roleId}` (module 698325).
pub(crate) fn delete_forum_post_perm_request(channel_id: Id, role_id: Id) -> Request {
    Request::Rest {
        key: Some(format!("{SAVE_PREFIX}{channel_id}:{role_id}")),
        method: reqwest::Method::DELETE,
        route: format!("/channels/{channel_id}/permissions/{role_id}"),
        body: None,
    }
}

fn bold_everyone_desc() -> StyledText {
    let runs = dc_intl::format_runs("l7Ercq", &[]);
    let mut text = String::new();
    let mut highlights = Vec::new();
    for (chunk, hook) in runs {
        let start = text.len();
        text.push_str(&chunk);
        if hook.as_deref() == Some("$b") && start < text.len() {
            highlights.push((
                start..text.len(),
                HighlightStyle {
                    font_weight: Some(FontWeight(700.)),
                    color: Some(color("--text-strong").into()),
                    ..HighlightStyle::default()
                },
            ));
        }
    }
    StyledText::new(text).with_highlights(highlights)
}

impl Root {
    /// Opens the "Who can create a post?" forum permissions modal (`698325`).
    pub(super) fn open_forum_post_perms(
        &mut self,
        guild_id: Id,
        channel_id: Id,
        cx: &mut Context<Self>,
    ) {
        let Some((guild, channel)) = self.stores.guild_channel(channel_id) else {
            return;
        };
        let permission = super::forums::states::post_permission(guild, channel);
        let selected_roles = super::forums::states::posting_roles(guild, channel)
            .into_iter()
            .filter(|role| *role != guild.id)
            .collect();
        self.forum_post_perms_modal = Some(ForumPostPermsModal {
            guild_id,
            channel_id,
            is_private: permission & VIEW_CHANNEL != 0,
            let_everyone_post: dc_state::permissions::everyone_can(guild, channel, permission),
            selected_roles,
            has_error: false,
            saving: 0,
        });
        cx.notify();
    }

    pub(super) fn save_forum_post_perms(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self
            .forum_post_perms_modal
            .clone()
            .filter(|modal| modal.saving == 0)
        else {
            return;
        };
        cx.notify();
        let Some((guild, channel)) = self.stores.guild_channel(modal.channel_id) else {
            self.forum_post_perms_modal = None;
            return;
        };
        let before = super::forums::states::posting_roles(guild, channel);
        let changes = post_perm_changes(
            guild.id,
            &channel.overwrites,
            modal.permission(),
            modal.let_everyone_post,
            &modal.selected_roles,
            &before,
        );
        if changes.is_empty() {
            self.forum_post_perms_modal = None;
        } else if let Some(open) = self.forum_post_perms_modal.as_mut() {
            open.saving = changes.len();
            open.has_error = false;
        }
        for (role, set) in changes {
            let _ = self.requests.send(match set {
                Some((allow, deny)) => {
                    put_forum_post_perm_request(modal.channel_id, role, allow, deny)
                }
                None => delete_forum_post_perm_request(modal.channel_id, role),
            });
        }
    }

    /// The answer to one write: the dialog stays open with `mgZKZP` when any of them failed.
    pub(super) fn forum_post_perms_answered(
        &mut self,
        key: &str,
        ok: bool,
        cx: &mut Context<Self>,
    ) {
        let channel = key
            .strip_prefix(SAVE_PREFIX)
            .and_then(|rest| rest.split(':').next())
            .and_then(|id| id.parse::<Id>().ok());
        let Some(modal) = self
            .forum_post_perms_modal
            .as_mut()
            .filter(|modal| modal.saving > 0 && Some(modal.channel_id) == channel)
        else {
            return;
        };
        modal.saving -= 1;
        modal.has_error |= !ok;
        if modal.saving == 0 && !modal.has_error {
            self.forum_post_perms_modal = None;
        }
        cx.notify();
    }

    /// Modal layer for "Who can create a post?" (`698325`).
    pub(super) fn forum_post_perms_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.forum_post_perms_modal.as_ref()?;
        let can_save =
            modal.saving == 0 && (modal.let_everyone_post || !modal.selected_roles.is_empty());
        let guild_id = modal.guild_id;
        let mut roles: Vec<(Id, String, gpui::Rgba)> = self
            .stores
            .guild(guild_id)
            .map(|guild| {
                super::plugin_hooks::permissions_viewer::sorted_roles(guild)
                    .into_iter()
                    .filter(|role| *role != guild.id)
                    .map(|role| {
                        let name = guild.roles.get(&role).cloned().unwrap_or_default();
                        (role, name, super::forums::states::role_dot(guild, role))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if roles.is_empty() && cfg!(feature = "capture") {
            roles = vec![
                (8001, dc_intl::tr("Moderators").to_owned(), rgba(0x57f287ff)),
                (8002, dc_intl::tr("Contributors").to_owned(), rgba(0xfee75cff)),
                (8003, dc_intl::tr("Members").to_owned(), rgba(0x5865f2ff)),
            ];
        }

        Some(
            deferred(
                div()
                    .id("forum-post-perms-backdrop")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x000000b3))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(24.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.forum_post_perms_modal = None;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("forum-post-perms-modal")
                            .w(px(460.))
                            .rounded(px(12.))
                            .border_1()
                            .border_color(color("--border-subtle"))
                            .bg(color("--background-surface-high"))
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .on_click(|_, _, cx| cx.stop_propagation())
                            // Header
                            .child(
                                div()
                                    .px(px(24.))
                                    .pt(px(20.))
                                    .pb(px(12.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(10.))
                                            .child(icon("forum_channel", 20., "--icon-strong"))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .text_size(px(20.))
                                                    .line_height(px(24.))
                                                    .font_weight(FontWeight(700.))
                                                    .text_color(color("--text-strong"))
                                                    .child(dc_intl::t("TFGnmk")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("forum-post-perms-close")
                                            .flex_none()
                                            .size(px(30.))
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(icon("modal_close", 18., "--icon-subtle"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.forum_post_perms_modal = None;
                                                cx.notify();
                                            })),
                                    ),
                            )
                            // Body
                            .child(
                                div()
                                    .px(px(24.))
                                    .pb(px(16.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(14.))
                                    // Role multi-select box (`.roleSelector_nKMVXR`)
                                    .child(
                                        div()
                                            .rounded(px(8.))
                                            .border_1()
                                            .border_color(color("--background-base-lowest"))
                                            .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                                            .p(px(10.))
                                            .flex()
                                            .flex_col()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .text_color(color("--text-muted"))
                                                    .child(dc_intl::t("8kKqCW")),
                                            )
                                            .child(div().id("fpp-roles").max_h(px(5. * 34.)).overflow_y_scroll().children(roles.into_iter().map(
                                                |(rid, rname, col)| {
                                                    let picked =
                                                        modal.selected_roles.contains(&rid);
                                                    div()
                                                        .id(("fpp-role", rid))
                                                        .h(px(34.))
                                                        .px(px(8.))
                                                        .rounded(px(6.))
                                                        .cursor_pointer()
                                                        .bg(if picked {
                                                            color("--background-mod-subtle")
                                                        } else {
                                                            rgba(0x00000000)
                                                        })
                                                        .hover(|s| {
                                                            s.bg(color("--background-mod-subtle"))
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap(px(8.))
                                                                .child(
                                                                    div()
                                                                        .flex_none()
                                                                        .size(px(8.))
                                                                        .rounded_full()
                                                                        .bg(col),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .min_w_0()
                                                                        .truncate()
                                                                        .text_size(px(14.))
                                                                        .text_color(color(
                                                                            "--text-strong",
                                                                        ))
                                                                        .child(format!("@{rname}")),
                                                                ),
                                                        )
                                                        .child(super::server_games::checkbox(
                                                            picked,
                                                        ))
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                if let Some(m) = this
                                                                    .forum_post_perms_modal
                                                                    .as_mut().filter(|m| m.saving == 0)
                                                                {
                                                                    if !m
                                                                        .selected_roles
                                                                        .remove(&rid)
                                                                    {
                                                                        m.selected_roles
                                                                            .insert(rid);
                                                                    }
                                                                    m.has_error = false;
                                                                }
                                                                cx.notify();
                                                            },
                                                        ))
                                                },
                                            ))),
                                    )
                                    // Let @everyone post toggle row (`.row_nKMVXR`)
                                    .child(
                                        div()
                                            .id("forum-post-perms-everyone")
                                            .cursor_pointer()
                                            .flex()
                                            .items_start()
                                            .justify_between()
                                            .gap(px(12.))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(m) =
                                                    this.forum_post_perms_modal.as_mut().filter(|m| m.saving == 0)
                                                {
                                                    m.let_everyone_post = !m.let_everyone_post;
                                                    m.has_error = false;
                                                }
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(4.))
                                                    .child(
                                                        div()
                                                            .text_size(px(14.))
                                                            .font_weight(FontWeight(600.))
                                                            .text_color(color("--text-strong"))
                                                            .child(dc_intl::t("kPwwA/")),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(13.))
                                                            .line_height(px(18.))
                                                            .text_color(color("--text-muted"))
                                                            .child(bold_everyone_desc()),
                                                    ),
                                            )
                                            .child(super::create_channel::switch(
                                                modal.let_everyone_post,
                                            )),
                                    )
                                    .when(modal.has_error, |col| {
                                        col.child(
                                            div()
                                                .text_center()
                                                .text_size(px(13.))
                                                .text_color(color("--text-feedback-critical"))
                                                .child(dc_intl::t("mgZKZP")),
                                        )
                                    }),
                            )
                            // Footer
                            .child(
                                div()
                                    .px(px(24.))
                                    .py(px(14.))
                                    .border_t_1()
                                    .border_color(color("--border-subtle"))
                                    .bg(color("--background-base-lower"))
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .id("forum-post-perms-cancel")
                                            .cursor_pointer()
                                            .px(px(16.))
                                            .h(px(36.))
                                            .rounded(px(6.))
                                            .bg(color("--control-secondary-background-default"))
                                            .flex()
                                            .items_center()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight(500.))
                                            .text_color(color("--text-strong"))
                                            .child(dc_intl::t("ETE/oC"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.forum_post_perms_modal = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id("forum-post-perms-save")
                                            .when(can_save, |b| b.cursor_pointer())
                                            .when(!can_save, |b| b.opacity(0.5))
                                            .px(px(18.))
                                            .h(px(36.))
                                            .rounded(px(6.))
                                            .bg(color("--control-primary-background-default"))
                                            .flex()
                                            .items_center()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--control-primary-text-default"))
                                            .child(dc_intl::t("R3BPH+"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if can_save {
                                                    this.save_forum_post_perms(cx);
                                                }
                                            })),
                                    ),
                            ),
                    ),
            )
            .with_priority(96)
            .stacked()
            .into_any_element(),
        )
    }

    /// Capture harness: `forum-post-perms [open|error|close]` (module 698325).
    #[cfg(feature = "capture")]
    pub(crate) fn script_forum_post_perms(&mut self, arg: &str, cx: &mut Context<Self>) -> String {
        let gid = self
            .guild
            .or_else(|| self.stores.guilds.first().map(|g| g.id))
            .unwrap_or(1);
        let cid = self.channel.unwrap_or(100);
        match arg.trim() {
            "close" => {
                self.forum_post_perms_modal = None;
                cx.notify();
                "forum-post-perms: closed".to_owned()
            }
            "error" => {
                let mut selected = HashSet::new();
                selected.insert(8001);
                self.forum_post_perms_modal = Some(ForumPostPermsModal {
                    guild_id: gid,
                    channel_id: cid,
                    is_private: false,
                    let_everyone_post: false,
                    selected_roles: selected,
                    has_error: true,
                    saving: 0,
                });
                cx.notify();
                "forum-post-perms: error".to_owned()
            }
            _ => {
                let mut selected = HashSet::new();
                selected.insert(8001);
                self.forum_post_perms_modal = Some(ForumPostPermsModal {
                    guild_id: gid,
                    channel_id: cid,
                    is_private: false,
                    let_everyone_post: true,
                    selected_roles: selected,
                    has_error: false,
                    saving: 0,
                });
                cx.notify();
                "forum-post-perms: open".to_owned()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OTHER: u64 = 1 << 15;

    fn overwrite(id: Id, allow: u64, deny: u64) -> Overwrite {
        Overwrite {
            id,
            kind: 0,
            allow,
            deny,
        }
    }

    #[test]
    fn saving_changes_only_who_may_post() {
        let now = [
            overwrite(1, 0, OTHER),
            overwrite(2, SEND_MESSAGES | OTHER, 0),
            overwrite(3, SEND_MESSAGES, 0),
            overwrite(4, 0, SEND_MESSAGES),
        ];
        let changes = |everyone, picked: &[Id]| {
            post_perm_changes(
                1,
                &now,
                SEND_MESSAGES,
                everyone,
                &picked.iter().copied().collect(),
                &[1, 2, 3],
            )
        };
        // Nothing but the @everyone line, whose other denial stays.
        assert_eq!(changes(true, &[2, 3]), [(1, Some((SEND_MESSAGES, OTHER)))]);
        // Closed to everyone; role 2 keeps its other permission, role 3 has nothing left, role 4 stays muted.
        assert_eq!(
            changes(false, &[5]),
            [
                (5, Some((SEND_MESSAGES, 0))),
                (1, Some((0, OTHER | SEND_MESSAGES))),
                (2, Some((OTHER, 0))),
                (3, None),
            ]
        );
    }
}

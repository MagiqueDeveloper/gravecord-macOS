//! The response to accepting an invitation or entering a server preview can
//! start an application instead of joining a server. See modules 212455,
//! 778858, 840336, 461888 and 408213. A draft does not imply submission.
use super::join_request_page::{JoinRequestModal, JoinRequestStatus};
use super::{Root, invite};
use dc_state::Id;
use dc_state::guild_join_requests::{APPROVED, REJECTED, SUBMITTED};
use gpui::Context;
use serde_json::{Value, json};

pub(super) fn invite_application(body: &Value) -> bool {
    let flags = body["flags"].as_u64().unwrap_or_default();
    flags & (invite::IS_APPLICATION_BYPASS | invite::IS_GUEST_INVITE) == 0 && manual(&body["guild"])
}

fn manual(guild: &Value) -> bool {
    let has = |name: &str| {
        guild["features"]
            .as_array()
            .is_some_and(|fs| fs.iter().any(|feature| feature.as_str() == Some(name)))
    };
    has("MEMBER_VERIFICATION_MANUAL_APPROVAL") && has("MEMBER_VERIFICATION_GATE_ENABLED")
}

fn id(value: &Value) -> Option<Id> {
    value
        .as_str()
        .and_then(|text| text.parse().ok())
        .or_else(|| value.as_u64())
}

fn status(status: Option<&str>) -> Option<JoinRequestStatus> {
    match status {
        Some(SUBMITTED) => Some(JoinRequestStatus::Submitted),
        Some(REJECTED) => Some(JoinRequestStatus::Rejected),
        Some("STARTED") => Some(JoinRequestStatus::Incomplete),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Member,
    Form,
    Status(JoinRequestStatus),
}

fn next_step(body: &Value, state: Option<&str>) -> Next {
    if state == Some(APPROVED)
        || body["flags"].as_u64().unwrap_or_default()
            & (invite::IS_APPLICATION_BYPASS | invite::IS_GUEST_INVITE)
            != 0
    {
        return Next::Member;
    }
    match status(state) {
        Some(JoinRequestStatus::Incomplete) => Next::Form,
        Some(known) => Next::Status(known),
        None if body["show_verification_form"] == true
            || (invite_application(body) && body["member_verification_form"].is_object()) =>
        {
            Next::Form
        }
        _ => Next::Member,
    }
}

impl Root {
    /// The same predicate the invite card and Discover use. A server in
    /// preview is not a membership. Ignore stale applications after joining.
    pub(super) fn own_application(&self, guild: Id) -> Option<JoinRequestStatus> {
        if self.stores.guild(guild).is_some_and(|g| !g.my_pending) && !self.is_lurking_guild(guild)
        {
            return None;
        }
        let request = self.stores.join_requests.get_request(guild)?;
        status(request.application_status.as_deref())
    }

    pub(super) fn show_application_status(
        &mut self,
        guild: Id,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(status) = self.own_application(guild) else {
            return false;
        };
        let request = self.stores.join_requests.get_request(guild);
        self.join_request_modal = Some(JoinRequestModal {
            guild_id: Some(guild),
            guild_name: name.or_else(|| self.stores.guild(guild).map(|g| g.name.clone())),
            status,
            rejection_reason: request.and_then(|r| r.rejection_reason.clone()),
            can_reapply: true,
            confirm: None,
            reason_editor: None,
            submitting: false,
            ineligible_alert: false,
        });
        cx.notify();
        true
    }

    /// Store only a request the server actually returned for this account.
    /// Neither looking up an invite nor clicking Apply sends form responses.
    pub(super) fn remember_application(&mut self, guild: Id, request: &Value) -> bool {
        if !request.is_object()
            || request["application_status"].as_str().is_none()
            || id(&request["guild_id"]).is_some_and(|id| id != guild)
            || id(&request["user_id"])
                .zip(self.stores.current_user.as_ref())
                .is_some_and(|(user, me)| user != me.id)
        {
            return false;
        }
        self.stores.dispatch(
            "USER_GUILD_JOIN_REQUEST_UPDATE",
            &json!({
                "guildId": guild.to_string(), "request": request,
            }),
        );
        true
    }

    /// Called on *successful* join responses only. Return true when no
    /// GUILD_CREATE should be awaited and no member settings should be sent.
    pub(super) fn follow_application(
        &mut self,
        body: &Value,
        guild: Option<Id>,
        code: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        let request = &body["join_request"];
        let Some(guild) = guild
            .or_else(|| id(&body["guild"]["id"]))
            .or_else(|| id(&body["guild_id"]))
            .or_else(|| id(&request["guild_id"]))
        else {
            return false;
        };
        if body["flags"].as_u64().unwrap_or_default()
            & (invite::IS_APPLICATION_BYPASS | invite::IS_GUEST_INVITE)
            != 0
        {
            return false;
        }
        let seen = self.remember_application(guild, request);
        let state = if seen {
            request["application_status"].as_str()
        } else if body["show_verification_form"] == true {
            self.stores
                .join_requests
                .get_request(guild)
                .and_then(|req| req.application_status.as_deref())
        } else {
            None
        };
        let next = next_step(body, state);
        if next == Next::Member {
            return false;
        }

        if self.pending_join == Some(guild) {
            self.pending_join = None;
        }
        if self.discover.awaiting_guild == Some(guild) {
            self.discover.awaiting_guild = None;
        }
        let name = body["guild"]["name"]
            .as_str()
            .or_else(|| body["name"].as_str())
            .map(str::to_owned);
        match next {
            Next::Form => {
                let form = &body["member_verification_form"];
                let manual = seen
                    || manual(&body["guild"])
                    || manual(body)
                    || self.stores.guild(guild).is_none();
                self.open_guild_form(
                    guild,
                    name,
                    code,
                    manual,
                    form.is_object().then_some(form),
                    cx,
                );
            }
            Next::Status(_) => {
                self.show_application_status(guild, name, cx);
            }
            Next::Member => unreachable!(),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invitation_is_a_draft_until_the_server_confirms_submission() {
        let body = json!({"show_verification_form": true});
        assert_eq!(next_step(&body, None), Next::Form);
        assert_eq!(next_step(&Value::Null, Some("STARTED")), Next::Form);
        assert_eq!(next_step(&body, Some("STARTED")), Next::Form);
        assert_eq!(
            next_step(&body, Some("SUBMITTED")),
            Next::Status(JoinRequestStatus::Submitted)
        );
        assert_eq!(
            next_step(&body, Some("REJECTED")),
            Next::Status(JoinRequestStatus::Rejected)
        );
        assert_eq!(next_step(&body, Some("APPROVED")), Next::Member);
        assert_eq!(next_step(&Value::Null, None), Next::Member);
        assert_eq!(status(Some("UNKNOWN")), None);
    }

    #[test]
    fn ordinary_roles_guest_and_bypass_invites_do_not_start_applications() {
        let mut body = json!({"guild":{"features":["MEMBER_VERIFICATION_GATE_ENABLED"]},
            "member_verification_form":{"form_fields":[]}});
        assert!(!invite_application(&body));
        assert_eq!(next_step(&body, None), Next::Member);
        body["guild"]["features"]
            .as_array_mut()
            .unwrap()
            .push(json!("MEMBER_VERIFICATION_MANUAL_APPROVAL"));
        assert!(invite_application(&body));
        assert_eq!(next_step(&body, None), Next::Form);
        for flag in [invite::IS_APPLICATION_BYPASS, invite::IS_GUEST_INVITE] {
            body["flags"] = json!(flag);
            assert!(!invite_application(&body));
            assert_eq!(next_step(&body, None), Next::Member);
        }
    }
}

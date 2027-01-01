//! What the main view does for the accounts beside the open one (`crate::other_accounts`): it says which are listened
//! for, shows what they hear, keeps their counts for the account list, and draws the switches of Manage Accounts and
//! of Settings > Notifications.

use super::account_switcher::Account;
use super::logout::RootEvent;
use super::settings::streamer::concealed_tag;
use super::{Root, color, create_channel};
use crate::notifications::Notice;
use crate::other_accounts::{Heard, News, Switches};
use dc_state::{Id, notifications::DeviceSettings};
use gpui::{AnyElement, Context, FontWeight, IntoElement, SharedString, div, prelude::*, px};
use std::time::Duration;

/// How long after READY the other accounts connect: the start of the open one comes first.
const AFTER_READY: Duration = Duration::from_secs(5);

/// What a message of another account does on this device: a notification, the message sound, a flash of the taskbar
/// button. The switches are the open account's; the message was let through by its own account's rules already.
fn presented(device: &DeviceSettings, window_focused: bool) -> (bool, bool, bool) {
    if device.quiet_mode {
        return (false, false, false);
    }
    let desktop = device.desktop && !device.streamer_notifications;
    (
        desktop,
        device.message_sound && !device.streamer_sounds,
        desktop && device.taskbar_flash && !window_focused,
    )
}

/// Whether the open account has it already: its own message, or one in the channel in front of the person.
fn seen_here(heard: &Heard, open: Option<Id>, channel: Option<Id>, window_focused: bool) -> bool {
    open == Some(heard.author) || (window_focused && channel == Some(heard.channel))
}

impl Root {
    /// Tells the shell which accounts to listen for, when that changed. `connected`: the open account's session is new,
    /// so its start comes first.
    pub(super) fn watch_accounts(&mut self, connected: bool, cx: &mut Context<Self>) {
        self.load_accounts();
        let open = self.stores.current_user.as_ref().map(|user| user.id);
        let accounts = &self.account_switcher.accounts.users;
        let known = accounts.iter().map(|account| (account.id, account.status != 0));
        let wanted = Switches::load().wanted(known, open);
        self.account_switcher
            .waiting
            .retain(|id, _| wanted.contains(id));
        if wanted == self.account_switcher.watched {
            return;
        }
        self.account_switcher.watched.clone_from(&wanted);
        cx.emit(RootEvent::WatchAccounts {
            accounts: wanted,
            delay: if connected { AFTER_READY } else { Duration::ZERO },
        });
        cx.notify();
    }

    pub(super) fn set_account_notifications(&mut self, on: bool, cx: &mut Context<Self>) {
        let mut switches = Switches::load();
        switches.enabled = on;
        switches.save();
        self.watch_accounts(false, cx);
        cx.notify();
    }

    fn toggle_account_notifications(&mut self, id: Id, cx: &mut Context<Self>) {
        let mut switches = Switches::load();
        let on = switches.account(id);
        switches.set_account(id, !on);
        switches.save();
        self.watch_accounts(false, cx);
        cx.notify();
    }

    /// The account left the list: its session ends and its switch goes. Before its login is forgotten, so that no
    /// renewed one is stored after that.
    pub(super) fn forget_account_notifications(&mut self, id: Id, cx: &mut Context<Self>) {
        let mut switches = Switches::load();
        if !switches.account(id) {
            switches.set_account(id, true);
            switches.save();
        }
        self.watch_accounts(false, cx);
    }

    pub(super) fn other_account_news(&mut self, account: Id, news: News, cx: &mut Context<Self>) {
        // A session that is being closed can have said something still.
        if !self.account_switcher.watched.contains(&account) {
            return;
        }
        match news {
            News::Message(heard) => self.notify_other_account(account, *heard, cx),
            News::Read(channel) => self.clear_place_notifications((Some(account), channel)),
            News::Mentions(0) => {
                self.account_switcher.waiting.remove(&account);
                cx.notify();
            }
            News::Mentions(count) => {
                self.account_switcher.waiting.insert(account, count);
                cx.notify();
            }
            News::Refused => self.account_refused(account, cx),
        }
    }

    fn notify_other_account(&mut self, account: Id, heard: Heard, cx: &mut Context<Self>) {
        let open = self.stores.current_user.as_ref().map(|user| user.id);
        if seen_here(&heard, open, self.channel, self.notification_focused) {
            return;
        }
        let device = self.notification_device();
        let (desktop, sound, flash) = presented(&device, self.notification_focused);
        if sound {
            self.notification_sound_for_message(Some(heard.message), "message1", cx);
        }
        if flash {
            self.notification_runtime.flash(true);
        }
        if !desktop {
            return;
        }
        let account_line = self
            .account_shown_name(account)
            .map(|(username, _)| dc_intl::msg!("accounts.notification-for", username = username));
        let notice = Notice {
            account: Some(account),
            account_line,
            channel: heard.channel,
            message: heard.message,
            title: heard.title,
            body: heard.body,
        };
        self.show_with_icon(notice, heard.icon, cx);
    }

    /// What the open account's own messages may do: nothing while its switch in the list of accounts is off.
    pub(super) fn own_notification_device(&self) -> DeviceSettings {
        let mut device = self.notification_device();
        let open = self.stores.current_user.as_ref().map(|user| user.id);
        device.quiet_mode |= open.is_some_and(|open| Switches::load().silences(open));
        device
    }

    /// An account's name in the list, and whether Streamer Mode shortened it.
    fn account_shown_name(&self, id: Id) -> Option<(String, bool)> {
        let accounts = &self.account_switcher.accounts.users;
        let account = accounts.iter().find(|account| account.id == id)?;
        let hide = self.streamer_hides_personal();
        Some(
            match concealed_tag(&account.username, &account.discriminator, hide) {
                Some(tag) => (tag, true),
                None => (account.username.clone(), false),
            },
        )
    }

    /// A click on another account's notification: that account opens, and the channel with it.
    pub(super) fn other_account_clicked(&mut self, account: Id, channel: Id, cx: &mut Context<Self>) {
        if self.stores.current_user.as_ref().map(|user| user.id) == Some(account) {
            self.open_notification_channel(channel, cx);
        } else {
            cx.emit(RootEvent::OpenInAccount { account, channel });
        }
    }

    /// This session was opened for `channel`: it opens as soon as it is known.
    pub fn open_when_known(&mut self, channel: Id) {
        self.account_switcher.opens = Some(channel);
    }

    /// READY has the servers' channels, its supplement (`last`) the private ones.
    pub(super) fn open_waiting_channel(&mut self, last: bool, cx: &mut Context<Self>) {
        let Some(channel) = self.account_switcher.opens else {
            return;
        };
        let private = &self.stores.private_channels;
        let known = self.stores.guild_of_channel(channel).is_some()
            || private.iter().any(|known| known.id == channel);
        if known || last {
            self.account_switcher.opens = None;
        }
        if known {
            self.open_notification_channel(channel, cx);
        }
    }

    /// The mentions waiting in an account of the list.
    pub(super) fn account_count(&self, id: Id) -> Option<AnyElement> {
        let count = *self.account_switcher.waiting.get(&id)?;
        Some(super::quickswitcher::mention_badge(count).ml_auto().into_any_element())
    }

    /// Manage Accounts: the switch for all, and below it one for each account.
    pub(super) fn account_notifications_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = Switches::load().enabled;
        div()
            .mt(px(16.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(dc_intl::tr("Notifications from All Accounts")),
                            )
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .line_height(px(18.))
                                    .text_color(color("--text-subtle"))
                                    .child(dc_intl::tr("Also get notifications from your other accounts on this device. Each one stays connected in the background.")),
                            ),
                    )
                    .child(
                        div()
                            .id("manage-account-notifications")
                            .cursor_pointer()
                            .child(create_channel::switch(on))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_account_notifications(!on, cx);
                            })),
                    ),
            )
            .children(self.account_notification_rows("manage", cx))
            .into_any_element()
    }

    /// A row for each account with its own switch, the open one too, while the switch for all is on.
    pub(super) fn account_notification_rows(
        &self,
        place: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let switches = Switches::load();
        if !switches.enabled {
            return None;
        }
        let accounts: &[Account] = &self.account_switcher.accounts.users;
        let rows = accounts.iter().map(|account| {
            let id = account.id;
            let (shown, concealed) = self.account_shown_name(id).unwrap_or_default();
            let name = div().min_w(px(0.)).truncate().child(shown);
            div()
                .h(px(40.))
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(14.))
                .line_height(px(18.))
                .text_color(color("--text-default"))
                .child(self.account_avatar(account, 24., cx))
                .child(div().flex_1().min_w(px(0.)).child(self.streamer_tip(
                    format!("{place}-account-notifications-streamer-{id}"),
                    concealed,
                    name,
                    cx,
                )))
                .child(
                    div()
                        .id(SharedString::from(format!("{place}-account-notifications-{id}")))
                        .cursor_pointer()
                        .child(create_channel::switch(switches.account(id)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_account_notifications(id, cx);
                        })),
                )
        });
        let rows: Vec<_> = rows.collect();
        Some(div().flex().flex_col().children(rows).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(author: Id, channel: Id) -> Heard {
        Heard {
            channel,
            message: 900,
            author,
            title: "Ada".to_owned(),
            body: "hello".to_owned(),
            icon: "https://cdn.discordapp.com/embed/avatars/0.png".to_owned(),
        }
    }

    #[test]
    fn the_device_s_switches_hold_for_every_account() {
        let device = DeviceSettings::default();
        assert_eq!(presented(&device, false), (true, true, true));
        assert_eq!(presented(&device, true), (true, true, false), "no flash in front of the person");
        let quiet = DeviceSettings { quiet_mode: true, ..device };
        assert_eq!(presented(&quiet, false), (false, false, false));
        let streaming = DeviceSettings { streamer_notifications: true, ..device };
        assert_eq!(presented(&streaming, false), (false, true, false));
        let silent = DeviceSettings { message_sound: false, ..device };
        assert_eq!(presented(&silent, false), (true, false, true));
        let sound_only = DeviceSettings { desktop: false, ..device };
        assert_eq!(presented(&sound_only, false), (false, true, false));
    }

    #[test]
    fn what_the_open_account_has_in_front_of_it_is_not_told_twice() {
        assert!(seen_here(&heard(1, 40), Some(1), None, false), "its own message");
        assert!(seen_here(&heard(2, 40), Some(1), Some(40), true), "the channel is open and in front");
        assert!(!seen_here(&heard(2, 40), Some(1), Some(40), false));
        assert!(!seen_here(&heard(2, 40), Some(1), Some(41), true));
    }

    #[cfg(feature = "capture")]
    mod view {
        use super::*;
        use crate::net::{Request, RequestQueue, request_channel};
        use gpui::{AppContext, Entity, VisualTestContext};
        use serde_json::json;
        use std::{cell::RefCell, rc::Rc};

        const ME: Id = 1;
        const DM: Id = 40;

        type Events = Rc<RefCell<Vec<RootEvent>>>;

        fn root(
            cx: &mut gpui::TestAppContext,
        ) -> (Entity<Root>, Events, RequestQueue, &mut VisualTestContext) {
            let (requests, queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let cx = cx.add_empty_window();
            let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
            let events = Events::default();
            let seen = events.clone();
            cx.update(|_, cx| {
                cx.subscribe(&root, move |_, event: &RootEvent, _| {
                    seen.borrow_mut().push(match event {
                        RootEvent::WatchAccounts { accounts, delay } => RootEvent::WatchAccounts {
                            accounts: accounts.clone(),
                            delay: *delay,
                        },
                        RootEvent::OpenInAccount { account, channel } => RootEvent::OpenInAccount {
                            account: *account,
                            channel: *channel,
                        },
                        _ => return,
                    });
                })
                .detach();
            });
            root.update_in(cx, |root, _, _| {
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": "1", "username": "me"},
                        "user_settings_proto": "",
                        "private_channels": [{"id": "40", "type": 1, "recipients": [{"id": "5", "username": "b"}]}],
                    }),
                );
                root.load_accounts();
                root.account_switcher.accounts = Default::default();
                for (id, name) in [(ME, "me"), (2, "second"), (3, "third")] {
                    root.account_switcher.accounts.seen(&dc_state::User {
                        id,
                        username: name.to_owned(),
                        discriminator: "0".to_owned(),
                        ..Default::default()
                    });
                }
                root.notification_focused = false;
            });
            (root, events, queue, cx)
        }

        fn watched(events: &Events) -> Vec<(Vec<Id>, Duration)> {
            let events = events.take().into_iter();
            events
                .filter_map(|event| match event {
                    RootEvent::WatchAccounts { accounts, delay } => Some((accounts, delay)),
                    _ => None,
                })
                .collect()
        }

        #[gpui::test]
        fn the_switches_say_whom_the_shell_listens_for(cx: &mut gpui::TestAppContext) {
            let (root, events, _queue, cx) = root(cx);
            Switches::default().save();
            let mut told = |step: &dyn Fn(&mut Root, &mut Context<Root>)| {
                root.update_in(cx, |root, _, cx| step(root, cx));
                cx.run_until_parked();
                watched(&events)
            };
            assert!(told(&|root, cx| root.watch_accounts(true, cx)).is_empty(), "off by default");
            let on = told(&|root, cx| root.set_account_notifications(true, cx));
            assert_eq!(on, [(vec![2, 3], Duration::ZERO)]);
            assert!(told(&|root, cx| root.watch_accounts(true, cx)).is_empty(), "a reconnect changes nothing");
            assert_eq!(told(&|root, cx| root.toggle_account_notifications(3, cx)), [(vec![2], Duration::ZERO)]);
            assert_eq!(told(&|root, cx| root.toggle_account_notifications(3, cx)), [(vec![2, 3], Duration::ZERO)]);
            // A login that is refused ends that account's session alone, and the list asks to log in again.
            assert_eq!(told(&|root, cx| root.other_account_news(2, News::Refused, cx)), [(vec![3], Duration::ZERO)]);
            told(&|root, _| {
                let status: Vec<u8> = root.account_switcher.accounts.users.iter().map(|a| a.status).collect();
                assert_eq!(status, [2, 0, 2]);
            });
            let removed = told(&|root, cx| {
                root.account_switcher.accounts.remove(3);
                root.forget_account_notifications(3, cx);
            });
            assert_eq!(removed, [(vec![], Duration::ZERO)]);
            // The open account has a switch as well, which silences it alone. The switches are the process's: an
            // account that no other test has.
            const ALONE: Id = 4711;
            told(&|root, cx| {
                root.stores.current_user.as_mut().expect("signed in").id = ALONE;
                assert!(!root.own_notification_device().quiet_mode);
                root.toggle_account_notifications(ALONE, cx);
                assert!(root.own_notification_device().quiet_mode);
                assert!(!root.notification_device().quiet_mode, "the others still notify");
                // With the switch for all off the list is gone, and what it said with it.
                root.set_account_notifications(false, cx);
                assert!(!root.own_notification_device().quiet_mode);
            });
            Switches::default().save();
        }

        #[gpui::test]
        fn a_message_of_another_account_names_it_and_goes_when_it_is_read(cx: &mut gpui::TestAppContext) {
            let (root, _events, mut queue, cx) = root(cx);
            root.update_in(cx, |root, _, cx| {
                root.account_switcher.watched = vec![2];
                let message = |channel| News::Message(Box::new(heard(5, channel)));
                root.other_account_news(2, message(DM), cx);
                {
                    let (notice, _) = &root.notify_icons["notify-icon:900:2"];
                    assert_eq!(notice.place(), (Some(2), DM));
                    assert_eq!(notice.account_line.as_deref(), Some("For second"));
                    assert_eq!((notice.title.as_str(), notice.body.as_str()), ("Ada", "hello"));
                }
                // An account that is not listened for any more has nothing to say.
                root.other_account_news(3, message(DM), cx);
                assert_eq!(root.notify_icons.len(), 1);
                // The open account reads the same channel: the other one has not.
                root.clear_channel_notifications(DM);
                assert_eq!(root.notify_icons.len(), 1);
                root.other_account_news(2, News::Read(DM), cx);
                assert!(root.notify_icons.is_empty());

                root.other_account_news(2, News::Mentions(4), cx);
                assert_eq!(root.account_switcher.waiting.get(&2), Some(&4));
                assert!(root.account_count(2).is_some() && root.account_count(3).is_none());
                root.other_account_news(2, News::Mentions(0), cx);
                assert!(root.account_count(2).is_none());
            });
            // Nothing is acknowledged for it: the picture is all that is asked for.
            while let Some(request) = queue.try_recv() {
                assert!(matches!(request, Request::Image { .. }));
            }
        }

        #[gpui::test]
        fn a_click_opens_the_account_and_then_the_channel(cx: &mut gpui::TestAppContext) {
            let (root, events, _queue, cx) = root(cx);
            root.update_in(cx, |root, _, cx| root.other_account_clicked(2, 77, cx));
            cx.run_until_parked();
            let clicked = events.take();
            assert!(matches!(clicked[..], [RootEvent::OpenInAccount { account: 2, channel: 77 }]));
            // The session opened for it: the channel comes with READY or its supplement.
            root.update_in(cx, |root, _, cx| {
                root.open_when_known(77);
                root.open_waiting_channel(false, cx);
                assert_eq!(root.account_switcher.opens, Some(77), "it can still come");
                root.open_waiting_channel(true, cx);
                assert_eq!(root.account_switcher.opens, None);
                assert_ne!(root.channel, Some(DM));
                root.open_when_known(DM);
                root.open_waiting_channel(false, cx);
                assert_eq!((root.account_switcher.opens, root.channel), (None, Some(DM)));
            });
        }

        #[gpui::test]
        fn a_click_on_the_open_account_s_own_opens_the_channel_here(cx: &mut gpui::TestAppContext) {
            let (root, events, _queue, cx) = root(cx);
            root.update_in(cx, |root, _, cx| {
                root.other_account_clicked(ME, DM, cx);
                assert_eq!(root.channel, Some(DM));
            });
            cx.run_until_parked();
            assert!(events.take().is_empty());
        }
    }
}

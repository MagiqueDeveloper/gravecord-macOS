//! IRememberYou (`src/equicordplugins/iRememberYou/index.tsx`, GPL-3.0-or-later):
//! persists local backups of DM partners, guild owners, and guild members across accounts,
//! with a searchable contact list and JSON export inside the plugin settings card.
//! The people are held, read and written by a thread of their own (`plugins/i_remember_you.rs`).

use super::super::Root;
use super::super::color;
use crate::editor::Editor;
use crate::plugins::State;
use crate::plugins::i_remember_you::{
    Batch, Counts, DIRECT, FILE, GUILD_MEMBER_LIMIT, Match, OLD_KEY, SEND_MEMBERS, SYNC_MEMBERS, Seen,
    SeenServer, Store,
};
use dc_state::Id;
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::*, px,
};
use std::cell::RefCell;
use std::sync::Arc;
use std::thread::JoinHandle;

const ID: &str = "IRememberYou";
/// The rows the list shows.
const ROWS: usize = 40;

/// What is kept while the plugin is on.
#[derive(Default)]
struct Kept {
    store: Option<Store>,
    /// The thread of the store before, which may still be writing.
    closing: Option<JoinHandle<()>>,
    search: Option<Entity<Editor>>,
    /// The rows shown, with the text and the revision they were found for; `None` before the first search is done.
    rows: Option<(String, u64, Vec<Match>)>,
    searching: bool,
    /// What an earlier version kept in `storage.json` was looked for while the plugin was off.
    moved: bool,
}

thread_local! {
    static KEPT: RefCell<Kept> = RefCell::default();
}

pub(in crate::ui) fn on() -> bool {
    !crate::plugins::bypassed() && crate::plugins::with(read_in)
}

fn read_in(state: &State) -> bool {
    state.is_on(ID)
}

/// The run may write its file: never in tests, and a harness run only when it keeps its settings
/// (`GRAVECORD_STORAGE_WRITE=1`), as `storage.json`.
fn writes() -> bool {
    !cfg!(test)
        && (!crate::storage::is_capture_run()
            || std::env::var("GRAVECORD_STORAGE_WRITE").as_deref() == Ok("1"))
}

fn open(after: Option<JoinHandle<()>>) -> Store {
    let path = crate::storage::data_dir().map(|dir| dir.join(FILE));
    Store::open(path.filter(|_| !cfg!(test)), writes(), OLD_KEY, after)
}

/// Runs `f` with the store, which opens with its first use. Not for a plugin that is off.
fn with_store<R>(f: impl FnOnce(&Store) -> R) -> R {
    KEPT.with_borrow_mut(|kept| {
        let closing = &mut kept.closing;
        f(kept.store.get_or_insert_with(|| open(closing.take())))
    })
}

/// The people and servers saved, for the memory report; nothing while the plugin is off.
pub(in crate::ui) fn i_remember_you_counts() -> Counts {
    KEPT.with_borrow(|kept| kept.store.as_ref().map(Store::counts).unwrap_or_default())
}

/// The users a message mentions (the original's `/<@!?(?<id>\d{17,23})>/g`).
fn mentioned(content: &str) -> impl Iterator<Item = Id> + '_ {
    content.split("<@").skip(1).filter_map(|rest| {
        let (id, _) = rest.strip_prefix('!').unwrap_or(rest).split_once('>')?;
        ((17..=23).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| id.parse().ok())
            .flatten()
    })
}

/// A person for the list. As in the original, a bot is nobody to remember.
fn seen(user: &dc_state::User, place: &Arc<str>) -> Option<Seen> {
    (!user.bot).then(|| Seen {
        id: user.id,
        username: user.username.clone(),
        tag: user.display_name().to_owned(),
        avatar: user.avatar.clone().unwrap_or_default(),
        place: place.clone(),
    })
}

fn place_in(guild: &dc_state::Guild) -> Arc<str> {
    dc_intl::msg!("plugin.i-remember-you.member-in", name = guild.name).into()
}

impl Root {
    /// The server with its owner and the first `limit` members known of it. Reading them here shows nothing, so a
    /// change of one is no reason to draw (`GuildMembers::known`).
    fn i_remember_you_see_guild(&self, batch: &mut Batch, guild: &dc_state::Guild, limit: usize) {
        let place = place_in(guild);
        let owner = guild.owner_id.and_then(|id| self.stores.users.get(&id));
        let members = self.stores.members.known(guild.id);
        batch.people.extend(owner.and_then(|owner| seen(owner, &place)));
        batch
            .people
            .extend(members.iter().take(limit).filter_map(|member| seen(&member.user, &place)));
        batch.keep.extend(guild.owner_id);
        batch.servers.push(SeenServer {
            id: guild.id,
            name: guild.name.clone(),
            owner: guild.owner_id,
            owner_tag: owner.map_or_else(String::new, |owner| owner.display_name().to_owned()),
            members: members.iter().take(GUILD_MEMBER_LIMIT).map(|member| member.user.id).collect(),
        });
    }

    /// Snapshots DM recipients and guild owners/members into the local IRememberYou backup. `whole`: they come from
    /// the session, so those the list may let go are known.
    pub(in crate::ui) fn i_remember_you_sync_all(&self, whole: bool) {
        if !on() {
            return;
        }
        let mut batch = Batch {
            at_ms: chrono::Utc::now().timestamp_millis(),
            whole,
            ..Batch::default()
        };
        let direct: Arc<str> = DIRECT.into();
        for user in self.stores.private_channels.iter().filter_map(|dm| self.stores.dm_recipient(dm)) {
            batch.keep.insert(user.id);
            batch.people.extend(seen(user, &direct));
        }
        let friends = self.stores.relationships.iter().filter(|(_, kind)| **kind == 1);
        batch.keep.extend(friends.map(|(id, _)| *id));
        for guild in &self.stores.guilds {
            self.i_remember_you_see_guild(&mut batch, guild, SYNC_MEMBERS);
        }
        with_store(|store| store.see(batch));
    }

    /// Sync Now. What the start cache shows before the session is there may miss a new friend, so nobody is let go then.
    fn i_remember_you_sync_now(&self) {
        self.i_remember_you_sync_all(!self.hydrated_from_cache);
    }

    /// The original's `onMessagePreSend`: who is answered and who is mentioned; here also the DM partner, or the
    /// server the message goes to.
    pub(in crate::ui) fn i_remember_you_record_channel(&self, channel_id: Id, content: &str) {
        if !on() {
            return;
        }
        let mut batch = Batch {
            at_ms: chrono::Utc::now().timestamp_millis(),
            ..Batch::default()
        };
        let guild = self.guild_of_channel(channel_id).and_then(|id| self.stores.guild(id));
        let place = guild.map_or_else(|| DIRECT.into(), place_in);
        let mut channels = self.stores.private_channels.iter();
        let partner = channels
            .find(|channel| channel.id == channel_id)
            .and_then(|dm| self.stores.dm_recipient(dm));
        let answered = self.replying.as_ref().map(|message| message.author.id);
        let named = answered.into_iter().chain(mentioned(content));
        for user in partner.into_iter().chain(named.filter_map(|id| self.stores.users.get(&id))) {
            batch.keep.insert(user.id);
            batch.people.extend(seen(user, &place));
        }
        if let Some(guild) = guild {
            self.i_remember_you_see_guild(&mut batch, guild, SEND_MEMBERS);
        }
        with_store(|store| store.see(batch));
    }

    /// Each frame: turned on in a session, the plugin records what the account has (the original's `start`); turned
    /// off, what it kept is let go. A list an earlier version left in `storage.json`, which is held whole in memory,
    /// goes to its file once, with the plugin off too.
    pub(in crate::ui) fn i_remember_you_prepare(&self) {
        let holds = KEPT.with_borrow(|kept| kept.store.is_some());
        if on() {
            let started = self.stores.current_user.is_some() && !self.hydrated_from_cache;
            if !holds && started {
                self.i_remember_you_sync_all(true);
            }
        } else if holds {
            KEPT.with_borrow_mut(|kept| {
                let closing = kept.store.take().and_then(Store::close);
                *kept = Kept {
                    closing,
                    moved: kept.moved,
                    ..Kept::default()
                };
            });
        } else {
            KEPT.with_borrow_mut(|kept| {
                if !std::mem::replace(&mut kept.moved, true)
                    && writes()
                    && crate::storage::shared(OLD_KEY).is_some()
                {
                    kept.closing = open(kept.closing.take()).close();
                }
            });
        }
    }

    /// Has the list's rows found again when the text or the people changed.
    fn i_remember_you_search(&self, query: &str, cx: &mut Context<Self>) {
        let revision = i_remember_you_counts().revision;
        let wait = KEPT.with_borrow_mut(|kept| {
            let shown = kept.rows.as_ref();
            if kept.searching || shown.is_some_and(|(text, at, _)| text == query && *at == revision) {
                return None;
            }
            let wait = kept.store.as_ref()?.search(query.to_owned(), ROWS);
            kept.searching = true;
            Some(wait)
        });
        let Some(wait) = wait else {
            return;
        };
        let query = query.to_owned();
        cx.spawn(async move |this, cx| {
            let found = wait.await;
            KEPT.with_borrow_mut(|kept| {
                kept.searching = false;
                if let Ok(found) = found
                    && kept.store.is_some()
                {
                    kept.rows = Some((query, found.revision, found.rows));
                }
            });
            // The next frame searches again if the text went on meanwhile.
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// Says `done` once the store has done what was asked of it so far.
    fn i_remember_you_after(&self, done: &'static str, cx: &mut Context<Self>) {
        let wait = with_store(Store::reached);
        cx.spawn(async move |this, cx| {
            let _ = wait.await;
            let _ = this.update(cx, |this, cx| {
                this.put_app_toast(done.to_owned(), true, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::ui) fn i_remember_you_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let search = KEPT.with_borrow(|kept| kept.search.clone()).unwrap_or_else(|| {
            let editor = cx.new(|cx| {
                let mut e = Editor::new(super::super::editor_style(), cx);
                e.set_placeholder(dc_intl::tr("Search saved users by name, ID, or context...").to_owned());
                e
            });
            KEPT.with_borrow_mut(|kept| kept.search = Some(editor.clone()));
            editor
        });
        let query = search.read(cx).text().to_owned();
        self.i_remember_you_search(&query, cx);
        let counts = i_remember_you_counts();
        let (user_count, guild_count) = (counts.users, counts.servers);
        let rows = KEPT.with_borrow(|kept| kept.rows.as_ref().map(|(_, _, rows)| rows.clone()));
        let none_found = rows.as_ref().is_some_and(Vec::is_empty);
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(color("--text-muted"))
                            .child(dc_intl::msg!("plugin.i-remember-you.saved-users-servers", user_count = user_count, guild_count = guild_count)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                super::action_chip("iry-sync", dc_intl::tr("Sync Now"), true, false).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        if on() {
                                            this.i_remember_you_sync_now();
                                            this.i_remember_you_after(
                                                dc_intl::tr("Updated contact backup."),
                                                cx,
                                            );
                                        }
                                    }),
                                ),
                            )
                            .child(
                                super::action_chip("iry-copy", dc_intl::tr("Copy JSON"), false, false).on_click(
                                    cx.listener(|_, _, _, cx| {
                                        if !on() {
                                            return;
                                        }
                                        let text = with_store(Store::text);
                                        cx.spawn(async move |this, cx| {
                                            let Ok(json) = text.await else {
                                                return;
                                            };
                                            let _ = this.update(cx, |this, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(json));
                                                this.put_app_toast(
                                                    dc_intl::tr("Copied backup JSON to clipboard.").to_owned(),
                                                    true,
                                                    cx,
                                                );
                                            });
                                        })
                                        .detach();
                                    }),
                                ),
                            )
                            .child(
                                super::action_chip("iry-clear", dc_intl::tr("Clear"), false, false).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        if on() {
                                            with_store(Store::clear);
                                            this.i_remember_you_after(
                                                dc_intl::tr("Cleared saved IRememberYou data."),
                                                cx,
                                            );
                                        }
                                    }),
                                ),
                            ),
                    ),
            )
            .child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(color("--input-background-default"))
                    .border_1()
                    .border_color(color("--input-border-default"))
                    .child(search),
            )
            .child(
                div()
                    .id("iry-list-scroll")
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(none_found, |this| {
                        this.child(
                            div()
                                .py(px(12.))
                                .text_size(px(12.))
                                .text_color(color("--text-muted"))
                                .child(dc_intl::tr("No saved users match your filter.")),
                        )
                    })
                    .children(rows.into_iter().flatten().map(|u| {
                        let uid = u.id.to_string();
                        div()
                            .id(SharedString::from(format!("iry-row-{}", u.id)))
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(6.))
                            .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-default"))
                                            .truncate()
                                            .child(format!("{} (@{})", u.tag, u.username)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(color("--text-muted"))
                                            .truncate()
                                            .child(format!("{} • {}", u.id, u.place)),
                                    ),
                            )
                            .child(
                                super::action_chip(
                                    SharedString::from(format!("iry-id-{}", u.id)),
                                    dc_intl::tr("Copy ID"),
                                    false,
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            uid.clone(),
                                        ));
                                        this.put_app_toast(dc_intl::msg!("plugin.i-remember-you.copied-id", uid = uid), true, cx);
                                    },
                                )),
                            )
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_disables_i_remember_you() {
        let mut state = State::default();
        assert!(!read_in(&state));
        state.set_enabled(ID, true);
        assert!(read_in(&state));
    }

    /// Only what the original's pattern takes: 17 to 23 digits between `<@` or `<@!` and `>`.
    #[test]
    fn the_mentioned_users_of_a_message() {
        let content = "<@12345678901234567> hi <@!123456789012345678>, <@&123456789012345679> <@1> <@1234567890123456789";
        let ids: Vec<Id> = mentioned(content).collect();
        assert_eq!(ids, [12345678901234567, 123456789012345678]);
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::super::test_root;
    use super::*;
    use crate::plugins::i_remember_you::MEMBER_LIMIT;

    const DM: Id = 30;

    fn reached() {
        with_store(Store::reached).blocking_recv().unwrap();
    }

    fn saved(query: &str) -> Vec<(Id, String)> {
        let found = with_store(|store| store.search(query.to_owned(), ROWS)).blocking_recv().unwrap();
        let mut rows: Vec<(Id, String)> = found.rows.into_iter().map(|row| (row.id, row.place)).collect();
        rows.sort();
        rows
    }

    /// The first frame after the plugin came on records the account's people and servers, and the first one after it
    /// went off lets them go. What it read of the servers does not count as shown.
    #[test]
    fn it_records_when_it_comes_on_and_lets_go_when_it_goes_off() {
        test_root::run(ID, |root, cx| {
            let member = |name: &str| {
                serde_json::json!({"guild_id": "40", "members": [{"user": {"id": "50", "username": name}, "roles": []}]})
            };
            root.stores.dispatch("GUILD_MEMBERS_CHUNK", &member("cleo"));
            assert_eq!(i_remember_you_counts(), Counts::default());
            root.i_remember_you_prepare();
            reached();
            let place = dc_intl::msg!("plugin.i-remember-you.member-in", name = "Guild");
            let direct = || DIRECT.to_owned();
            let all = [(20, direct()), (21, direct()), (50, place)];
            assert_eq!(saved("")[saved("").len() - 3..], all);
            assert_eq!(i_remember_you_counts().servers, 1);
            let rows = root.mem_report_rows(cx);
            let row = rows.iter().find(|row| row.name == "plugins.remembered_people").unwrap();
            assert!(row.size.items >= 3 && row.size.bytes > 0);
            let revision = root.stores.members.revision();
            root.stores.dispatch("GUILD_MEMBERS_CHUNK", &member("cleo2"));
            assert_eq!(root.stores.members.revision(), revision);
            crate::plugins::update_on_this_thread(|state| state.set_enabled(ID, false));
            root.i_remember_you_prepare();
            assert_eq!(i_remember_you_counts(), Counts::default());
            assert!(KEPT.with_borrow(|kept| kept.store.is_none()));
        });
    }

    /// Sync Now over what the start cache shows adds people and lets nobody go; in the session the list keeps to its
    /// limit.
    #[test]
    fn sync_now_lets_nobody_go_before_the_session_is_there() {
        test_root::run(ID, |root, _| {
            let place: Arc<str> = "Guild".into();
            let people = (1_000..1_000 + MEMBER_LIMIT as Id + 5).map(|id| Seen {
                id,
                username: "old".to_owned(),
                tag: String::new(),
                avatar: String::new(),
                place: place.clone(),
            });
            let old = Batch { at_ms: 1, people: people.collect(), ..Batch::default() };
            with_store(|store| store.see(old));
            let count = || {
                reached();
                i_remember_you_counts().users
            };
            root.hydrated_from_cache = true;
            root.i_remember_you_sync_now();
            let before = count();
            assert!(before > MEMBER_LIMIT + 5);
            root.hydrated_from_cache = false;
            root.i_remember_you_sync_now();
            assert!(count() < before);
        });
    }

    /// A sent message saves who it mentions, a bot not.
    #[test]
    fn a_sent_message_saves_whom_it_mentions() {
        test_root::run(ID, |root, _| {
            let members = [("12345678901234567", false), ("12345678901234568", true)]
                .map(|(id, bot)| serde_json::json!({"user": {"id": id, "username": "dora", "bot": bot}, "roles": []}));
            root.stores
                .dispatch("GUILD_MEMBERS_CHUNK", &serde_json::json!({"guild_id": "40", "members": members}));
            // A direct message: the server they are both in is not looked at.
            root.i_remember_you_record_channel(DM, "hi <@12345678901234567> and <@!12345678901234568>");
            let named: Vec<Id> = saved("dora").into_iter().map(|(id, _)| id).collect();
            assert_eq!(named, [12_345_678_901_234_567]);
        });
    }
}

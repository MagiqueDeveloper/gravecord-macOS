use super::{
    Best, Person, Typed, compare_with, fold, listed_people, people, plain, plain_skeleton, skeleton_of, writers,
};
use crate::autocomplete::{self, EmojiQuery, channel_results, match_sort, rank_members};
use crate::confusables::SKELETON;
use crate::members::Member;
use crate::{Channel, Guild, Id, Stores, User};
use serde_json::json;

/// Numbers that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % end
    }

    fn one_of<'a, T: ?Sized>(&mut self, all: &[&'a T]) -> &'a T {
        all[self.below(all.len())]
    }

    /// A name: a few letters that meet often, now and then characters that are hard to compare.
    fn name(&mut self) -> String {
        const PLAIN: [&str; 26] = [
            "a", "b", "e", "l", "m", "n", "o", "r", "s", "A", "B", "M", "O", "S", "I", "i", "0", "1", "|", "`", "\"",
            "%", " ", "-", "_", ",",
        ];
        const HARD: [&str; 36] = [
            "\u{e9}", "e\u{301}", "\u{130}", "\u{131}", "\u{df}", "\u{1e9e}", "\u{212a}", "\u{3a3}", "\u{3c3}",
            "\u{3c2}", "\u{301}", "\u{323}", "\u{34f}", "\u{591}", "\u{5d0}", "\u{622}", "\u{627}\u{653}", "\u{430}",
            "\u{41e}", "\u{ff21}", "\u{1f600}", "\u{200d}", "\u{fe0f}", "\u{ac01}", "\u{1100}\u{1161}", "\u{11a8}",
            "\u{304c}", "\u{304b}\u{3099}", "\u{4e00}", "\u{1d400}", "\u{fb01}", "\u{1c5}", "\u{2126}", "\u{f900}",
            "\u{9c7}\u{9be}", "\u{0}",
        ];
        let hard = [0, 0, 0, 1, 3][self.below(5)];
        let length = [0, 1, 2, 3, 5, 8, 13, 40, 90][self.below(9)];
        let mut name = String::new();
        for _ in 0..length {
            if self.below(8) < hard {
                name.push_str(self.one_of(&HARD));
            } else if self.below(400) == 0 {
                name.push(char::from_u32(self.below(0x11_0000) as u32).unwrap_or('\u{fffd}'));
            } else {
                name.push_str(self.one_of(&PLAIN));
            }
        }
        name
    }

    /// Something typed that has a chance to be in `name`.
    fn query(&mut self, name: &str) -> String {
        let chars: Vec<char> = name.chars().collect();
        if chars.is_empty() || self.below(6) == 0 {
            return self.name();
        }
        let from = self.below(chars.len());
        let to = from + self.below(chars.len() - from + 1);
        let part: String = chars[from..to].iter().collect();
        match self.below(6) {
            0 => part.to_uppercase(),
            1 => plain::strip_marks(&part),
            2 => plain::skeleton(&part),
            3 => part.replace([' ', '-', '_'], ""),
            4 => chars.iter().filter(|_| self.below(3) == 0).collect(),
            _ => part,
        }
    }
}

#[test]
fn every_character_folds_as_before() {
    for byte in 0..128u8 {
        let c = char::from(byte).to_ascii_lowercase();
        let known = plain_skeleton(byte.to_ascii_lowercase()).map_or(c.to_string(), str::to_owned);
        assert_eq!(known, plain::skeleton(&c.to_string()), "{c:?}");
    }
    for (c, other) in SKELETON {
        assert_eq!(skeleton_of(*c), Some(*other));
    }
    for c in '\0'..=char::MAX {
        for text in [format!("{c}"), format!("a{c}\u{301}b")] {
            assert_eq!(autocomplete::strip_marks(&text), plain::strip_marks(&text), "{c:?}");
            assert_eq!(autocomplete::skeleton(&text), plain::skeleton(&text), "{c:?}");
        }
        assert_eq!(skeleton_of(c).is_some(), SKELETON.binary_search_by_key(&c, |known| known.0).is_ok());
    }
}

#[test]
fn names_score_as_before() {
    let mut dice = Dice(0x9e37_79b9);
    let mut matched = 0;
    for _ in 0..60_000 {
        let name = dice.name();
        let query = dice.query(&name);
        let what = || format!("{query:?} in {name:?}");
        assert_eq!(autocomplete::strip_marks(&name), plain::strip_marks(&name), "{name:?}");
        assert_eq!(autocomplete::skeleton(&name), plain::skeleton(&name), "{name:?}");
        assert_eq!(fold(&name), plain::fold_text(&name), "{name:?}");
        let typed = Typed::new(&query);
        let score = plain::score_string(&query, &name);
        matched += usize::from(score > 0.);
        assert_eq!(typed.name(&name).to_bits(), score.to_bits(), "{}", what());
        let score = plain::score_user_candidate(&plain::UserQuery::new(&query), &name);
        assert_eq!(typed.person(&name).to_bits(), score.to_bits(), "{}", what());
        let emoji = EmojiQuery::new(&query);
        assert_eq!(emoji.matches(&name), plain::emoji_matches(&name, &query), "{}", what());
        for used in [None, Some(50.), Some(333.)] {
            let score = plain::emoji_score(&name, &query, used);
            assert_eq!(emoji.score(&name, used).to_bits(), score.to_bits(), "{}", what());
        }
        let rank = plain::match_rank(&name, &query);
        assert_eq!(autocomplete::rank(&name, &query).to_bits(), rank.to_bits(), "{}", what());
    }
    assert!(matched > 20_000, "{matched}");
}

#[test]
fn lists_keep_their_order() {
    let mut dice = Dice(0x5eed);
    for round in 0..1_500 {
        let mut names: Vec<String> = (0..dice.below(90)).map(|_| dice.name()).collect();
        // Equal names, and names that differ only in their case.
        for _ in 0..names.len() / 4 {
            let name = names[dice.below(names.len())].clone();
            names.push(if dice.below(2) == 0 { name.to_uppercase() } else { name });
        }
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let like = if names.is_empty() { "" } else { dice.one_of(&names) };
        let query = dice.query(like);
        assert_eq!(match_sort(&names, &query), plain::match_sort(&names, &query), "{query:?}");

        let users: Vec<(User, Option<&str>)> = names
            .iter()
            .enumerate()
            .map(|(id, name)| {
                let user = User {
                    id: id as Id,
                    username: (*name).to_owned(),
                    global_name: (dice.below(2) == 0).then(|| dice.one_of(&names).to_owned()),
                    ..User::default()
                };
                (user, (dice.below(3) == 0).then(|| dice.one_of(&names)))
            })
            .collect();
        let members: Vec<(&User, Option<&str>)> = users.iter().map(|(user, nick)| (user, *nick)).collect();
        let query = if dice.below(20) == 0 { round.to_string() } else { query };
        for limit in [0, 3, 10, 200] {
            let ranked = rank_members(&query, &members, limit);
            assert_eq!(ranked, plain::rank_members(&query, &members, limit), "{query:?}");
        }

        let channels: Vec<Channel> = names
            .iter()
            .enumerate()
            .filter_map(|(id, name)| {
                let kind = [0, 2, 4, 5, 13, 15][dice.below(6)];
                let parent = (dice.below(2) == 0).then(|| dice.below(names.len()).to_string());
                Channel::from_value(&json!({"id": id.to_string(), "type": kind, "name": name, "position": dice.below(9), "parent_id": parent}))
            })
            .collect();
        let guild = Guild {
            channels,
            ..Guild::default()
        };
        for voice in [false, true] {
            let found = channel_results(&guild, &query, voice, None, |_| true);
            let mut wanted: Vec<(Id, f64)> = plain::ordered_channels(&guild)
                .into_iter()
                .filter_map(|id| {
                    let channel = guild.channels.iter().find(|channel| channel.id == id)?;
                    let is_voice = match channel.kind {
                        crate::ChannelKind::Text | crate::ChannelKind::Other(5 | 15) => false,
                        crate::ChannelKind::Voice | crate::ChannelKind::Other(13) => true,
                        _ => return None,
                    };
                    let score = plain::channel_score(&query, &channel.name);
                    (is_voice == voice && score > 0.).then_some((id, score))
                })
                .collect();
            wanted.sort_by(|a, b| b.1.total_cmp(&a.1));
            let found: Vec<(Id, f64)> = found.iter().map(|hit| (hit.id, hit.score)).collect();
            assert_eq!(found, wanted, "{query:?}");
        }

        let mut best = Best::default();
        for (at, name) in names.iter().enumerate() {
            best.push([1., 1.5, 10.][dice.below(3)], *name, at);
        }
        let mut wanted: Vec<(f64, &str, usize)> = best.0.iter().map(|one| (one.score, names[one.item], one.item)).collect();
        wanted.sort_by(|a, b| {
            b.0.total_cmp(&a.0).then_with(|| plain::fold_text(a.1).cmp(&plain::fold_text(b.1)))
        });
        let limit = [0, 1, 5, 40, 100][dice.below(5)];
        let kept = dice.below(4) + 1;
        let listed: Vec<usize> = best.first(limit, |at| at % kept == 0).iter().map(|one| one.item).collect();
        let wanted: Vec<usize> = wanted.iter().map(|one| one.2).filter(|at| at % kept == 0).take(limit).collect();
        assert_eq!(listed, wanted);
    }
}

#[test]
fn people_are_found_as_before() {
    let mut dice = Dice(0xb10d);
    for _ in 0..1_200 {
        let mut stores = Stores::default();
        let names: Vec<String> = (0..12).map(|_| dice.name()).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let user = |id: usize, dice: &mut Dice| User {
            id: id as Id,
            username: dice.one_of(&names).to_owned(),
            global_name: (dice.below(2) == 0).then(|| dice.one_of(&names).to_owned()),
            ..User::default()
        };
        for id in 0..15 {
            if dice.below(3) > 0 {
                stores.users.insert(id as Id, user(id, &mut dice));
            }
            if dice.below(4) == 0 {
                stores.relationships.insert(id as Id, dice.below(4) as u64);
            }
            if dice.below(4) == 0 {
                stores.relationship_nicknames.insert(id as Id, dice.one_of(&names).to_owned());
            }
            if dice.below(8) == 0 {
                stores.ignored.insert(id as Id);
            }
        }
        for guild in 0..4 {
            stores.guilds.push(Guild {
                id: 100 + guild,
                ..Guild::default()
            });
            for _ in 0..dice.below(12) {
                let id = dice.below(20);
                let nick = (dice.below(2) == 0).then(|| dice.one_of(&names).to_owned());
                let member = Member::from_value_with_user(&json!({"nick": nick}), user(id, &mut dice));
                stores.members.upsert(100 + guild, member);
            }
        }
        let dms: Vec<_> = (0..4)
            .map(|dm| json!({"id": (500 + dm).to_string(), "type": 1, "recipient_ids": [dice.below(20).to_string()]}))
            .collect();
        for dm in &dms {
            stores.add_private_channel(dm);
        }
        stores.current_user = (dice.below(2) == 0).then(|| user(3, &mut dice));
        let like = dice.one_of(&names);
        for query in [dice.query(like), dice.query(like), "7".to_owned(), "07".to_owned(), "+7".to_owned()] {
            for only in [None, Some(100), Some(102), Some(999)] {
                let found: Vec<Person> = people(&stores, Some(&query), only);
                assert_eq!(found, plain::people(&stores, &query, only, only), "{query:?} {only:?}");
            }
        }
        for only in [None, Some(101)] {
            let found: Vec<(Id, bool)> = people(&stores, None, only).iter().map(|one| (one.id, one.friend)).collect();
            assert_eq!(found, plain::everyone(&stores, only));
        }
    }
}

#[test]
fn very_long_names_and_queries_are_compared_too() {
    let long = "Ab-\u{e9} ".repeat(20_000);
    for (query, name) in [
        (long.as_str(), long.as_str()),
        (&long[..200], &long),
        ("zzz", &long),
        (&long, "ab"),
        ("ab\u{e9}ab", &long),
    ] {
        let typed = Typed::new(query);
        assert_eq!(typed.name(name), plain::score_string(query, name));
        assert_eq!(typed.person(name), plain::score_user_candidate(&plain::UserQuery::new(query), name));
        assert_eq!(match_sort(&[name], query), plain::match_sort(&[name], query));
    }
    assert!(compare_with(&long, &long, fold).is_eq());
}

#[test]
fn a_name_scores_by_how_it_matches() {
    let score = |query: &str, name: &str| Typed::new(query).name(name);
    assert_eq!(score("general-chat", "general-chat"), 10.);
    assert_eq!(score("general", "general-chat"), 9.);
    assert_eq!(score("generalchat", "general-chat"), 8.);
    assert_eq!(score("ral-ch", "general-chat"), 7.);
    assert_eq!(score("ralch", "general-chat"), 6.);
    assert_eq!(score("gncht", "general-chat"), 5. * (5. / 12.));
    assert_eq!(score("xyz", "general-chat"), 0.);
    assert_eq!(score("cafe", "caf\u{e9}-lounge"), 9.);
}

fn someone(id: Id, username: &str, global_name: Option<&str>) -> User {
    User {
        id,
        username: username.to_owned(),
        global_name: global_name.map(str::to_owned),
        ..User::default()
    }
}

#[test]
fn a_message_search_finds_a_servers_people_by_every_name() {
    let mut stores = Stores::default();
    let mut join = |guild: Id, user: User, nick: Option<&str>| {
        if stores.guild(guild).is_none() {
            stores.guilds.push(Guild {
                id: guild,
                ..Guild::default()
            });
        }
        let member = Member::from_value_with_user(&json!({ "nick": nick }), user);
        stores.members.upsert(guild, member);
    };
    join(100, someone(1, "river", Some("Zo\u{eb} Example")), Some("Captain"));
    join(200, someone(1, "river", Some("Zo\u{eb} Example")), Some("Navigator"));
    join(200, someone(2, "riverside", None), None);
    let bot = User {
        bot: true,
        discriminator: "4821".into(),
        ..someone(3, "My Bot", None)
    };
    join(100, bot, None);
    stores.users.insert(4, someone(4, "rivers", None));
    stores.current_user = Some(someone(5, "riverman", None));
    let found = |query: &str, wrote: &[Id]| -> Vec<(Id, f64)> {
        writers(&stores, query, 100, wrote).iter().map(|one| (one.id, one.score)).collect()
    };
    // The username, the global name without its mark, the nickname here and the one elsewhere.
    for query in ["riv", "zoe", "capt", "naviga"] {
        assert_eq!(found(query, &[]), [(1, 10.)], "{query}");
    }
    // Someone of another server counts once a message of theirs is loaded here, the account itself too.
    assert_eq!(found("river", &[4, 5]), [(1, 10.), (4, 10.), (5, 10.)]);
    assert_eq!(found("my bot#48", &[]), [(3, 10.)]);
    assert_eq!(found("my bot#49", &[]), []);
}

#[test]
fn a_list_of_people_puts_names_that_start_alike_first() {
    let all = [
        someone(1, "maria", None),
        someone(2, "anna", Some("\u{c9}mile")),
        someone(3, "tamar", None),
        someone(4, "smalls", None),
        someone(5, "marc", None),
    ];
    let people = || all.iter().map(|user| (user, (user.id == 3).then_some("Marble")));
    let boost = |id: Id| if id == 5 { 2. } else { 1. };
    let found = |query: &str, limit: usize| -> Vec<Id> {
        listed_people(query, people(), boost, limit).iter().map(|one| one.item).collect()
    };
    assert_eq!(found("mar", 10), [5, 3, 1]);
    // An accent in a name does not matter, one that was typed does.
    assert_eq!(found("em", 10), [2]);
    assert_eq!(found("\u{e9}m", 10), [2]);
    // The letters in order are enough where nothing starts with them.
    assert_eq!(found("ml", 10), [2, 3, 4]);
    assert_eq!(found("", 2), [5, 2]);
}

#[test]
fn a_person_is_found_by_their_best_name() {
    let mut stores = Stores::default();
    let user = User {
        id: 7,
        username: "an_alice".into(),
        global_name: Some("Alice Example".into()),
        ..User::default()
    };
    stores.users.insert(7, user);
    let mut found = |nickname: &str, query: &str| {
        stores.relationship_nicknames.insert(7, nickname.to_owned());
        let found = people(&stores, Some(query), None);
        found.first().map(|person| person.name.clone().into_owned())
    };
    assert_eq!(found("Alice Friend", "alice").as_deref(), Some("Alice Friend"));
    assert_eq!(found("Alice Friend", "example").as_deref(), Some("Alice Example"));
    assert_eq!(found("an_alias", "an_").as_deref(), Some("an_alice"));
    assert_eq!(found("Alice Friend", "friend").as_deref(), Some("Alice Friend"));
    assert_eq!(found("", "friend"), None);
}

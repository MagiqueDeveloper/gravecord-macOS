//! The order of the `/` list (module 264322's `er` and `ea`). With text after the slash the list is module 131057's:
//! every command whose name, options, description or application matches, scored as `COMMAND_OR_APPLICATION`, the
//! best score first, then the most used (module 26909), then by name, 20 at most. With nothing after it the list is
//! module 255397's: the applications by name and the built-ins last, each by command name, under the five most used
//! (`XC`'s Frequently Used section).
//!
//! How much a command was used comes from the synced `applicationCommandFrecency` (field 7 of settings-proto 2) with
//! this client's own uses on top, which are kept in local storage and not written back to the account.

use super::slash::{BUILT_IN_APP, Cmd};
use dc_state::Id;
use dc_state::frecency::{Usage, weight};
use serde_json::{Value, json};
use std::cmp::Ordering;

/// The Frequently Used section's id (`FRECENCY` of module 73510).
pub(super) const FREQUENT: &str = "-2";
/// Its name (`+cGVV6`).
pub(super) const FREQUENT_NAME: &str = "Frequently Used";
/// Rows module 131057 lists for a query (`m.slice(0, 20)`).
const QUERY_LIMIT: usize = 20;
/// Rows of the Frequently Used section (`splice(0, 5)` in `XC`).
const FREQUENT_LIMIT: usize = 5;
/// `numFrequentlyItems` of module 26909's `Frecency`.
const FREQUENTLY_ITEMS: usize = 100;
/// `maxSamples` of module 283047.
const MAX_SAMPLES: usize = 10;
/// `computeBonus` of module 26909 (1), over the 100 module 283047 divides it by.
const BONUS: f64 = 0.01;
/// Field 7 of `FrecencyUserSettings` (module 803805): `ApplicationCommandFrecency`, whose `application_commands` is a
/// `map<string, FrecencyItem>` at field 1, as the emoji maps are.
pub(super) const APPLICATION_COMMAND_FRECENCY: u64 = 7;
/// Local storage of this client's uses, by account: `{ "<user id>": [{ key, totalUses, recentUses }] }`.
pub(super) const USES_KEY: &str = "ApplicationCommandUses";

/// What module 664929's `Yn` keeps of the text after the slash: the text up to a `name:` option or the fourth word,
/// without trailing spaces, and whether something was cut off or the text ended in a space.
#[derive(Debug, PartialEq)]
pub(super) struct Query {
    pub text: String,
    pub space_ended: bool,
}

pub(super) fn query(typed: &str) -> Query {
    let mut space_ended = false;
    let mut text = typed;
    if let Some(colon) = typed.find(':') {
        match typed[..colon].rfind(' ') {
            Some(space) => {
                text = &typed[..space];
                space_ended = true;
            }
            None => text = &typed[..colon],
        }
    }
    let mut parts: Vec<&str> = text.split(' ').take(4).collect();
    if parts.len() > 3 {
        space_ended = true;
        parts.pop();
    }
    let mut text = parts.join(" ");
    if typed.len() > text.len() || text.ends_with(' ') {
        space_ended = true;
        text = text.trim_end().to_owned();
    }
    Query { text, space_ended }
}

/// `fuzzysearch` (module 91871): every UTF-16 unit of `needle` in `haystack`, in order.
fn fuzzy(needle: &str, haystack: &str) -> bool {
    let needle: Vec<u16> = needle.encode_utf16().collect();
    let haystack: Vec<u16> = haystack.encode_utf16().collect();
    if needle.len() > haystack.len() {
        return false;
    }
    if needle.len() == haystack.len() {
        return needle == haystack;
    }
    let mut rest = haystack.iter();
    needle.iter().all(|unit| rest.any(|other| other == unit))
}

/// The list's collator (`Intl.Collator(locale, {sensitivity: "accent", numeric: true})`) as near as plain Rust gets
/// to it: case left out, runs of digits compared as numbers.
pub(super) fn collate(a: &str, b: &str) -> Ordering {
    let a: Vec<char> = a.to_lowercase().chars().collect();
    let b: Vec<char> = b.to_lowercase().chars().collect();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let start = (i, j);
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let digits = |run: &[char]| {
                let run: String = run.iter().collect();
                run.trim_start_matches('0').to_owned()
            };
            let (left, right) = (digits(&a[start.0..i]), digits(&b[start.1..j]));
            let order = left.len().cmp(&right.len()).then_with(|| left.cmp(&right));
            if order != Ordering::Equal {
                return order;
            }
            continue;
        }
        if a[i] != b[j] {
            return a[i].cmp(&b[j]);
        }
        i += 1;
        j += 1;
    }
    (a.len() - i).cmp(&(b.len() - j))
}

/// The names of a command's options (its sub-commands for a command that has them), each with the server's
/// translation when it has one (`serverLocalizedName`).
fn option_names(command: &Cmd) -> Vec<(String, Option<String>)> {
    match command.raw["options"].as_array() {
        Some(options) => options
            .iter()
            .map(|option| {
                (
                    option["name"].as_str().unwrap_or_default().to_owned(),
                    option["name_localized"].as_str().map(str::to_owned),
                )
            })
            .collect(),
        None => command
            .options
            .iter()
            .map(|option| (option.name.clone(), None))
            .collect(),
    }
}

/// The inner function of `ea` for a command: 0 its name starts with the query, 1 its words start with the query's
/// words, 2 its name holds the query, 3 an option's name starts with it (alone or after the command's name), 4 an
/// option's name holds it, 7 its description holds it, 9, 10 and 12 the query's letters in order in its name, an
/// option's name or its description. None when nothing matches.
fn command_score(command: &Cmd, query: &str, first: &str, rest: &str) -> Option<u8> {
    let name = command.name.to_lowercase();
    let display = command.display_name().to_lowercase();
    if name.starts_with(query) || display.starts_with(query) {
        return Some(0);
    }
    let tail = |text: &str| text.split(' ').skip(1).collect::<Vec<_>>().join(" ");
    if (name.starts_with(first) && tail(&name).starts_with(rest))
        || (display.starts_with(first) && tail(&display).starts_with(rest))
    {
        return Some(1);
    }
    if name.contains(query) || display.contains(query) {
        return Some(2);
    }
    let options = option_names(command);
    let mut contained = false;
    for (option, localized) in &options {
        let starts = |option: &str| {
            option.starts_with(query)
                || format!("{name} {option}").starts_with(query)
                || format!("{display} {option}").starts_with(query)
        };
        if starts(option) || localized.as_deref().is_some_and(starts) {
            return Some(3);
        }
        if option.contains(query) || localized.as_ref().is_some_and(|l| l.contains(query)) {
            contained = true;
        }
    }
    if contained {
        return Some(4);
    }
    let untranslated = command.raw["description"]
        .as_str()
        .unwrap_or(&command.description)
        .to_lowercase();
    let described = command.description.to_lowercase();
    if untranslated.contains(query) || described.contains(query) {
        return Some(7);
    }
    if fuzzy(query, &name) || fuzzy(query, &display) {
        return Some(9);
    }
    if options.iter().any(|(option, localized)| {
        fuzzy(query, option) || localized.as_deref().is_some_and(|l| fuzzy(query, l))
    }) {
        return Some(10);
    }
    if fuzzy(query, &untranslated) || fuzzy(query, &described) {
        return Some(12);
    }
    None
}

/// The application's own score under `COMMAND_OR_APPLICATION`: 5 its name starts with the query, 6 its name holds
/// it, 8 its description holds it, 11 the query's letters in order in its name.
fn application_score(command: &Cmd, query: &str) -> Option<u8> {
    let name = command.app_name.to_lowercase();
    if name.starts_with(query) {
        Some(5)
    } else if name.contains(query) {
        Some(6)
    } else if !command.app_description.is_empty()
        && command.app_description.to_lowercase().contains(query)
    {
        Some(8)
    } else if fuzzy(query, &name) {
        Some(11)
    } else {
        None
    }
}

/// The commands by section as `er` orders them: each application's commands together, the applications by name, the
/// built-ins last.
fn sections(commands: &[Cmd]) -> Vec<Vec<&Cmd>> {
    let mut sections: Vec<Vec<&Cmd>> = Vec::new();
    for command in commands {
        match sections
            .iter_mut()
            .find(|section| section[0].app_id == command.app_id)
        {
            Some(section) => section.push(command),
            None => sections.push(vec![command]),
        }
    }
    sections.sort_by(|a, b| {
        let built_in = |section: &[&Cmd]| section[0].app_id == BUILT_IN_APP;
        built_in(a)
            .cmp(&built_in(b))
            .then_with(|| collate(&a[0].app_name, &b[0].app_name))
    });
    sections
}

/// Module 26909's store: the synced history (`applicationCommandFrecency`) with this client's uses on top
/// (`overwriteHistory(history, pendingUsages)`), each key with its `score` and `frecency` (module 283047's
/// `compute`).
pub(super) struct Frecency {
    scored: Vec<(String, f64, f64)>,
}

impl Frecency {
    pub(super) fn new(synced: Vec<(String, Usage)>, own: &[(String, Usage)], now_ms: u64) -> Self {
        let mut history: Vec<(String, Usage)> = synced
            .into_iter()
            .map(|(key, mut usage)| {
                usage.recent_uses.retain(|&at| at > 0);
                (key, usage)
            })
            .collect();
        for (key, usage) in own {
            match history.iter_mut().find(|(known, _)| known == key) {
                Some((_, known)) => {
                    known.total_uses += usage.total_uses;
                    known.recent_uses.extend(&usage.recent_uses);
                    keep_newest(&mut known.recent_uses);
                }
                None => {
                    let mut usage = usage.clone();
                    keep_newest(&mut usage.recent_uses);
                    history.push((key.clone(), usage));
                }
            }
        }
        let scored = history
            .into_iter()
            .filter_map(|(key, usage)| {
                let score: f64 = usage
                    .recent_uses
                    .iter()
                    .take(MAX_SAMPLES)
                    .map(|&at| BONUS * weight((now_ms as i64 - at as i64) / 86_400_000))
                    .sum();
                if score <= 0. {
                    return None;
                }
                let frecency =
                    (f64::from(usage.total_uses) * (score / usage.recent_uses.len() as f64)).ceil();
                Some((key, score, frecency))
            })
            .collect();
        Self { scored }
    }

    /// `getScoreWithoutLoadingLatest` for a listed command: the score of the key its uses are kept under here, or
    /// the best of its sub-commands' keys (the official list has a row for each sub-command, ours one per command).
    fn used(&self, command: &Cmd, guild: Option<Id>) -> f64 {
        let suffix = guild_suffix(command, guild);
        self.scored
            .iter()
            .filter(|(key, _, _)| {
                let leaf = match &suffix {
                    Some(suffix) => key.strip_suffix(suffix.as_str()),
                    None => (!key.contains(':')).then_some(key.as_str()),
                };
                leaf.is_some_and(|leaf| owns(command, leaf))
            })
            .map(|(_, score, _)| *score)
            .fold(0., f64::max)
    }

    /// `RG` of module 26909 over `frequently`: the row ids of the 100 most frecent keys, those kept for another server
    /// left out.
    fn frequent_ids(&self, guild: Option<Id>) -> Vec<&str> {
        let mut by_frecency: Vec<&(String, f64, f64)> = self.scored.iter().collect();
        by_frecency.sort_by(|a, b| b.2.total_cmp(&a.2));
        by_frecency
            .into_iter()
            .take(FREQUENTLY_ITEMS)
            .filter_map(|(key, _, _)| match key.split_once(':') {
                Some((id, server)) => guild
                    .is_some_and(|guild| {
                        server.split(':').next() == Some(guild.to_string().as_str())
                    })
                    .then_some(id),
                None => Some(key.as_str()),
            })
            .collect()
    }
}

/// The newest `maxSamples` uses, oldest first, as `track` keeps them.
fn keep_newest(uses: &mut Vec<u64>) {
    uses.sort_unstable();
    let extra = uses.len().saturating_sub(MAX_SAMPLES);
    uses.drain(..extra);
}

/// Whether a row id (module 168186: the command's id, then its sub-command path, joined by NUL) is this command's.
fn owns(command: &Cmd, leaf: &str) -> bool {
    leaf.strip_prefix(command.id.as_str())
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('\0'))
}

/// `:<server>` when module 26909 keeps a command's uses per server: an application's command that belongs to a server,
/// used in one.
fn guild_suffix(command: &Cmd, guild: Option<Id>) -> Option<String> {
    let negative = command.id.parse::<i64>().is_ok_and(|id| id < 0);
    let of_server = command.raw["guild_id"].as_str().is_some();
    match guild {
        Some(guild) if !negative && of_server => Some(format!(":{guild}")),
        _ => None,
    }
}

/// The key module 26909 keeps a use under (`_`): the row id (the command's id and the sub-commands chosen, joined by
/// NUL), followed by `:<server>` when [`guild_suffix`] says so.
pub(super) fn usage_key(command: &Cmd, path: &[&str], guild: Option<Id>) -> String {
    let mut key = std::iter::once(command.id.as_str())
        .chain(path.iter().copied())
        .collect::<Vec<_>>()
        .join("\0");
    if let Some(suffix) = guild_suffix(command, guild) {
        key.push_str(&suffix);
    }
    key
}

/// `track` of one use at `at_ms`.
pub(super) fn track(uses: &mut Vec<(String, Usage)>, key: String, at_ms: u64) {
    match uses.iter_mut().find(|(known, _)| *known == key) {
        Some((_, usage)) => {
            usage.total_uses += 1;
            usage.recent_uses.push(at_ms);
            keep_newest(&mut usage.recent_uses);
        }
        None => uses.push((
            key,
            Usage {
                total_uses: 1,
                recent_uses: vec![at_ms],
            },
        )),
    }
}

/// One account's uses as [`USES_KEY`] keeps them.
pub(super) fn uses_to_json(uses: &[(String, Usage)]) -> Value {
    Value::Array(
        uses.iter()
            .map(|(key, usage)| {
                json!({"key": key, "totalUses": usage.total_uses, "recentUses": usage.recent_uses})
            })
            .collect(),
    )
}

pub(super) fn uses_from_json(value: &Value) -> Vec<(String, Usage)> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let key = entry["key"].as_str()?.to_owned();
            let total_uses = u32::try_from(entry["totalUses"].as_u64()?).ok()?;
            let recent_uses = entry["recentUses"]
                .as_array()?
                .iter()
                .filter_map(Value::as_u64)
                .collect();
            Some((
                key,
                Usage {
                    total_uses,
                    recent_uses,
                },
            ))
        })
        .collect()
}

/// Module 255397's list: `er`'s sections without a query, each by command name, under `XC`'s Frequently Used section
/// (the five most used of the listed commands) when anything listed was used. Returns the rows and how many of the
/// first ones are the Frequently Used section.
pub(super) fn discovery(
    commands: &[Cmd],
    frecency: &Frecency,
    guild: Option<Id>,
) -> (Vec<Cmd>, usize) {
    let rows: Vec<&Cmd> = sections(commands)
        .into_iter()
        .flat_map(|mut section| {
            section.sort_by(|a, b| collate(a.display_name(), b.display_name()));
            section
        })
        .collect();
    let mut listed = most_used(rows.iter().copied(), frecency, guild);
    let count = listed.len();
    listed.extend(rows.into_iter().cloned());
    (listed, count)
}

/// The five most used of `commands`, the most used first.
pub(super) fn most_used<'a>(
    commands: impl Iterator<Item = &'a Cmd>,
    frecency: &Frecency,
    guild: Option<Id>,
) -> Vec<Cmd> {
    let ids = frecency.frequent_ids(guild);
    let mut frequent: Vec<(&Cmd, f64)> = commands
        .filter(|command| ids.iter().any(|id| owns(command, id)))
        .map(|command| (command, frecency.used(command, guild)))
        .collect();
    frequent.sort_by(|a, b| b.1.total_cmp(&a.1));
    frequent.truncate(FREQUENT_LIMIT);
    frequent
        .into_iter()
        .map(|(command, _)| command.clone())
        .collect()
}

/// An application's commands in the order of module 621377's page: `alphabetical` or by `rank`
/// (`global_popularity_rank`), those without one last. Returns whether they can be sorted by rank: there is more than
/// one, and any has a rank.
pub(super) fn sort_application(
    commands: &mut [Cmd],
    alphabetical: bool,
    rank: impl Fn(&Cmd) -> Option<u64>,
) -> bool {
    commands.sort_by(|a, b| collate(a.display_name(), b.display_name()));
    let sortable = commands.len() > 1 && commands.iter().any(|command| rank(command).is_some());
    if sortable && !alphabetical {
        commands.sort_by_key(|command| rank(command).unwrap_or(u64::MAX));
    }
    sortable
}

/// Module 131057's list for the text after the slash: `er` with `COMMAND_OR_APPLICATION`, each command at the better
/// of its own score and its application's, sorted by score, then by use, then by name; only the commands named by the
/// text when it ended in a space; 20 at most.
pub(super) fn ranked(
    commands: &[Cmd],
    typed: &str,
    frecency: &Frecency,
    guild: Option<Id>,
) -> Vec<Cmd> {
    let Query { text, space_ended } = query(typed);
    let lowered = text.to_lowercase();
    let mut words = lowered.split(' ');
    let first = words.next().unwrap_or_default();
    let rest = words.collect::<Vec<_>>().join(" ");
    let mut scored: Vec<(u8, f64, &Cmd)> = Vec::new();
    for section in sections(commands) {
        let own = application_score(section[0], &lowered);
        for command in section {
            let score = match (command_score(command, &lowered, first, &rest), own) {
                (Some(score), Some(own)) => Some(score.min(own)),
                (score, own) => score.or(own),
            };
            if let Some(score) = score {
                scored.push((score, frecency.used(command, guild), command));
            }
        }
    }
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| collate(a.2.display_name(), b.2.display_name()))
    });
    let named = format!("{text} ");
    scored
        .into_iter()
        .map(|(_, _, command)| command)
        .filter(|command| {
            !space_ended
                || command.display_name() == text
                || command.display_name().starts_with(&named)
        })
        .take(QUERY_LIMIT)
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::slash::{CommandScope, Opt, built_in_commands, index_commands};

    const DAY: u64 = 86_400_000;
    const NOW: u64 = 1_800_000_000_000;

    fn names(commands: &[Cmd]) -> Vec<&str> {
        commands
            .iter()
            .map(|command| command.name.as_str())
            .collect()
    }

    /// Four applications whose command names hold "down" in different ways (#302), and one whose description does.
    fn down_index() -> Value {
        let apps = [
            ("1", "Saver"),
            ("2", "Sentinel"),
            ("3", "Arcade"),
            ("4", "Notes"),
        ];
        let commands = [
            ("11", "1", "download", "Downloads a video"),
            ("12", "1", "upload", "Uploads a file"),
            ("21", "2", "lockdown", "Locks every channel"),
            ("22", "2", "unlockdown", "Unlocks every channel"),
            ("23", "2", "slowmode", "Sets the slowmode"),
            ("31", "3", "cooldowns", "Shows your cooldowns"),
            ("32", "3", "daily", "Claims your reward"),
            ("41", "4", "countdown", "Counts to a date"),
            ("42", "4", "remind", "Reminds you when a countdown ends"),
        ];
        json!({
            "applications": apps.iter().map(|(id, name)| json!({"id": id, "name": name})).collect::<Vec<_>>(),
            "application_commands": commands.iter().map(|(id, app, name, description)| json!({
                "id": id, "application_id": app, "type": 1, "name": name, "description": description,
            })).collect::<Vec<_>>(),
        })
    }

    fn used(keys: &[(&str, u32, &[u64])]) -> Frecency {
        let synced = keys
            .iter()
            .map(|(key, total, days)| {
                (
                    (*key).to_owned(),
                    Usage {
                        total_uses: *total,
                        recent_uses: days.iter().map(|day| NOW - day * DAY).collect(),
                    },
                )
            })
            .collect();
        Frecency::new(synced, &[], NOW)
    }

    fn nothing_used() -> Frecency {
        Frecency::new(Vec::new(), &[], NOW)
    }

    #[test]
    fn the_query_keeps_up_to_an_option_or_the_third_word() {
        let q = |text: &str, space_ended: bool| Query {
            text: text.to_owned(),
            space_ended,
        };
        assert_eq!(query("down"), q("down", false));
        assert_eq!(query("down "), q("down", true));
        assert_eq!(query("role add"), q("role add", false));
        assert_eq!(query("role add user:x"), q("role add", true));
        assert_eq!(query("role:x"), q("role", true));
        assert_eq!(query("a b c d"), q("a b c", true));
    }

    #[test]
    fn fuzzy_finds_the_letters_in_order() {
        assert!(fuzzy("dwn", "download"));
        assert!(!fuzzy("nwd", "download"));
        assert!(fuzzy("down", "down"));
        assert!(!fuzzy("downs", "down"));
    }

    #[test]
    fn the_collator_leaves_case_out_and_compares_numbers() {
        assert_eq!(collate("Beta", "alpha"), Ordering::Greater);
        assert_eq!(collate("item2", "item10"), Ordering::Less);
        assert_eq!(collate("Same", "same"), Ordering::Equal);
    }

    /// #302: `/down` puts the command named by the prefix first, then the names that hold it, then the description.
    #[test]
    fn a_name_starting_with_the_query_comes_before_the_names_that_hold_it() {
        let commands = index_commands(&down_index());
        let found = ranked(&commands, "down", &nothing_used(), None);
        assert_eq!(
            names(&found),
            [
                "download",
                "cooldowns",
                "countdown",
                "lockdown",
                "unlockdown",
                "remind"
            ]
        );
    }

    /// With the same score, the more used command comes first (`R.Ay.getScoreWithoutLoadingLatest`); the score is the
    /// recent uses' day weights, so a larger total alone does not move a command.
    #[test]
    fn with_the_same_score_the_more_used_command_comes_first() {
        let commands = index_commands(&down_index());
        let frecency = used(&[("22", 3, &[0, 1, 2]), ("21", 1, &[20]), ("41", 40, &[100])]);
        let found = ranked(&commands, "down", &frecency, None);
        assert_eq!(
            names(&found),
            [
                "download",
                "unlockdown",
                "lockdown",
                "countdown",
                "cooldowns",
                "remind"
            ]
        );
    }

    /// An application's name or description lists its commands (5 and 8) before the fuzzy matches (12), and the
    /// built-ins are their own section.
    #[test]
    fn an_application_match_lists_its_commands_at_the_application_score() {
        let mut index = down_index();
        index["applications"][3]["description"] = json!("Keeps your lists");
        let mut commands = index_commands(&index);
        assert_eq!(
            names(&ranked(&commands, "sent", &nothing_used(), None)),
            ["lockdown", "slowmode", "unlockdown", "remind"]
        );
        assert_eq!(
            names(&ranked(&commands, "lists", &nothing_used(), None)),
            ["countdown", "remind"]
        );
        commands.extend(built_in_commands(CommandScope {
            in_guild: true,
            ..Default::default()
        }));
        let built_ins = ranked(&commands, "built", &nothing_used(), None);
        assert_eq!(built_ins.len(), 7);
        assert!(
            built_ins
                .iter()
                .all(|command| command.app_id == BUILT_IN_APP)
        );
    }

    #[test]
    fn options_and_descriptions_match_after_the_names() {
        let mut command = index_commands(&down_index()).remove(4);
        command.raw["options"] = json!([{"name": "seconds", "name_localized": "sekunden"}]);
        command.options = vec![Opt::new("seconds", 4, "How long", true)];
        let score = |query: &str| {
            let lowered = query.to_lowercase();
            let mut words = lowered.split(' ');
            let first = words.next().unwrap_or_default().to_owned();
            let rest = words.collect::<Vec<_>>().join(" ");
            command_score(&command, &lowered, &first, &rest)
        };
        assert_eq!(score("sec"), Some(3));
        assert_eq!(score("slowmode sec"), Some(3));
        assert_eq!(score("sek"), Some(3));
        assert_eq!(score("conds"), Some(4));
        assert_eq!(score("the slow"), Some(7));
        assert_eq!(score("smd"), Some(9));
        assert_eq!(score("zzz"), None);
    }

    #[test]
    fn a_query_lists_twenty_commands_at_most() {
        let commands: Vec<Cmd> = (0..30)
            .map(|n| index_commands(&json!({
                "applications": [{"id": "1", "name": "Many"}],
                "application_commands": [{"id": n.to_string(), "application_id": "1", "type": 1, "name": format!("cmd{n}"), "description": "x"}],
            })).remove(0))
            .collect();
        let found = ranked(&commands, "cmd", &nothing_used(), None);
        assert_eq!(found.len(), 20);
        assert_eq!(found[2].name, "cmd2");
    }

    #[test]
    fn a_query_ending_in_a_space_keeps_only_the_command_it_names() {
        let commands = index_commands(&down_index());
        assert_eq!(
            names(&ranked(&commands, "lockdown ", &nothing_used(), None)),
            ["lockdown"]
        );
    }

    /// `XC`: the five listed commands with the best score, over the sections.
    #[test]
    fn the_frequently_used_section_lists_the_five_most_used() {
        let commands = index_commands(&down_index());
        let frecency = used(&[
            ("11", 1, &[50]),
            ("12", 1, &[0]),
            ("21", 2, &[0, 1]),
            ("22", 1, &[10]),
            ("31", 3, &[0, 1, 2]),
            ("32", 1, &[40]),
            ("99", 9, &[0]),
        ]);
        let (rows, frequent) = discovery(&commands, &frecency, None);
        assert_eq!(frequent, 5);
        assert_eq!(
            names(&rows[..5]),
            ["cooldowns", "lockdown", "upload", "unlockdown", "daily"]
        );
        assert_eq!(
            names(&rows[5..]),
            [
                "cooldowns",
                "daily",
                "countdown",
                "remind",
                "download",
                "upload",
                "lockdown",
                "slowmode",
                "unlockdown"
            ]
        );
        let (rows, frequent) = discovery(&commands, &nothing_used(), None);
        assert_eq!(frequent, 0);
        assert_eq!(rows.len(), 9);
    }

    /// Module 26909's `_` and `RG`: a server's command is kept per server, a sub-command under its path; another
    /// server's uses are left out.
    #[test]
    fn uses_are_kept_per_server_and_per_sub_command() {
        let mut command = index_commands(&down_index()).remove(0);
        assert_eq!(usage_key(&command, &[], Some(9)), "11");
        command.raw["guild_id"] = json!("9");
        assert_eq!(
            usage_key(&command, &["get", "video"], Some(9)),
            "11\0get\0video:9"
        );
        assert_eq!(usage_key(&command, &[], None), "11");
        let shrug = built_in_commands(CommandScope::default())
            .into_iter()
            .find(|command| command.name == "shrug")
            .unwrap();
        assert_eq!(usage_key(&shrug, &[], Some(9)), "-1");

        let commands = vec![command];
        let here = used(&[("11\0get:9", 1, &[0])]);
        assert_eq!(discovery(&commands, &here, Some(9)).1, 1);
        assert_eq!(discovery(&commands, &here, Some(8)).1, 0);
        assert_eq!(discovery(&commands, &here, None).1, 0);
    }

    /// The synced history and this client's uses add up as `overwriteHistory(history, pendingUsages)` replays them.
    #[test]
    fn own_uses_count_on_top_of_the_synced_history() {
        let mut own = Vec::new();
        track(&mut own, "21".to_owned(), NOW);
        track(&mut own, "21".to_owned(), NOW - DAY);
        let synced = vec![(
            "21".to_owned(),
            Usage {
                total_uses: 1,
                recent_uses: vec![NOW - 100 * DAY, 0],
            },
        )];
        let frecency = Frecency::new(synced, &own, NOW);
        assert_eq!(frecency.scored.len(), 1);
        let (_, score, frecency_value) = &frecency.scored[0];
        assert!((score - 2.01).abs() < 1e-9);
        assert_eq!(*frecency_value, 3.);
        assert_eq!(uses_from_json(&uses_to_json(&own)), own);
    }
}

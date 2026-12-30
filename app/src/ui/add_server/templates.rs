//! The servers a new server can start from: the rail dialog's templates (module 570465) and a Student Hub's (module
//! 946116), and the `POST /guilds` body made of one (module 943457). Channels are named in the app's language, as the
//! official client names them. Where the official lists give two channels the same id, the second takes the next one.

use Name::{Key, Room};
use serde_json::{Value, json};

/// A channel's name: a text of the catalog, or "Study Room 1" and "Study Room 2".
#[derive(Clone, Copy)]
pub(crate) enum Name {
    Key(&'static str),
    Room(u8),
}

impl Name {
    fn text(self) -> String {
        match self {
            Key(key) => dc_intl::t(key).to_owned(),
            Room(number) => dc_intl::format("LuNsNf", &[("number", f64::from(number).into())]),
        }
    }
}

/// One template: its code, the key of its label, the channel for system messages and the channels as
/// `(id, parent, name, type)`.
pub(crate) struct Template {
    pub id: &'static str,
    pub code: &'static str,
    pub label: &'static str,
    system: Option<&'static str>,
    /// Comes with the "officers (example)" role.
    officers: bool,
    channels: &'static [(&'static str, Option<&'static str>, Name, u8)],
}

pub(super) const CATEGORY: u8 = 4;
const TEXT: u8 = 0;
pub(super) const VOICE: u8 = 2;

const fn bits(places: &[u32]) -> u64 {
    let (mut all, mut index) = (0, 0);
    while index < places.len() {
        all |= 1 << places[index];
        index += 1;
    }
    all
}

/// `qN` of module 488926, what everyone may do in a new server.
const EVERYONE: u64 = bits(&[
    0, 6, 9, 10, 11, 14, 15, 16, 17, 18, 20, 21, 25, 26, 31, 32, 35, 36, 37, 38, 39, 42, 43, 44,
    49, 50,
]);
/// What the officers may do besides: manage roles, channels, nicknames, expressions and messages, kick, ban, and send
/// text-to-speech.
const OFFICERS: u64 = EVERYONE | bits(&[1, 2, 4, 12, 13, 27, 28, 30]);

/// The rail dialog's templates in their order; the first is "Create My Own".
pub(crate) static TEMPLATES: [Template; 7] = [
    Template {
        id: "CREATE",
        code: "2TffvPucqHkN",
        label: "H3+6BK", // Create My Own
        system: None,
        officers: false,
        channels: &[],
    },
    Template {
        id: "GAMING",
        code: "hvtBQMfw6uSJ",
        label: "wdOb3H", // Gaming
        system: Some("01"),
        officers: false,
        channels: &[
            ("00", None, Key("mobYpC"), CATEGORY),    // Text Channels
            ("01", Some("00"), Key("ao2wxq"), TEXT),  // general
            ("02", Some("00"), Key("C3TN93"), TEXT),  // clips-and-highlights
            ("10", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("11", Some("10"), Key("a7GzD9"), VOICE), // Lobby
            ("12", Some("10"), Key("2COskX"), VOICE), // Gaming
        ],
    },
    Template {
        id: "FRIENDS",
        code: "hgM48av5Q69A",
        label: "OVHBtf", // Friends
        system: Some("01"),
        officers: false,
        channels: &[
            ("00", None, Key("mobYpC"), CATEGORY),    // Text Channels
            ("01", Some("00"), Key("ao2wxq"), TEXT),  // general
            ("02", Some("00"), Key("cd5smO"), TEXT),  // games
            ("03", Some("00"), Key("OcnR8/"), TEXT),  // music
            ("10", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("11", Some("10"), Key("XS6gcJ"), VOICE), // Lounge
            ("12", Some("10"), Key("5aYFRm"), VOICE), // Stream Room
        ],
    },
    Template {
        id: "STUDY",
        code: "FbwUwRp4j8Es",
        label: "fYwSi2", // Study Group
        system: Some("11"),
        officers: false,
        channels: &[
            ("00", None, Key("VCAA/X"), CATEGORY),    // Information
            ("01", Some("00"), Key("GHQoEd"), TEXT),  // welcome-and-rules
            ("02", Some("00"), Key("3eM+Lh"), TEXT),  // notes-resources
            ("10", None, Key("mobYpC"), CATEGORY),    // Text Channels
            ("11", Some("10"), Key("ao2wxq"), TEXT),  // general
            ("12", Some("10"), Key("YjGYMD"), TEXT),  // homework-help
            ("13", Some("10"), Key("MBCSqb"), TEXT),  // session-planning
            ("14", Some("10"), Key("AIszv8"), TEXT),  // off-topic
            ("20", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("21", Some("20"), Key("XS6gcJ"), VOICE), // Lounge
            ("22", Some("20"), Room(1), VOICE),
            ("23", Some("20"), Room(2), VOICE),
        ],
    },
    Template {
        id: "SCHOOL_CLUB",
        code: "Ctg7PUHcQmZu",
        label: "mmFA51", // School Club
        system: Some("11"),
        officers: true,
        channels: &[
            ("00", None, Key("VCAA/X"), CATEGORY),    // Information
            ("01", Some("00"), Key("GHQoEd"), TEXT),  // welcome-and-rules
            ("02", Some("00"), Key("nSsoSF"), TEXT),  // announcements
            ("03", Some("00"), Key("yZCzMa"), TEXT),  // resources
            ("10", None, Key("mobYpC"), CATEGORY),    // Text Channels
            ("11", Some("10"), Key("ao2wxq"), TEXT),  // general
            ("12", Some("10"), Key("z3KWvu"), TEXT),  // meeting-plans
            ("13", Some("10"), Key("AIszv8"), TEXT),  // off-topic
            ("20", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("21", Some("20"), Key("XS6gcJ"), VOICE), // Lounge
            ("22", Some("20"), Key("hi1Ykg"), VOICE), // Meeting Room 1
            ("23", Some("20"), Key("vw8oaS"), VOICE), // Meeting Room 2
        ],
    },
    Template {
        id: "LOCAL_COMMUNITY",
        code: "64UDvRNCC52Y",
        label: "8EUbzl", // Local Community
        system: Some("11"),
        officers: false,
        channels: &[
            ("00", None, Key("VCAA/X"), CATEGORY),    // Information
            ("01", Some("00"), Key("GHQoEd"), TEXT),  // welcome-and-rules
            ("02", Some("00"), Key("nSsoSF"), TEXT),  // announcements
            ("03", Some("00"), Key("yZCzMa"), TEXT),  // resources
            ("10", None, Key("mobYpC"), CATEGORY),    // Text Channels
            ("11", Some("10"), Key("ao2wxq"), TEXT),  // general
            ("12", Some("10"), Key("z3KWvu"), TEXT),  // meeting-plans
            ("13", Some("10"), Key("AIszv8"), TEXT),  // off-topic
            ("20", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("21", Some("20"), Key("XS6gcJ"), VOICE), // Lounge
            ("22", Some("20"), Key("3xFaKk"), VOICE), // Meeting Room
        ],
    },
    Template {
        id: "CREATORS",
        code: "6exdzMgjZgah",
        label: "+HJio+", // Artists & Creators
        system: Some("11"),
        officers: false,
        channels: &[
            ("00", None, Key("VCAA/X"), CATEGORY),    // Information
            ("01", Some("00"), Key("GHQoEd"), TEXT),  // welcome-and-rules
            ("02", Some("00"), Key("nSsoSF"), TEXT),  // announcements
            ("10", None, Key("mobYpC"), CATEGORY),    // Text Channels
            ("11", Some("10"), Key("ao2wxq"), TEXT),  // general
            ("12", Some("10"), Key("FvD6y/"), TEXT),  // events
            ("13", Some("10"), Key("DmviYc"), TEXT),  // ideas-and-feedback
            ("20", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("21", Some("20"), Key("XS6gcJ"), VOICE), // Lounge
            ("22", Some("20"), Key("g/Jx6Y"), VOICE), // Community Hangout
            ("23", Some("20"), Key("5aYFRm"), VOICE), // Stream Room
        ],
    },
];

/// The Student Hub dialog's, in its order; the first is "Create New Server".
pub(crate) static HUB_TEMPLATES: [Template; 7] = [
    Template {
        id: "CREATE",
        code: "2TffvPucqHkN",
        label: "WqJbLi", // Create New Server
        system: None,
        officers: false,
        channels: &[],
    },
    Template {
        id: "HUB_STUDY",
        code: "2JBhzzca2vfT",
        label: "fYwSi2", // Study Group
        system: Some("12"),
        officers: false,
        channels: &[
            ("00", None, Key("HY+vdA"), CATEGORY),    // Info
            ("01", Some("00"), Key("3eM+Lh"), TEXT),  // notes-resources
            ("02", Some("00"), Key("Qi0D7e"), TEXT),  // help-and-questions
            ("10", None, Key("yZIUVx"), CATEGORY),    // Chat
            ("11", Some("10"), Key("pIOigB"), TEXT),  // introductions
            ("12", Some("10"), Key("ao2wxq"), TEXT),  // general
            ("13", Some("10"), Key("AIszv8"), TEXT),  // off-topic
            ("20", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("21", Some("20"), Key("XS6gcJ"), VOICE), // Lounge
            ("22", Some("20"), Room(1), VOICE),
            ("23", Some("20"), Room(2), VOICE),
        ],
    },
    Template {
        id: "HUB_SCHOOL_CLUB",
        code: "UMUbvRpRZhS6",
        label: "mmFA51", // School Club
        system: Some("12"),
        officers: true,
        channels: &[
            ("00", None, Key("VCAA/X"), CATEGORY),    // Information
            ("01", Some("00"), Key("GHQoEd"), TEXT),  // welcome-and-rules
            ("02", Some("00"), Key("nSsoSF"), TEXT),  // announcements
            ("03", Some("00"), Key("yZCzMa"), TEXT),  // resources
            ("10", None, Key("mobYpC"), CATEGORY),    // Text Channels
            ("11", Some("10"), Key("pIOigB"), TEXT),  // introductions
            ("12", Some("10"), Key("ao2wxq"), TEXT),  // general
            ("13", Some("10"), Key("AIszv8"), TEXT),  // off-topic
            ("20", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("21", Some("20"), Key("XS6gcJ"), VOICE), // Lounge
            ("22", Some("20"), Key("hi1Ykg"), VOICE), // Meeting Room 1
            ("23", Some("20"), Key("vw8oaS"), VOICE), // Meeting Room 2
        ],
    },
    Template {
        id: "HUB_CLASS",
        code: "r86WWBwTGspb",
        label: "e5gFS3", // Class
        system: Some("12"),
        officers: false,
        channels: &[
            ("00", None, Key("HY+vdA"), CATEGORY),    // Info
            ("01", Some("00"), Key("710tNh"), TEXT),  // assignments
            ("02", Some("00"), Key("Qi0D7e"), TEXT),  // help-and-questions
            ("10", None, Key("yZIUVx"), CATEGORY),    // Chat
            ("11", Some("10"), Key("pIOigB"), TEXT),  // introductions
            ("12", Some("10"), Key("ao2wxq"), TEXT),  // general
            ("13", Some("10"), Key("AIszv8"), TEXT),  // off-topic
            ("20", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("21", Some("20"), Key("XS6gcJ"), VOICE), // Lounge
            ("22", Some("20"), Room(1), VOICE),
            ("23", Some("20"), Room(2), VOICE),
        ],
    },
    Template {
        id: "HUB_SOCIAL",
        code: "AvvtXE3mfbCR",
        label: "oOj7It", // Social
        system: Some("02"),
        officers: false,
        channels: &[
            ("00", None, Key("yZIUVx"), CATEGORY),    // Chat
            ("01", Some("00"), Key("pIOigB"), TEXT),  // introductions
            ("02", Some("00"), Key("ao2wxq"), TEXT),  // general
            ("03", Some("00"), Key("AIszv8"), TEXT),  // off-topic
            ("04", Some("00"), Key("d4F8gP"), TEXT),  // meetups
            ("10", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("11", Some("10"), Key("CLWKNs"), VOICE), // Couches
            ("12", Some("10"), Key("g3qPRn"), VOICE), // Movie Room
            ("13", Some("10"), Key("yQZpe/"), VOICE), // Study Room
        ],
    },
    Template {
        id: "HUB_MAJOR",
        code: "FhmfDR6Arvsc",
        label: "9kly4U", // Subject or Major
        system: Some("12"),
        officers: false,
        channels: &[
            ("00", None, Key("HY+vdA"), CATEGORY),    // Info
            ("01", Some("00"), Key("yZCzMa"), TEXT),  // resources
            ("02", Some("00"), Key("Qi0D7e"), TEXT),  // help-and-questions
            ("10", None, Key("yZIUVx"), CATEGORY),    // Chat
            ("11", Some("10"), Key("pIOigB"), TEXT),  // introductions
            ("12", Some("10"), Key("ao2wxq"), TEXT),  // general
            ("13", Some("10"), Key("AIszv8"), TEXT),  // off-topic
            ("20", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("21", Some("20"), Key("XS6gcJ"), VOICE), // Lounge
            ("22", Some("20"), Room(1), VOICE),
            ("23", Some("20"), Room(2), VOICE),
        ],
    },
    Template {
        id: "HUB_DORM",
        code: "fkq8xHfrGE58",
        label: "ppGw/P", // Dorm
        system: Some("12"),
        officers: false,
        channels: &[
            ("00", None, Key("HY+vdA"), CATEGORY),    // Info
            ("01", Some("00"), Key("b2+FCc"), TEXT),  // dorm-news
            ("10", None, Key("yZIUVx"), CATEGORY),    // Chat
            ("11", Some("10"), Key("pIOigB"), TEXT),  // introductions
            ("12", Some("10"), Key("ao2wxq"), TEXT),  // general
            ("13", Some("10"), Key("AIszv8"), TEXT),  // off-topic
            ("20", None, Key("vcKDMv"), CATEGORY),    // Voice Channels
            ("21", Some("20"), Key("XS6gcJ"), VOICE), // Lounge
            ("22", Some("20"), Key("g3qPRn"), VOICE), // Movie Room
            ("23", Some("20"), Key("CLWKNs"), VOICE), // Couches
        ],
    },
];

/// The body of `createGuildFromTemplate`. `roles` and `staff_only` are left out where the official body has them
/// undefined.
pub(crate) fn create_body(
    template: &Template,
    name: &str,
    icon: Option<&str>,
    staff_only: bool,
) -> Value {
    let channels: Vec<Value> = template
        .channels
        .iter()
        .map(|(id, parent, name, kind)| {
            json!({"id": id, "parent_id": parent, "name": name.text(), "type": kind})
        })
        .collect();
    let mut body = json!({
        "name": name,
        "icon": icon,
        "channels": channels,
        "system_channel_id": template.system,
        "guild_template_code": template.code,
    });
    if template.officers {
        body["roles"] = json!([
            {"id": "00", "name": "@everyone", "permissions": EVERYONE.to_string()},
            {
                "id": "01",
                "name": "officers (example)",
                "mentionable": true,
                "hoist": true,
                "permissions": OFFICERS.to_string(),
                "color": 3_066_993,
            },
        ]);
    }
    if staff_only {
        body["staff_only"] = json!(true);
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_becomes_the_official_body() {
        assert_eq!(
            create_body(&TEMPLATES[0], " my server ", None, false),
            json!({
                "name": " my server ",
                "icon": null,
                "channels": [],
                "system_channel_id": null,
                "guild_template_code": "2TffvPucqHkN",
            })
        );
        assert_eq!(
            create_body(&TEMPLATES[1], "g", Some("data:image/png;base64,AQID"), true),
            json!({
                "name": "g",
                "icon": "data:image/png;base64,AQID",
                "channels": [
                    {"id": "00", "parent_id": null, "name": "Text Channels", "type": 4},
                    {"id": "01", "parent_id": "00", "name": "general", "type": 0},
                    {"id": "02", "parent_id": "00", "name": "clips-and-highlights", "type": 0},
                    {"id": "10", "parent_id": null, "name": "Voice Channels", "type": 4},
                    {"id": "11", "parent_id": "10", "name": "Lobby", "type": 2},
                    {"id": "12", "parent_id": "10", "name": "Gaming", "type": 2},
                ],
                "system_channel_id": "01",
                "guild_template_code": "hvtBQMfw6uSJ",
                "staff_only": true,
            })
        );
        let study = create_body(&TEMPLATES[3], "s", None, false);
        assert_eq!(study["channels"][11]["name"], "Study Room 2");
        assert!(study.get("roles").is_none());
    }

    #[test]
    fn a_school_club_brings_its_officers() {
        let body = create_body(&TEMPLATES[4], "club", None, false);
        let roles = &body["roles"];
        assert_eq!(roles[0]["name"], "@everyone");
        assert_eq!(roles[0]["permissions"], "1720707884502593");
        assert_eq!(roles[1]["name"], "officers (example)");
        assert_eq!(roles[1]["color"], 3_066_993);
        assert_eq!(OFFICERS & EVERYONE, EVERYONE);
        assert_eq!(
            (OFFICERS ^ EVERYONE).count_ones(),
            8,
            "none of them is everyone's"
        );
    }

    #[test]
    fn every_template_has_its_own_ids_and_texts() {
        for template in TEMPLATES.iter().chain(&HUB_TEMPLATES) {
            assert!(dc_intl::has_key(template.label), "{}", template.id);
            let mut seen = std::collections::HashSet::new();
            for (id, parent, name, _) in template.channels {
                assert!(parent.is_none_or(|parent| seen.contains(parent)));
                assert!(seen.insert(*id), "{id} twice in {}", template.id);
                assert!(!name.text().is_empty(), "{id} in {}", template.id);
            }
            assert!(template.system.is_none_or(|system| seen.contains(system)));
        }
    }

    #[test]
    fn the_lists_keep_the_official_order() {
        let labels = |list: &'static [Template]| -> Vec<&str> {
            list.iter().map(|entry| dc_intl::t(entry.label)).collect()
        };
        assert_eq!(
            labels(&TEMPLATES),
            [
                "Create My Own",
                "Gaming",
                "Friends",
                "Study Group",
                "School Club",
                "Local Community",
                "Artists & Creators"
            ]
        );
        assert_eq!(
            labels(&HUB_TEMPLATES),
            [
                "Create New Server",
                "Study Group",
                "School Club",
                "Class",
                "Social",
                "Subject or Major",
                "Dorm"
            ]
        );
    }
}

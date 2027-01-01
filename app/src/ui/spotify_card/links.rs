//! The links the Spotify card is drawn for: what `open.spotify.com` address names, which embeds are a Spotify card, and
//! the links of a message Discord sent no embed for.

use dc_state::Embed;
use std::collections::HashSet;

/// The most cards made from the bare links of one message.
const MAX_FALLBACKS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui) enum Kind {
    Track,
    Episode,
    Show,
    Album,
    Artist,
    Playlist,
}

impl Kind {
    pub(super) const ALL: [Self; 6] = [
        Self::Track,
        Self::Episode,
        Self::Show,
        Self::Album,
        Self::Artist,
        Self::Playlist,
    ];

    /// The word in the address.
    pub(super) fn word(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Episode => "episode",
            Self::Show => "show",
            Self::Album => "album",
            Self::Artist => "artist",
            Self::Playlist => "playlist",
        }
    }

    /// The English word on the card, which Spotify's own page names the link with too.
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Track => "Song",
            Self::Episode => "Episode",
            Self::Show => "Podcast",
            Self::Album => "Album",
            Self::Artist => "Artist",
            Self::Playlist => "Playlist",
        }
    }

    /// Whether the card lists songs.
    pub(super) fn is_list(self) -> bool {
        matches!(self, Self::Album | Self::Artist | Self::Playlist)
    }
}

/// What a Spotify address names. Two addresses of the same song are the same link, whatever their query says.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui) struct Link {
    pub(super) kind: Kind,
    pub(super) id: String,
}

impl Link {
    /// `<kind>/<id>` or `user/<name>/playlist/<id>` at open.spotify.com, a leading `/intl-xx/` left out.
    pub(super) fn from_url(url: &str) -> Option<Self> {
        let parsed = reqwest::Url::parse(url).ok()?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str() != Some("open.spotify.com")
        {
            return None;
        }
        let parts: Vec<&str> = parsed
            .path()
            .split('/')
            .filter(|part| !part.is_empty() && !part.starts_with("intl-"))
            .collect();
        let (word, id) = match parts.as_slice() {
            [user, _, playlist, id, ..] if user.eq_ignore_ascii_case("user") => (*playlist, *id),
            [word, id, ..] => (*word, *id),
            _ => return None,
        };
        let link = Self {
            kind: Kind::ALL
                .into_iter()
                .find(|kind| word.eq_ignore_ascii_case(kind.word()))?,
            id: id.to_owned(),
        };
        let named = parts[0].eq_ignore_ascii_case("user");
        (!(named && link.kind != Kind::Playlist)
            && !id.is_empty()
            && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .then_some(link)
    }

    /// The link of an embed: a `link` embed whose provider is "Spotify" (module 265705 `K`).
    pub(in crate::ui) fn of_embed(embed: &Embed) -> Option<Self> {
        if embed.kind != "link"
            || !embed
                .provider
                .as_deref()
                .is_some_and(|provider| provider.eq_ignore_ascii_case("Spotify"))
        {
            return None;
        }
        Self::from_url(embed.url.as_deref()?)
    }

    /// `<kind>/<id>`.
    pub(super) fn path(&self) -> String {
        format!("{}/{}", self.kind.word(), self.id)
    }

    /// The address without the query the sender's app added.
    pub(super) fn url(&self) -> String {
        format!("https://open.spotify.com/{}", self.path())
    }
}

/// The Spotify links of `message.content` that no embed of the message shows (Discord's unfurler returned none), while skipping fenced code blocks, inline code spans, and angle-bracketed `<url>` suppressed links.
pub(in crate::ui) fn fallback_links(content: &str, existing: &[Embed]) -> Vec<Link> {
    let mut seen: HashSet<Link> = existing
        .iter()
        .filter_map(|embed| Link::from_url(embed.url.as_deref()?))
        .collect();
    let mut out = Vec::new();
    let bytes = content.as_bytes();
    let mut i = 0;
    while i < bytes.len() && out.len() < MAX_FALLBACKS {
        let line_start = i == 0 || bytes[i - 1] == b'\n';
        if line_start {
            // Skip up to 3 leading spaces on fenced code block lines.
            let mut j = i;
            let mut spaces = 0;
            while j < bytes.len() && bytes[j] == b' ' && spaces < 3 {
                j += 1;
                spaces += 1;
            }
            if j + 3 <= bytes.len() && (&bytes[j..j + 3] == b"```" || &bytes[j..j + 3] == b"~~~") {
                let fence = bytes[j];
                let fence_len = bytes[j..].iter().take_while(|&&b| b == fence).count();
                // Skip past closing fence line, or end of message if unclosed.
                if let Some(nl) = content[j + fence_len..].find('\n') {
                    let mut line_at = j + fence_len + nl + 1;
                    let mut closed = false;
                    while line_at < bytes.len() {
                        let next_nl = content[line_at..]
                            .find('\n')
                            .map_or(bytes.len(), |n| line_at + n + 1);
                        let line = content[line_at..next_nl].trim_start_matches(' ');
                        if line.bytes().take_while(|&b| b == fence).count() >= fence_len
                            && line[line.bytes().take_while(|&b| b == fence).count()..]
                                .trim()
                                .is_empty()
                        {
                            i = next_nl;
                            closed = true;
                            break;
                        }
                        line_at = next_nl;
                    }
                    if closed {
                        continue;
                    }
                }
                break;
            }
        }

        // Inline code spans (`...`).
        if bytes[i] == b'`' && (i == 0 || bytes[i - 1] != b'\\') {
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let mut scan = i + ticks;
            let mut found_end = None;
            while scan < bytes.len() {
                if bytes[scan] == b'`' {
                    let run = bytes[scan..].iter().take_while(|&&b| b == b'`').count();
                    if run == ticks {
                        found_end = Some(scan + run);
                        break;
                    }
                    scan += run;
                } else {
                    scan += 1;
                }
            }
            if let Some(end) = found_end {
                i = end;
                continue;
            }
            i += ticks;
            continue;
        }

        // Angle-bracketed autolink (`<https://...>` / `<http://...>`) suppresses embeds in Discord.
        if bytes[i] == b'<'
            && (i == 0 || bytes[i - 1] != b'\\')
            && (content[i..].starts_with("<https://") || content[i..].starts_with("<http://"))
            && let Some(gt) = content[i + 1..].find('>')
        {
            let inner = &content[i + 1..i + 1 + gt];
            if !inner.chars().any(char::is_whitespace) && !inner.contains('<') {
                i = i + 1 + gt + 1;
                continue;
            }
        }

        let rest = &content[i..];
        let scheme_len = if rest.starts_with("https://") {
            Some("https://".len())
        } else if rest.starts_with("http://") {
            Some("http://".len())
        } else {
            None
        };
        if let Some(scheme_len) = scheme_len {
            let boundary_ok = i == 0 || {
                let prev = content[..i].chars().next_back();
                prev.is_some_and(|c| !c.is_alphanumeric() && !matches!(c, '=' | '/' | '?' | '&'))
            };
            if boundary_ok {
                let body = &rest[scheme_len..];
                let mut end = 0usize;
                let mut parens = 0usize;
                for (at, ch) in body.char_indices() {
                    if ch.is_whitespace() || matches!(ch, '<' | '>') {
                        break;
                    }
                    if ch == '(' {
                        parens += 1;
                    } else if ch == ')' {
                        if parens == 0 {
                            break;
                        }
                        parens -= 1;
                    }
                    end = at + ch.len_utf8();
                }
                let raw_url = rest[..scheme_len + end]
                    .trim_end_matches(['.', ',', ':', ';', '"', '\'', ']', ')']);
                if let Some(link) = Link::from_url(raw_url)
                    && seen.insert(link.clone())
                {
                    out.push(link);
                }
                i += (scheme_len + end).max(1);
                continue;
            }
        }

        i += content[i..].chars().next().map_or(1, char::len_utf8);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn embed(kind: &str, provider: &str, url: &str) -> Embed {
        Embed {
            kind: kind.to_owned(),
            provider: Some(provider.to_owned()),
            url: Some(url.to_owned()),
            ..Default::default()
        }
    }

    fn link(kind: Kind, id: &str) -> Link {
        Link {
            kind,
            id: id.to_owned(),
        }
    }

    #[test]
    fn every_kind_of_spotify_link_has_a_card_and_nothing_else_does() {
        for kind in Kind::ALL {
            let url = format!("https://open.spotify.com/{}/abc?si=1", kind.word());
            assert_eq!(
                Link::of_embed(&embed("link", "Spotify", &url)),
                Some(link(kind, "abc"))
            );
        }
        assert_eq!(
            Link::from_url("https://open.spotify.com/intl-de/track/abc"),
            Some(link(Kind::Track, "abc"))
        );
        assert_eq!(
            Link::from_url("https://open.spotify.com/user/me/playlist/abc"),
            Some(link(Kind::Playlist, "abc"))
        );
        for url in [
            "https://open.spotify.com/genre/abc",
            "https://open.spotify.com/user/me",
            "https://open.spotify.com/user/me/album/abc",
            "https://open.spotify.com/album/a%22b",
            "https://example.com/track/abc",
            "spotify:track:abc",
        ] {
            assert_eq!(Link::from_url(url), None, "{url}");
        }
        let album = "https://open.spotify.com/album/abc";
        assert_eq!(Link::of_embed(&embed("rich", "Spotify", album)), None);
        assert_eq!(Link::of_embed(&embed("link", "Other", album)), None);
    }

    #[test]
    fn a_link_is_written_without_the_senders_query() {
        assert_eq!(
            Link::from_url("https://open.spotify.com/intl-de/track/abc?si=share")
                .unwrap()
                .url(),
            "https://open.spotify.com/track/abc"
        );
    }

    #[test]
    fn bare_and_masked_links_get_a_card_and_suppressed_or_shown_ones_do_not() {
        let track_url = "https://open.spotify.com/track/24bnCCysWnbNRNUT4LpHcP?si=123";
        let track = link(Kind::Track, "24bnCCysWnbNRNUT4LpHcP");
        assert_eq!(fallback_links(track_url, &[]), vec![track.clone()]);
        // A masked link's closing bracket is not part of its address.
        assert_eq!(
            fallback_links(
                "[listen](https://open.spotify.com/intl-tr/album/5WrpCQmbTUZuzNxGCPUFSV)",
                &[]
            ),
            vec![link(Kind::Album, "5WrpCQmbTUZuzNxGCPUFSV")]
        );
        // Angle brackets, masked angle brackets, inline code and code blocks suppress a link.
        let suppressed = format!(
            "<https://open.spotify.com/track/aaa>\n\
             [no](<https://open.spotify.com/track/bbb>)\n\
             `https://open.spotify.com/track/ccc`\n\
             ```\nhttps://open.spotify.com/track/ddd\n```\n\
             check {track_url}."
        );
        assert_eq!(fallback_links(&suppressed, &[]), vec![track]);
        assert!(fallback_links(track_url, &[embed("link", "Spotify", track_url)]).is_empty());
        let many = (0..8)
            .map(|i| format!("https://open.spotify.com/track/id{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(fallback_links(&many, &[]).len(), 5);
    }
}

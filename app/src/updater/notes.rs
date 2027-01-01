//! Plain-text extraction and sanitization of GitHub release notes for Settings > Gravecord.
//!
//! Release text is downloaded from GitHub's release JSON (the same response the updater already fetches). Because it is
//! untrusted remote text, it is stripped of HTML, markdown links, bare URLs, formatting marks and control/BiDi
//! characters, bounded in item count and character length, and rendered strictly as plain text.

use super::{State, Version};

/// Maximum bullet points shown under "New in this version".
pub const MAX_ITEMS: usize = 6;

/// Maximum Unicode scalar values kept per bullet point.
pub const MAX_ITEM_CHARS: usize = 200;

/// Raw release notes carried from the updater's feed answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseNotes {
    pub version: Version,
    pub body: String,
}

/// Boilerplate headings in stable releases whose bullet points are not user-facing changelog entries.
const SKIPPED_STABLE_HEADINGS: &[&str] = &[
    "install",
    "installation",
    "verify",
    "verification",
    "checksums",
    "sha-256",
    "reporting problems",
    "report a bug",
    "support",
    "assets",
    "downloads",
    "earlier fixes in this nightly series",
];

/// Returns `(heading, plain_text_bullets)` to show on the Gravecord settings page, or `None` when nothing should be
/// shown (offline, version mismatch, or no bullet list in the release notes).
pub fn notes_for_display(
    running: &Version,
    state: &State,
    notes: Option<&ReleaseNotes>,
) -> Option<(String, Vec<String>)> {
    let notes = notes?;
    let waiting = match state {
        State::Ready { version } | State::Downloading { version } => Version::parse(version).ok(),
        State::NotAvailable => None,
    };
    let (expected, heading) = match waiting {
        Some(ref next) if next != running => (next, dc_intl::msg!("gravecord.new-in", version = next)),
        _ => (running, dc_intl::t("gravecord.new-here").to_owned()),
    };
    if &notes.version != expected {
        return None;
    }
    let items = extract_bullets(&notes.body, notes.version.is_nightly());
    if items.is_empty() {
        return None;
    }
    Some((heading, items))
}

/// Parses a markdown heading line (`# ...` through `###### ...`), returning its trimmed heading text.
fn parse_heading(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.starts_with([' ', '\t']) {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim();
    (!text.is_empty()).then_some(text)
}

/// Whether `line` is a markdown thematic break (`---`, `***`, `___`).
fn is_horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < 3 {
        return false;
    }
    for marker in ['-', '*', '_'] {
        let mut count = 0usize;
        let mut ok = true;
        for ch in trimmed.chars() {
            if ch == marker {
                count += 1;
            } else if ch != ' ' && ch != '\t' {
                ok = false;
                break;
            }
        }
        if ok && count >= 3 {
            return true;
        }
    }
    false
}

/// Extracts a top-level bullet's text from a line starting with `- ` or `* ` (at most 2 leading spaces).
fn parse_bullet(line: &str) -> Option<&str> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 2 {
        return None;
    }
    let rest = &line[leading_spaces..];
    rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* "))
}

fn is_metadata_bullet(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.starts_with("version ")
        || lower.starts_with("built from commit")
        || lower.starts_with("sha-256")
        || lower.starts_with("sha256")
}

/// Extracts sanitized plain-text bullet items from a GitHub release `body`.
///
/// For a nightly release, only bullets under `### Changes in this build` are taken. For a stable release, bullets
/// across feature/fix sections are taken while skipping boilerplate install/verify/support sections.
pub fn extract_bullets(body: &str, nightly: bool) -> Vec<String> {
    let mut out = Vec::new();
    if nightly {
        let mut in_changes = false;
        for line in body.lines() {
            if let Some(heading) = parse_heading(line) {
                if in_changes {
                    break;
                }
                if heading.eq_ignore_ascii_case("changes in this build") {
                    in_changes = true;
                }
                continue;
            }
            if !in_changes {
                continue;
            }
            if is_horizontal_rule(line) {
                break;
            }
            if let Some(raw) = parse_bullet(line) {
                let clean = sanitize_bullet(raw);
                if !clean.is_empty() {
                    out.push(clean);
                    if out.len() >= MAX_ITEMS {
                        break;
                    }
                }
            }
        }
        return out;
    }

    let mut seen_heading = false;
    let mut skip_section = false;
    for line in body.lines() {
        if is_horizontal_rule(line) {
            if !out.is_empty() {
                break;
            }
            continue;
        }
        if let Some(heading) = parse_heading(line) {
            seen_heading = true;
            let lower = heading.to_ascii_lowercase();
            skip_section = SKIPPED_STABLE_HEADINGS
                .iter()
                .any(|skip| lower == *skip || lower.starts_with(&format!("{skip} ")));
            continue;
        }
        if skip_section {
            continue;
        }
        if let Some(raw) = parse_bullet(line) {
            let clean = sanitize_bullet(raw);
            if clean.is_empty() || (!seen_heading && is_metadata_bullet(&clean)) {
                continue;
            }
            out.push(clean);
            if out.len() >= MAX_ITEMS {
                break;
            }
        }
    }
    out
}

/// Strips HTML, markdown links, images, bare URLs, formatting marks, and control/BiDi characters, returning bounded
/// plain text safe to render directly.
pub fn sanitize_bullet(raw: &str) -> String {
    let text = strip_html_blocks(raw);
    let text = strip_html_comments(&text);
    let text = strip_html_tags(&text);
    let text = decode_entities(&text);
    let text = strip_markdown_images(&text);
    let text = unwrap_markdown_links(&text);
    let text = strip_bare_urls(&text);
    let text = strip_markdown_marks(&text);
    let text = clean_chars_and_whitespace(&text);
    truncate_chars(&text, MAX_ITEM_CHARS)
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let needle_bytes = needle.as_bytes();
    if needle_bytes.is_empty() || haystack.len() < needle_bytes.len() {
        return None;
    }
    let bytes = haystack.as_bytes();
    for start in 0..=bytes.len() - needle_bytes.len() {
        if bytes[start..start + needle_bytes.len()].eq_ignore_ascii_case(needle_bytes) {
            return Some(start);
        }
    }
    None
}

/// Removes `<script>...</script>` and `<style>...</style>` blocks including their inner text.
fn strip_html_blocks(input: &str) -> String {
    let mut current = input.to_owned();
    for tag in ["script", "style"] {
        let open_needle = format!("<{tag}");
        let close_needle = format!("</{tag}");
        while let Some(start) = find_ascii_ci(&current, &open_needle) {
            let after_open = start + open_needle.len();
            let valid_boundary = current.as_bytes().get(after_open).is_none_or(|b| {
                b.is_ascii_whitespace() || *b == b'>' || *b == b'/'
            });
            if !valid_boundary {
                break;
            }
            let tail = &current[after_open..];
            if let Some(close_rel) = find_ascii_ci(tail, &close_needle) {
                let close_start = after_open + close_rel;
                let end = current[close_start..]
                    .find('>')
                    .map_or(current.len(), |gt| close_start + gt + 1);
                current.replace_range(start..end, " ");
            } else {
                current.truncate(start);
                break;
            }
        }
    }
    current
}

fn strip_html_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("-->") {
            out.push(' ');
            rest = &after[end + 3..];
        } else {
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(&next) = bytes.get(i + 1)
            && (next.is_ascii_alphabetic() || matches!(next, b'/' | b'!' | b'?'))
        {
            if let Some(close_rel) = input[i + 1..].find('>') {
                out.push(' ');
                i = i + 1 + close_rel + 1;
                continue;
            }
            // Unclosed HTML tag: drop the rest so broken/hostile tags never leak through.
            break;
        }
        let ch = input[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        let replacement = [
            ("&amp;", "&"),
            ("&lt;", "<"),
            ("&gt;", ">"),
            ("&quot;", "\""),
            ("&#39;", "'"),
            ("&apos;", "'"),
            ("&nbsp;", " "),
            ("&mdash;", "\u{2014}"),
            ("&ndash;", "\u{2013}"),
        ]
        .iter()
        .find_map(|(entity, text)| after.strip_prefix(entity).map(|tail| (*text, tail)));
        if let Some((text, tail)) = replacement {
            out.push_str(text);
            rest = tail;
        } else {
            out.push('&');
            rest = &after[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Finds the matching `]` for `[` starting at `start`, returning its byte index.
fn find_matching_bracket(s: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, ch) in s[start..].char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(start + offset);
                }
            }
            _ => {}
        }
    }
    None
}

/// Finds the matching `)` for `(` starting at `start`, returning its byte index.
fn find_matching_paren(s: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, ch) in s[start..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(start + offset);
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_markdown_images(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(bang) = rest.find("![") {
        out.push_str(&rest[..bang]);
        let bracket = bang + 1;
        if let Some(close_bracket) = find_matching_bracket(rest, bracket)
            && rest.as_bytes().get(close_bracket + 1) == Some(&b'(')
            && let Some(close_paren) = find_matching_paren(rest, close_bracket + 1)
        {
            out.push(' ');
            rest = &rest[close_paren + 1..];
            continue;
        }
        out.push_str("![");
        rest = &rest[bang + 2..];
    }
    out.push_str(rest);
    out
}

fn unwrap_markdown_links(input: &str) -> String {
    let mut current = input.to_owned();
    for _ in 0..4 {
        let mut out = String::with_capacity(current.len());
        let mut rest = current.as_str();
        let mut changed = false;
        while let Some(open) = rest.find('[') {
            out.push_str(&rest[..open]);
            if let Some(close) = find_matching_bracket(rest, open) {
                let label = &rest[open + 1..close];
                let after = &rest[close + 1..];
                if after.starts_with('(')
                    && let Some(end_paren) = find_matching_paren(after, 0)
                {
                    out.push_str(label);
                    rest = &after[end_paren + 1..];
                    changed = true;
                    continue;
                }
                if after.starts_with('[')
                    && let Some(end_ref) = find_matching_bracket(after, 0)
                {
                    out.push_str(label);
                    rest = &after[end_ref + 1..];
                    changed = true;
                    continue;
                }
            }
            out.push('[');
            rest = &rest[open + 1..];
        }
        out.push_str(rest);
        current = out;
        if !changed {
            break;
        }
    }
    current
}

const URL_SCHEMES: &[&str] = &[
    "https://",
    "http://",
    "discord://",
    "javascript:",
    "vbscript:",
    "data:",
    "file://",
    "mailto:",
    "ftp://",
];

fn strip_bare_urls(input: &str) -> String {
    let mut out = Vec::new();
    for token in input.split_whitespace() {
        let trimmed = token.trim_matches(|ch: char| {
            matches!(ch, '(' | ')' | '[' | ']' | '<' | '>' | ',' | '.' | ';' | ':' | '"' | '\'')
        });
        let lower = trimmed.to_ascii_lowercase();
        if URL_SCHEMES.iter().any(|scheme| lower.starts_with(scheme)) {
            continue;
        }
        // Also strip a scheme embedded mid-token (e.g. `foo(https://evil.example)`).
        if let Some(pos) = URL_SCHEMES
            .iter()
            .filter_map(|scheme| find_ascii_ci(token, scheme))
            .min()
        {
            let prefix = token[..pos].trim_end_matches(['(', '<', '[']);
            if !prefix.is_empty() {
                out.push(prefix);
            }
            continue;
        }
        out.push(token);
    }
    out.join(" ")
}

fn strip_markdown_marks(input: &str) -> String {
    let stripped = input
        .replace("**", "")
        .replace("__", "")
        .replace("~~", "")
        .replace(['`', '*'], "");
    // Strip markdown italic underscores at word boundaries while keeping underscores inside identifiers.
    let chars: Vec<char> = stripped.chars().collect();
    let mut out = String::with_capacity(stripped.len());
    for (idx, &ch) in chars.iter().enumerate() {
        if ch == '_' {
            let prev_word = idx > 0 && chars[idx - 1].is_alphanumeric();
            let next_word = idx + 1 < chars.len() && chars[idx + 1].is_alphanumeric();
            if !(prev_word && next_word) {
                continue;
            }
        }
        out.push(ch);
    }
    out.trim_start_matches(['#', '>', ' ', '\t']).to_owned()
}

fn is_forbidden_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

fn clean_chars_and_whitespace(input: &str) -> String {
    let mut filtered = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '\r' | '\n' | '\t') {
            filtered.push(' ');
        } else if !is_forbidden_char(ch) {
            filtered.push(ch);
        }
    }
    let cleaned = filtered.replace("()", "").replace("[]", "");
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let limit = max_chars.saturating_sub(1);
    let mut cut = text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(idx, _)| idx);
    // Prefer a word boundary within the last 32 bytes so words are not split mid-word when avoidable.
    if let Some(space) = text[..cut].rfind(' ')
        && cut - space <= 32
        && space > 0
    {
        cut = space;
    }
    let prefix = text[..cut].trim_end_matches([' ', ',', ';', ':', '-', '(', '[']);
    format!("{prefix}\u{2026}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ver(text: &str) -> Version {
        Version::parse(text).expect("valid version")
    }

    #[test]
    fn nightly_takes_only_changes_in_this_build() {
        let body = r#"
<a href="https://www.patreon.com/loreanxavier"><img src="https://img.shields.io/badge/Patreon" alt="Support"></a>

- Version `0.6.0-nightly.202612171227`
- Built from commit `2a2d458f45da53a536897ea543dcf3e23ea31d39`

### Changes in this build

- **Server profiles.** Editing your profile for one server shows what it takes from your main profile now.
- **Invite to Voice ([#251](https://github.com/LoreanXavier/gravecord/issues/251)).** Clicking someone really sends the invite now.
- **Plus menu.** Opens above the plus button.

### Earlier fixes in this nightly series

- **Older fix.** Should never appear in Changes in this build.
"#;
        let items = extract_bullets(body, true);
        assert_eq!(
            items,
            vec![
                "Server profiles. Editing your profile for one server shows what it takes from your main profile now.",
                "Invite to Voice (#251). Clicking someone really sends the invite now.",
                "Plus menu. Opens above the plus button.",
            ]
        );
    }

    #[test]
    fn stable_takes_changelog_bullets_and_skips_verify_and_install() {
        let body = r#"
<a href="https://www.patreon.com/loreanxavier"><img src="https://img.shields.io/badge/Patreon" alt="Support"></a>

## gravecord 0.6.0

Summary paragraph.

### Go Live and calls
- **Streams no longer freeze:** socket rebinds automatically.
- **H.265 and AV1** encode and decode (#194).

### Focus, chat and navigation
- **Keyboard focus fixed:** Ctrl+Tab keeps working.

### Install
- Download `gravecord-setup.exe` below.

### Verify
- Built from commit `485a9f3de306dec9bf0cdbfbf112066238bb20f6`.
- SHA-256 of `gravecord-setup.exe`: `201158df7a2a`

---

- Footer bullet that must be ignored.
"#;
        let items = extract_bullets(body, false);
        assert_eq!(
            items,
            vec![
                "Streams no longer freeze: socket rebinds automatically.",
                "H.265 and AV1 encode and decode (#194).",
                "Keyboard focus fixed: Ctrl+Tab keeps working.",
            ]
        );
    }

    #[test]
    fn missing_section_or_no_bullets_returns_empty() {
        let nightly_no_section = "### Earlier fixes in this nightly series\n- Something older\n";
        assert!(extract_bullets(nightly_no_section, true).is_empty());

        let prose_only = "## gravecord 0.6.0\n\nJust a short paragraph with no list.\n";
        assert!(extract_bullets(prose_only, false).is_empty());

        let running = ver("0.6.0-nightly.202612171227");
        let notes = ReleaseNotes {
            version: running.clone(),
            body: nightly_no_section.to_owned(),
        };
        assert_eq!(
            notes_for_display(&running, &State::NotAvailable, Some(&notes)),
            None
        );
    }

    #[test]
    fn hostile_text_is_stripped_and_bounded() {
        let long_tail = "word ".repeat(80);
        let body = format!(
            "### Changes in this build\n\
             - <script>alert(1)</script><img src=x onerror=alert(1)>**Click [here](javascript:alert(1))** https://evil.example/a discord://-/hack \u{202E}rtl\x07text ![badge](https://evil.example/b.png) `code_name`\n\
             - <!-- hidden comment --><b>Bold</b> _italic_ ~~old~~ {long_tail}\n\
             - Item 3\n\
             - Item 4\n\
             - Item 5\n\
             - Item 6\n\
             - Item 7 must be dropped\n\
             - Item 8 must be dropped\n"
        );
        let items = extract_bullets(&body, true);
        assert_eq!(items.len(), MAX_ITEMS);
        assert!(!items[0].contains("script"));
        assert!(!items[0].contains("alert"));
        assert!(!items[0].contains("https://"));
        assert!(!items[0].contains("discord://"));
        assert!(!items[0].contains("javascript:"));
        assert!(!items[0].contains('\u{202E}'));
        assert!(!items[0].contains('\x07'));
        assert!(!items[0].contains('<'));
        assert!(items[0].contains("Click here"));
        assert!(items[0].contains("code_name"));

        assert!(!items[1].contains("hidden comment"));
        assert!(!items[1].contains("<b>"));
        assert!(items[1].chars().count() <= MAX_ITEM_CHARS);
        assert!(items[1].ends_with('\u{2026}'));
        assert!(!items.iter().any(|item| item.contains("Item 7")));
    }

    #[test]
    fn version_matching_handles_running_mismatch_and_waiting_update() {
        let running = ver("0.6.0");
        let body = "### Changes\n- Fixed video startup.\n".to_owned();

        // Exact match with running version -> "New in this version".
        let same = ReleaseNotes {
            version: ver("0.6.0"),
            body: body.clone(),
        };
        let shown = notes_for_display(&running, &State::NotAvailable, Some(&same)).unwrap();
        assert_eq!(shown.0, "New in this version");
        assert_eq!(shown.1, vec!["Fixed video startup."]);

        // Mismatch when no update is waiting -> hidden.
        let other = ReleaseNotes {
            version: ver("0.6.1"),
            body: body.clone(),
        };
        assert_eq!(
            notes_for_display(&running, &State::NotAvailable, Some(&other)),
            None
        );

        // Waiting newer version with matching notes -> "New in <version>".
        let ready = State::Ready {
            version: "0.6.1".to_owned(),
        };
        let shown_ready = notes_for_display(&running, &ready, Some(&other)).unwrap();
        assert_eq!(shown_ready.0, "New in 0.6.1");
        assert_eq!(shown_ready.1, vec!["Fixed video startup."]);

        // Waiting newer version, but notes still belong to old running version -> hidden.
        assert_eq!(notes_for_display(&running, &ready, Some(&same)), None);
    }
}

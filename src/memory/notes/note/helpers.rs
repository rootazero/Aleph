//! Serialization and utility helpers for knowledge notes.

use sha2::{Digest, Sha256};

/// Compute SHA-256 hex digest of content.
pub fn sha256_hex(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    hex::encode(hasher.finalize())
}

/// Return `true` if `s`, emitted unquoted in YAML flow context, would parse
/// as a non-string scalar (null, bool, number, etc.) and break a round-trip
/// to `Vec<String>`.
fn is_yaml_implicit_scalar(s: &str) -> bool {
    matches!(
        s,
        "" | "~"
            | "null"
            | "Null"
            | "NULL"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | "yes"
            | "Yes"
            | "YES"
            | "no"
            | "No"
            | "NO"
            | "on"
            | "On"
            | "ON"
            | "off"
            | "Off"
            | "OFF"
            | ".inf"
            | ".Inf"
            | ".INF"
            | "-.inf"
            | "-.Inf"
            | "-.INF"
            | ".nan"
            | ".NaN"
            | ".NAN"
    ) || s.parse::<i64>().is_ok()
        || s.parse::<f64>().is_ok()
        || s.starts_with("0x")
        || s.starts_with("-0x")
        || s.starts_with("+0x")
        || s.starts_with("0o")
        || s.starts_with("-0o")
        || s.starts_with("+0o")
}

/// Whether a string needs quoting to survive a YAML round-trip unchanged.
fn needs_yaml_quote(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\'' | '"'
                | ','
                | ':'
                | '['
                | ']'
                | '{'
                | '}'
                | '#'
                | '&'
                | '*'
                | '!'
                | '|'
                | '>'
                | '%'
                | '@'
                | '`'
        )
    }) || s.trim() != s
        || matches!(s, "-" | "?" | "---" | "...")
        || s.starts_with("- ")
        || s.starts_with("? ")
        || is_yaml_implicit_scalar(s)
}

/// Keep simple YAML scalars readable and use escaped double quotes for
/// whitespace or control characters that YAML would otherwise fold.
pub(crate) fn yaml_scalar(s: &str) -> String {
    if s.chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        // JSON string escapes are also valid in YAML double-quoted strings.
        use std::fmt::Write as _;

        let quoted = serde_json::to_string(s).expect("serializing a string to JSON cannot fail");
        let mut escaped = String::with_capacity(quoted.len());
        for c in quoted.chars() {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                let _ = write!(escaped, "\\u{:04x}", u32::from(c));
            } else {
                escaped.push(c);
            }
        }
        escaped
    } else if needs_yaml_quote(s) {
        format!("'{}'", s.replace('\'', "''"))
    } else {
        s.to_string()
    }
}

/// Serialize a string-valued sequence with the same YAML backend as the reader.
pub(super) fn yaml_string_list(key: &str, items: &[String]) -> String {
    crate::yaml::to_string(&std::collections::BTreeMap::from([(key, items)]))
        .expect("a mapping of strings to string sequences is representable in YAML")
}

/// Render passthrough frontmatter keys (see
/// [`super::parsing::ExtraFrontmatter`]) as YAML block lines, ready to be
/// appended inside a note's `---` fence.
///
/// Serialization goes through `crate::yaml` rather than hand-built strings:
/// the values are arbitrary YAML read back from disk (nested maps, sequences,
/// multi-line scalars), and only the emitter that produced them can be trusted
/// to quote them back correctly.
///
/// Returns `""` for an empty map, so a note without passthrough keys
/// serializes byte-for-byte as it did before this existed.
pub(crate) fn yaml_extra_block(extra: &super::parsing::ExtraFrontmatter) -> String {
    if extra.is_empty() {
        return String::new();
    }
    let mut map = crate::yaml::Mapping::new();
    for (k, v) in extra {
        // `Mapping` is keyed by `Value`; `ExtraFrontmatter` by `String`.
        // rust-doctor-disable-next-line excessive-clone
        map.insert(crate::yaml::Value::String(k.clone()), v.clone());
    }
    let Ok(rendered) = crate::yaml::to_string(&crate::yaml::Value::Mapping(map)) else {
        // Unrepresentable value: drop the passthrough block rather than emit a
        // half-serialized header that would make the whole note unparseable.
        // The known fields — the ones the note layer actually reasons about —
        // still round-trip.
        return String::new();
    };
    // A YAML emitter may frame a document with `---` / `...`; those markers
    // would close the note's own frontmatter fence early. Normalised rather
    // than trusted, because the framing is a property of whichever emitter
    // `crate::yaml` resolves to today — see `skill_manage::compose_skill_md`,
    // which answers this same question the same way.
    let body = rendered.strip_prefix("---\n").unwrap_or(&rendered);
    let body = body
        .strip_suffix("\n...\n")
        .map_or(body, |prefix| &body[..prefix.len() + 1]);
    if body.is_empty() || body.ends_with('\n') {
        body.to_owned()
    } else {
        format!("{body}\n")
    }
}

/// Sanitize a `category/filename` note path for safe use as a filesystem path.
/// Each path component is run through [`sanitize_title`] and joined with the
/// platform separator, preventing traversal out of the agent memory directory.
#[must_use]
pub fn sanitize_note_path(note_path: &str) -> String {
    note_path
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .map(sanitize_title)
        .collect::<Result<Vec<_>, _>>()
        .unwrap_or_default()
        .join("/")
}

/// Sanitize a note title for safe use as a filename.
///
/// Strips path separators, null bytes, and filesystem-unsafe characters
/// to prevent path traversal attacks from LLM-generated titles.
///
/// Returns `Err(AlephError::Validation)` if the title contains a `..` (any
/// path-traversal hint, before stripping — the lossy `replace("..", "")` made
/// `..foo` collapse to `foo` and silently collide with an existing `foo.md`)
/// or if the result is empty / all-dots / all-whitespace. Callers should
/// reject the operation rather than write a note with an unstable filename.
pub fn sanitize_title(title: &str) -> Result<String, crate::error::AlephError> {
    // Reject any path-traversal hint up front: the previous `replace("..", "")`
    // was lossy AND collision-prone. A legitimate note title never contains
    // `..`; any occurrence is either an LLM mistake or an attack. Fail closed
    // and let the caller re-prompt.
    if title.contains("..") {
        return Err(crate::error::AlephError::Validation(format!(
            "note title contains '..' (path traversal): {title:?}"
        )));
    }
    let cleaned: String = title
        .replace(['/', '\\', '\0', ':', '*', '?', '"', '<', '>', '|'], "")
        .trim()
        .to_string();
    // Titles are stored extensionless; a trailing ".md" leaking in (e.g. a
    // filename passed as a title) would otherwise produce a doubled "*.md.md"
    // file on disk. Strip it at this single filename chokepoint.
    let cleaned = crate::memory::notes::store::strip_md_ext(&cleaned).to_string();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.' || c.is_whitespace()) {
        return Err(crate::error::AlephError::Validation(format!(
            "note title sanitizes to empty: {title:?}"
        )));
    }
    Ok(cleaned)
}

/// Strip markdown-significant characters from a wikilink target after
/// `sanitize_title` has already removed path-traversal hazards. Obsidian-style
/// `[[target|alias]]` allows `|` as a separator; we strip both `|` and `]`
/// (and the bracket pair used to delimit the wikilink) so a malicious
/// `link_target` cannot break out of the `[[…]]` wrapping in the rendered
/// body. The stripped chars are dropped silently — the link is then
/// unambiguous to the markdown reader and to the link extractor.
#[must_use]
pub fn sanitize_wikilink_target(s: &str) -> String {
    s.replace(['|', ']', '[', '\n', '\r', '\0'], "")
}

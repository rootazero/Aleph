//! Markdown parsing helpers for knowledge notes.

use chrono::NaiveDate;
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::error::AlephError;

use crate::memory::markdown_frontmatter::{self, FrontmatterFenceError};

use super::types::{FactProvenance, ProvenanceOrigin};

/// Inline-comment provenance marker, e.g.
/// `\<!-- src: raw/abc, origin: raw_source, inferred: false -->`. The `src:`
/// segment is optional (e.g. inferred facts have no source).
pub static PROVENANCE_RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(
        r"<!--\s*(?:src:\s*([^,]+?),\s*)?origin:\s*(raw_source|prior_note|inferred|legacy|system)\s*,\s*inferred:\s*(true|false)\s*-->",
    ).expect("provenance marker regex must compile")
});

/// YAML frontmatter parsed from the top of a markdown note.
#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Frontmatter {
    #[serde(default)]
    pub(super) category: String,
    #[serde(default)]
    pub(super) tags: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_optional_date_string")]
    pub(super) created: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_date_string")]
    pub(super) updated: Option<String>,
    #[serde(default = "default_confidence")]
    pub(super) confidence: f32,
    #[serde(default)]
    pub(super) severity: super::types::Severity,
    #[serde(default, alias = "source_facts")]
    pub(super) source_notes: Vec<String>,
    #[serde(default)]
    pub(super) supersedes: Vec<String>,
    #[serde(default)]
    pub(super) superseded_by: Vec<String>,
    /// When `true`, the note is exempt from time decay and archival (the
    /// "permanent" core-knowledge tier). Absent in legacy notes → `false`.
    #[serde(default)]
    pub(super) permanent: bool,
    /// When `true`, `NoteDrift` has judged this note's information outdated or
    /// contradicted by a newer note. Read by `NoteDecay` to archive it out of
    /// active retrieval. Absent in legacy notes → `false`.
    #[serde(default)]
    pub(super) stale: bool,
    /// Typed relation edges (Gap A). Absent in legacy notes → empty.
    #[serde(default)]
    pub(super) relations: Vec<super::relation::Relation>,
    /// Obsidian / llm_wiki page-type (mirrors category). Absent in legacy notes → None.
    #[serde(default, rename = "type")]
    pub(super) note_type: Option<String>,
    /// Obsidian title frontmatter. Not mapped into KnowledgeNote.title (filename is SSOT).
    /// Round-trip only: kept so serde does not error on the field.
    #[allow(dead_code)]
    #[serde(default)]
    pub(super) title: Option<String>,
    /// Obsidian aliases from frontmatter `aliases:`. Absent in legacy notes → empty.
    #[serde(default)]
    pub(super) aliases: Vec<String>,
}

/// Accept a YAML date field as either a quoted string, a native YAML date
/// (which `crate::yaml` may surface as a Tagged value or other scalar
/// depending on version), or null. Re-serialize non-string variants and strip
/// surrounding quotes/whitespace so downstream callers always receive a clean
/// `YYYY-MM-DD`-shaped string (or `None` for empty/null).
fn deserialize_optional_date_string<'de, D>(d: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::Deserialize;
    let v = crate::yaml::Value::deserialize(d)?;
    Ok(match v {
        crate::yaml::Value::Null => None,
        crate::yaml::Value::String(s) => Some(s),
        other => {
            let s = crate::yaml::to_string(&other)
                .map_err(serde::de::Error::custom)?
                .trim()
                .trim_matches(|c: char| c == '\'' || c == '"' || c.is_whitespace())
                .to_string();
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        }
    })
}

pub(super) const fn default_confidence() -> f32 {
    1.0
}

/// Every frontmatter key [`Frontmatter`] models explicitly.
///
/// Anything else in a note's YAML header is **passthrough** — carried on
/// [`super::KnowledgeNote::extra_frontmatter`] and re-emitted verbatim by
/// `to_markdown`, so a key a human (or Obsidian, or an external tool) wrote
/// survives every rewrite instead of being silently destroyed by the first
/// write that passes through this layer.
///
/// `source_facts` is here because it is a serde `alias` for `source_notes`:
/// omitting it would re-emit the same data under two keys.
///
/// Kept in sync with the struct by
/// `tests::known_frontmatter_keys_covers_every_modelled_field`.
pub(super) const KNOWN_FRONTMATTER_KEYS: &[&str] = &[
    "aliases",
    "category",
    "confidence",
    "created",
    "permanent",
    "relations",
    "severity",
    "source_facts",
    "source_notes",
    "stale",
    "supersedes",
    "superseded_by",
    "tags",
    "title",
    "type",
    "updated",
];

/// Frontmatter keys the note layer does not model, preserved for round-trip.
///
/// `BTreeMap` (not `HashMap`): the emission order must be deterministic, or
/// every rewrite would shuffle the header and churn `content_hash`.
pub type ExtraFrontmatter = std::collections::BTreeMap<String, crate::yaml::Value>;

/// Collect the frontmatter keys `Frontmatter` does not model.
///
/// Parsed independently of `Frontmatter` rather than via `#[serde(flatten)]`:
/// flatten routes the whole struct through serde's buffered `Content`
/// representation, which would change how `deserialize_optional_date_string`
/// sees a native YAML date — a silent behaviour change on the parse path this
/// module's own regression tests were written to pin.
fn collect_extra_frontmatter(yaml: &str) -> ExtraFrontmatter {
    let Ok(crate::yaml::Value::Mapping(map)) = crate::yaml::from_str::<crate::yaml::Value>(yaml)
    else {
        return ExtraFrontmatter::new();
    };
    map.into_iter()
        .filter_map(|(k, v)| {
            // `crate::yaml`'s `Mapping` is keyed by `Value`, not by `String`,
            // so a key is a passthrough candidate only when it is a plain
            // string scalar. `ExtraFrontmatter` is keyed by `String` and the
            // re-emitter writes `key: value` lines, so a non-string key
            // (`1: x`, `[a]: x`) has nowhere to go; it is dropped rather than
            // stringified, because stringifying would change the key on the
            // round-trip and a changed key is worse than an absent one.
            //
            // The drop is announced. Both answers lose something, but only a
            // silent one leaves the author unable to find out: the next
            // rewrite of this note simply will not carry that line. The
            // warning names the workaround, because quoting the key turns it
            // into the string scalar this map can hold.
            let Some(k) = k.as_str().map(str::to_owned) else {
                tracing::warn!(
                    key = ?k,
                    "note frontmatter key is not a string scalar, so it cannot be carried \
                     through: the next rewrite of this note will drop that line. Quote the \
                     key (`\"2026\":`) to keep it"
                );
                return None;
            };
            if KNOWN_FRONTMATTER_KEYS.contains(&k.as_str()) {
                None
            } else {
                Some((k, v))
            }
        })
        .collect()
}

/// Split markdown content into parsed frontmatter, passthrough keys, and body.
pub fn split_frontmatter(
    content: &str,
) -> Result<(Frontmatter, ExtraFrontmatter, String), AlephError> {
    let (yaml_str, body) = markdown_frontmatter::split_frontmatter(content).map_err(|error| {
        AlephError::ConfigError {
            message: match error {
                FrontmatterFenceError::MissingOpening => {
                    "Note missing opening --- for YAML frontmatter"
                }
                FrontmatterFenceError::MissingClosing => {
                    "Note missing closing --- for YAML frontmatter"
                }
            }
            .to_string(),
            suggestion: None,
        }
    })?;

    let fm: Frontmatter = crate::yaml::from_str(yaml_str).map_err(|e| AlephError::ConfigError {
        message: format!("Failed to parse YAML frontmatter: {e}"),
        suggestion: None,
    })?;

    Ok((fm, collect_extra_frontmatter(yaml_str), body.to_owned()))
}

/// Parse an optional date string to a unix timestamp. Accepts RFC3339
/// (`2026-07-02T09:30:00Z`, second precision — what `to_markdown` now emits)
/// and the legacy `YYYY-MM-DD` (midnight UTC). Returns 0 if `None` or empty.
///
/// Day-granular dates made `updated_at` collapse to midnight on every reparse
/// from disk, so `list_notes`' `ORDER BY updated_at DESC` gave arbitrary
/// intra-day ordering after a rebuild — hence the second-precision format.
pub fn parse_date_to_unix(date: &Option<String>) -> Result<i64, AlephError> {
    let Some(s) = date.as_deref() else {
        return Ok(0);
    };
    let s = s.trim();
    if s.is_empty() {
        return Ok(0);
    }

    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Ok(dt.timestamp());
    }

    let nd = NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(|e| AlephError::ConfigError {
        message: format!("Invalid date '{s}': {e}"),
        suggestion: Some("Use RFC3339 or YYYY-MM-DD format".to_string()),
    })?;

    let dt = nd
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| AlephError::ConfigError {
            message: format!("Invalid time for date '{s}'"),
            suggestion: None,
        })?;
    Ok(dt.and_utc().timestamp())
}

/// Parse provenance for one fact line. Returns `Default` (Legacy) when the fact
/// carries no recognizable marker.
#[must_use]
pub fn fact_provenance_for(fact: &str) -> super::types::FactProvenance {
    if let Some(caps) = PROVENANCE_RE.captures(fact) {
        let source_id = caps.get(1).map(|m| m.as_str().trim().to_string());
        let origin = match caps.get(2).map(|m| m.as_str()).unwrap_or("legacy") {
            "raw_source" => ProvenanceOrigin::RawSource,
            "prior_note" => ProvenanceOrigin::PriorNote,
            "inferred" => ProvenanceOrigin::Inferred,
            "system" => ProvenanceOrigin::System,
            _ => ProvenanceOrigin::Legacy,
        };
        let inferred = caps.get(3).map(|m| m.as_str() == "true").unwrap_or(false);
        FactProvenance {
            origin,
            source_id,
            inferred,
        }
    } else {
        FactProvenance::default()
    }
}

/// Find the trailing block that would consume an appended top-level bullet.
pub(super) fn trailing_literal_block(body: &str) -> Option<usize> {
    let mut probe = String::with_capacity(body.len() + 5);
    probe.push_str(body);
    probe.push_str("\n\n- x");
    let bullet_start = body.len() + 2;
    Parser::new(&probe)
        .into_offset_iter()
        .find_map(|(event, range)| {
            (matches!(
                event,
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_)) | Tag::HtmlBlock)
            ) && range.start < bullet_start
                && range.end > bullet_start)
                .then(|| body[..range.start].rfind('\n').map_or(0, |i| i + 1))
        })
}

/// Locate the complete top-level paragraphs available to the generated footer.
/// A candidate inside author prose or Markdown markup excludes its whole block.
pub(super) fn standalone_footer_boundary(body: &str, start: usize) -> usize {
    let mut boundary = start;
    let mut depth = 0;
    let mut block_end = 0;
    for (event, range) in Parser::new(body).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    block_end = range.end;
                    if range.start < start || !matches!(tag, Tag::Paragraph) {
                        boundary = boundary.max(block_end);
                    }
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            Event::Code(_) | Event::InlineHtml(_) if range.end > start => {
                boundary = boundary.max(block_end);
            }
            _ => {}
        }
    }
    boundary
}

/// Project top-level dash bullets and their provenance together. Preserve
/// legacy indented continuations while skipping literal blocks.
pub(super) fn extract_facts_and_provenance(body: &str) -> (Vec<String>, Vec<FactProvenance>) {
    let mut item_ranges = Vec::new();
    let mut literal_blocks = Vec::new();
    let mut depth = 0;
    let mut root_unordered_list = false;
    for (event, range) in Parser::new(body).into_offset_iter() {
        match event {
            Event::Start(tag) => {
                if depth == 0 {
                    root_unordered_list = matches!(tag, Tag::List(None));
                } else if depth == 1 && root_unordered_list && matches!(tag, Tag::Item) {
                    item_ranges.push(range.clone());
                }
                if matches!(
                    tag,
                    Tag::CodeBlock(CodeBlockKind::Fenced(_)) | Tag::HtmlBlock
                ) {
                    literal_blocks.push(range);
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            _ => {}
        }
    }

    let mut facts: Vec<String> = Vec::new();
    let mut provenance = Vec::new();
    let mut in_fact = false;
    let mut items = item_ranges.into_iter().peekable();
    let mut literals = literal_blocks.into_iter().peekable();
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        let start = offset;
        offset += line.len();
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        while literals.peek().is_some_and(|range| range.end <= start) {
            literals.next();
        }
        while items.peek().is_some_and(|item| item.end <= start) {
            items.next();
            in_fact = false;
        }
        if literals.peek().is_some_and(|range| range.start < offset) {
            continue;
        }
        if let Some(fact) = line
            .strip_prefix("- ")
            .filter(|_| items.peek().is_some_and(|item| item.start == start))
        {
            facts.push(fact.to_owned());
            provenance.push(fact_provenance_for(fact));
            in_fact = true;
        } else if !trimmed.is_empty() && indent >= 2 && in_fact {
            let current = facts
                .last_mut()
                .expect("in_fact is set after pushing a fact");
            current.push('\n');
            current.push_str(line);
        } else {
            in_fact = false;
        }
    }
    (facts, provenance)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A non-string mapping key has nowhere to go: `ExtraFrontmatter` is
    /// `String`-keyed and the re-emitter writes `key: value` lines. Pin that
    /// it is dropped **and** that dropping it does not take its siblings with
    /// it — under the previous `String`-keyed `Mapping` such a document failed
    /// to parse at all and lost every passthrough key, so the narrowing is the
    /// property worth guarding.
    ///
    /// The quoted case is the positive control: without it, an assertion that
    /// `2026` is absent would also pass if `collect_extra_frontmatter` had
    /// stopped returning anything.
    #[test]
    fn a_non_string_frontmatter_key_is_dropped_without_taking_its_siblings() {
        let extra = collect_extra_frontmatter("2026: a year used as a key\nproject: aleph\n");
        assert_eq!(
            extra.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["project"],
            "the string key must survive, and the numeric key must be absent rather \
             than stringified into one that would round-trip as `'2026':`"
        );

        let quoted = collect_extra_frontmatter("'2026': kept\nproject: aleph\n");
        assert_eq!(
            quoted.keys().map(String::as_str).collect::<Vec<_>>(),
            vec!["2026", "project"],
            "quoting makes it a string scalar, which is exactly the workaround the \
             dropped-key warning names — if this fails, the warning is lying"
        );
    }
}

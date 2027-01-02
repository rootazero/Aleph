//! Parse observed Core results before tool output is shortened for the model.
//! The caller binds the trusted tool or inbound attachment to its call and session.

use crate::security::content_sanitizer::{
    split_external_fence, FENCE_CLOSE_PREFIX, FENCE_OPEN_PREFIX,
};
use crate::utils::text_format::truncate_bytes;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use url::Url;

const MAX_TITLE_BYTES: usize = 256;
pub(super) const MAX_EXCERPT_BYTES: usize = 1024;
pub(super) const MAX_LOCATOR_BYTES: usize = 8192;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedSource {
    pub locator: String,
    pub title: String,
    pub excerpt: String,
    /// SHA-256 of the entire observed text, including any returned line numbers.
    pub digest: String,
    pub lead_only: bool,
    pub private: bool,
}

#[derive(PartialEq)]
enum SourceKind {
    Snippet,
    Document,
    PrivateMaterial,
}

#[must_use]
pub fn capture(tool: &str, output: &Value) -> Vec<ObservedSource> {
    if output.get("success").is_some_and(|v| v != true) || !output["error"].is_null() {
        return Vec::new();
    }
    let source = match tool {
        "search" => {
            return output["results"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(search_result)
                .collect();
        }
        "web_fetch" => web_fetch(output),
        "file_read" if output["success"] == true => file_read(output),
        "attachment" => attachment(output),
        "experiment" => output["summary"].as_str().and_then(|text| {
            observe(
                format!("experiment:///{}", output["id"].as_str()?),
                Some("Measured comparison"),
                text,
                SourceKind::PrivateMaterial,
            )
        }),
        _ => None,
    };
    source.into_iter().collect()
}

fn search_result(row: &Value) -> Option<ObservedSource> {
    let (text, kind) = match row["full_content"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
    {
        Some(body) => (body, SourceKind::Document),
        None => (row["snippet"].as_str()?, SourceKind::Snippet),
    };
    observe(web_locator(row)?, row["title"].as_str(), text, kind)
}

fn web_fetch(output: &Value) -> Option<ObservedSource> {
    let content = output["content"].as_str()?;
    // Focus, random boundary IDs and local retrieval footers are not page text.
    let body = if content.contains(FENCE_OPEN_PREFIX) || content.contains(FENCE_CLOSE_PREFIX) {
        split_external_fence(content)?.interior
    } else {
        content
    };
    observe(
        web_locator(output)?,
        output["title"].as_str(),
        body,
        SourceKind::Document,
    )
}

fn web_locator(output: &Value) -> Option<String> {
    canonical_web_locator(output["url"].as_str()?.trim())
}

pub(super) fn canonical_web_locator(raw: &str) -> Option<String> {
    if raw.len() > MAX_LOCATOR_BYTES {
        return None;
    }
    let mut url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    // Keep the actual host, path and query so the locator remains retrievable.
    url.set_fragment(None);
    Some(url.into())
}

fn file_read(output: &Value) -> Option<ObservedSource> {
    let path = output["path"].as_str()?;
    let name = Path::new(path).file_name()?.to_str()?;
    observe(
        path.to_owned(),
        Some(name),
        output["content"].as_str()?,
        SourceKind::PrivateMaterial,
    )
}

fn attachment(output: &Value) -> Option<ObservedSource> {
    let mime = output["mime_type"]
        .as_str()?
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase();
    if !mime.starts_with("text/")
        && !matches!(mime.as_str(), "application/json" | "application/xml")
    {
        return None;
    }
    // agent.run carries base64; the channel has already decoded it and minted an ID.
    let (id, title, bytes) = match &output["data"] {
        Value::String(data) => {
            let name = output["name"].as_str()?;
            (name, Some(name), STANDARD.decode(data).ok()?)
        }
        data @ Value::Array(_) => (
            output["id"].as_str()?,
            output["filename"].as_str(),
            Vec::<u8>::deserialize(data).ok()?,
        ),
        _ => return None,
    };
    if matches!(id.trim(), "" | "." | "..") || id.len() > MAX_LOCATOR_BYTES {
        return None;
    }
    let mut locator = Url::parse("attachment:///").ok()?;
    locator.path_segments_mut().ok()?.push(id);
    observe(
        locator.into(),
        title,
        std::str::from_utf8(&bytes).ok()?,
        SourceKind::PrivateMaterial,
    )
}

fn observe(
    locator: String,
    title: Option<&str>,
    text: &str,
    kind: SourceKind,
) -> Option<ObservedSource> {
    if locator.len() > MAX_LOCATOR_BYTES
        || locator.trim().is_empty()
        || text.trim().is_empty()
        || text.contains('\0')
    {
        return None;
    }
    let title = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&locator);
    // Preserve indentation and line numbers unless they would fill the entire excerpt.
    let excerpt = truncate_bytes(text, MAX_EXCERPT_BYTES);
    let excerpt = if excerpt.trim().is_empty() {
        truncate_bytes(text.trim_start(), MAX_EXCERPT_BYTES)
    } else {
        excerpt
    };
    Some(ObservedSource {
        title: truncate_bytes(title, MAX_TITLE_BYTES).to_owned(),
        excerpt: excerpt.to_owned(),
        digest: hex::encode(Sha256::digest(text.as_bytes())),
        locator,
        lead_only: kind == SourceKind::Snippet,
        private: kind == SourceKind::PrivateMaterial,
    })
}

#[cfg(test)]
mod tests;

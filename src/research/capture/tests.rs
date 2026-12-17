use super::*;
use crate::builtin_tools::{
    file_ops::read::FileReadOutput,
    search::{SearchOutput, SearchResult},
    web_fetch::{Extractor, WebFetchResult},
};
use crate::gateway::{channel, handlers::agent};
use crate::security::content_sanitizer::{wrap_external_content, ContentSource};
use serde_json::{json, to_value};

#[test]
fn research_capture_rejects_snippet_as_fact() {
    let row = SearchResult {
        title: "Results".into(),
        url: "HTTPS://Example.ORG:443/a#summary".into(),
        snippet: "A short preview".into(),
        relevance_score: None,
        published_date: None,
        full_content: None,
        provider: None,
        query_index: None,
    };
    let output = SearchOutput {
        results: vec![
            row.clone(),
            SearchResult {
                full_content: Some("  ".into()),
                ..row.clone()
            },
            SearchResult {
                full_content: Some("The actual document".into()),
                ..row
            },
        ],
        query: "unrelated question".into(),
        queries: vec![],
        provider_used: "test".into(),
        notes: vec![],
    };
    let sources = capture("search", &to_value(output).unwrap());
    assert_eq!(sources.len(), 3);
    let lead = &sources[0];
    assert!(lead.lead_only && sources[1].lead_only);
    assert_eq!(lead.excerpt, "A short preview");
    assert_eq!(lead.locator, "https://example.org/a");
    assert!(!lead.private);
    let document = &sources[2];
    assert!(!document.lead_only);
    assert_eq!(document.excerpt, "The actual document");
    assert_ne!(lead.digest, document.digest);
}

fn fetch(body: &str) -> Value {
    let url = "https://example.org:443/book?edition=3".to_owned();
    let fenced = wrap_external_content(body, ContentSource::WebFetch { url: url.clone() });
    to_value(WebFetchResult {
        url,
        title: None,
        content: format!("[fetch_focus: question]\n\n{fenced}\nlocal retrieval footer"),
        extractor: Extractor::Readability,
    })
    .unwrap()
}

#[test]
fn fetch_versions_the_body_without_focus_random_boundary_or_local_footer() {
    let page = fetch("abc");
    let first = capture("web_fetch", &page);
    let second = capture("web_fetch", &fetch("abc"));
    assert_eq!(first.len(), 1);
    assert_eq!(first, second);
    let source = &first[0];
    assert!(!source.lead_only && !source.private);
    assert_eq!(source.excerpt, "abc");
    assert_eq!(source.locator, "https://example.org/book?edition=3");
    assert_eq!(
        source.digest,
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert!(capture("web_fetch", &fetch("  ")).is_empty());
}

#[test]
fn file_read_preserves_the_returned_window_and_skips_empty_stubs() {
    let mut output = to_value(FileReadOutput {
        success: true,
        path: "/project/资料.md".into(),
        content: "   42\t正文\n".into(),
        size: 500,
        total_lines: 50,
        returned_lines: 1,
        truncated: true,
        message: "Showing lines 42-42 of 50.".into(),
        image_base64: None,
        format: None,
    })
    .unwrap();
    let sources = capture("file_read", &output);
    assert_eq!(sources.len(), 1);
    let source = &sources[0];
    assert!(source.private && !source.lead_only);
    assert_eq!(source.locator, "/project/资料.md");
    assert_eq!(source.title, "资料.md");
    assert_eq!(source.excerpt, "   42\t正文\n");
    output["success"] = json!(false);
    assert!(capture("file_read", &output).is_empty());
    output["success"] = json!(true);
    output["content"] = json!("");
    output["image_base64"] = json!("YWJj");
    assert!(capture("file_read", &output).is_empty());
}

#[test]
fn inbound_text_attachments_are_private_and_versioned_from_decoded_bytes() {
    let rpc = to_value(agent::Attachment {
        name: "my notes.txt".into(),
        mime_type: "text/plain; charset=utf-8".into(),
        data: "YWJj".into(),
    })
    .unwrap();
    let channel = to_value(channel::Attachment {
        id: "upload-1".into(),
        mime_type: "text/plain".into(),
        filename: Some("my notes.txt".into()),
        data: Some(b"abc".to_vec()),
        url: None,
        path: None,
        size: Some(3),
        is_voice_note: false,
        is_video_note: false,
    })
    .unwrap();
    let first = capture("attachment", &rpc);
    let second = capture("attachment", &channel);
    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    for source in [&first[0], &second[0]] {
        assert!(source.private && !source.lead_only);
        assert_eq!(source.excerpt, "abc");
        assert_eq!(source.title, "my notes.txt");
    }
    assert_eq!(first[0].digest, second[0].digest);
    assert!(second[0].locator.ends_with("upload-1"));
}

#[test]
fn empty_invalid_and_failed_results_cannot_create_sources() {
    for (tool, output) in [
        ("research_contribute", fetch("not observed")),
        (
            "search",
            json!({"success":false, "results":[{"url":"https://example.org", "snippet":"lead"}]}),
        ),
        (
            "search",
            json!({"results":[{"url":"file:///a","snippet":"lead"}, {"url":"https://example.org"}]}),
        ),
        (
            "file_read",
            json!({"path":"/notes", "content":"not confirmed"}),
        ),
        (
            "web_fetch",
            json!({"url":"https://example.org", "content":"error", "error":"failed"}),
        ),
        (
            "attachment",
            json!({"name":"a", "mime_type":"text/plain", "data":"@@@@"}),
        ),
        (
            "attachment",
            json!({"name":"a", "mime_type":"image/jpeg", "data":"YWJj"}),
        ),
        (
            "attachment",
            json!({"id":"a", "mime_type":"text/plain", "data":[255]}),
        ),
        (
            "attachment",
            json!({"id":"a", "mime_type":"text/plain", "data":[256]}),
        ),
    ] {
        assert!(capture(tool, &output).is_empty(), "{tool}: {output}");
    }
}

#[test]
fn a_broken_page_boundary_or_unusable_locator_cannot_be_cited() {
    let mut page = fetch("body");
    let damaged = page["content"]
        .as_str()
        .unwrap()
        .replace(FENCE_CLOSE_PREFIX, "missing");
    page["content"] = json!(damaged);
    assert!(capture("web_fetch", &page).is_empty());

    let mut page = fetch("body");
    for url in [
        "https://alice@example.org".to_owned(),
        format!("https://example.org/{}", "x".repeat(MAX_LOCATOR_BYTES)),
    ] {
        page["url"] = json!(url);
        assert!(capture("web_fetch", &page).is_empty());
    }
    let attachment = json!({"name":"..", "mime_type":"text/plain", "data":"YWJj"});
    assert!(capture("attachment", &attachment).is_empty());
}

#[test]
fn long_leading_space_cannot_turn_an_observation_into_a_blank_excerpt() {
    let sources = capture(
        "web_fetch",
        &fetch(&format!("{}body", " ".repeat(MAX_EXCERPT_BYTES))),
    );
    assert_eq!(sources[0].excerpt, "body");
}

#[test]
fn long_unicode_material_is_bounded_without_losing_the_full_version() {
    let prefix = "界".repeat(MAX_EXCERPT_BYTES);
    let mut wire = fetch(&format!("{prefix}A"));
    wire["title"] = json!("🧭".repeat(MAX_TITLE_BYTES));
    let first = capture("web_fetch", &wire);
    let second = capture("web_fetch", &fetch(&format!("{prefix}B")));
    let a = &first[0];
    let b = &second[0];
    assert_eq!(a.excerpt, "界".repeat(MAX_EXCERPT_BYTES / 3));
    assert_eq!(a.title, "🧭".repeat(MAX_TITLE_BYTES / 4));
    assert_eq!(a.excerpt, b.excerpt);
    assert_ne!(a.digest, b.digest);
}

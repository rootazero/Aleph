//! `artifact_publish` — hand the user the finished work product.
//!
//! # Why this is a tool and not a heuristic
//!
//! Aleph could have tried to *detect* the final result: take the last assistant
//! message of a run, or the longest one, or the one after the last tool call,
//! and render that. Every version of that is the harness deciding what the work
//! was — a judgement the model is far better placed to make and the only entity
//! that actually knows (R7). So the model declares it, with a tool (R8), and
//! the code does nothing but render and store what it was handed.
//!
//! # Why the output is a document and not a chat message
//!
//! A long report inside a chat bubble is unreadable and unkeepable: it scrolls
//! away, it cannot be printed, and it dies with the conversation. Published
//! here it becomes a durable artifact. Panel lists it in Conversation files,
//! where the user can open it in a browser or save a copy for offline reading.
//!
//! # What it is not
//!
//! It is not `session.export_html`. That renders the *conversation*; this
//! renders the *result*. Confusing the two is what this tool exists to end.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use shared_ui_logic::transcript::mermaid::{layout_flowchart, FlowchartFallback};
use tracing::warn;

use crate::artifacts::{ArtifactOrigin, ArtifactRecord, ArtifactStore};
use crate::error::{AlephError, Result};
use crate::export::{
    collect_artifacts_with_drops, exported_document_bytes, render_document_html_with_diagram,
    ExportDocument, MAX_EXPORTED_DOCUMENT_BYTES,
};
use crate::gateway::event_emitter::artifact_ping::publish_artifact_ping;
use crate::tools::turn_context::current_turn_context;
use crate::tools::AlephTool;

/// Longest slug taken from the title, in characters. Leaves room under the
/// store's own filename ceiling for the extension.
const MAX_SLUG_CHARS: usize = 60;

/// Filename stem used when a title slugifies to nothing (punctuation only).
const FALLBACK_STEM: &str = "deliverable";

/// Most figures one document may name. A deliverable that wants a hundred
/// images is not a deliverable; the byte budget in [`crate::export`] would
/// refuse them anyway, this just refuses them earlier and says so.
const MAX_FIGURES: usize = 12;

/// Arguments for `artifact_publish`.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct ArtifactPublishArgs {
    /// Title of the document, as the user should see it. It is rendered as the
    /// page heading, so `content` should not repeat it.
    pub title: String,

    /// The deliverable itself, in Markdown. Headings, lists, tables, code and
    /// links all render; raw HTML is escaped, not executed. Start at the first
    /// real section — the title is already on the page above this.
    pub content: String,

    /// Artifact ids from this session to embed as figures, in the order they
    /// should appear. Get them from the tool result that produced them: the
    /// ids of the media a tool settled are reported there, under
    /// `_media_artifacts`.
    #[serde(default)]
    pub figures: Vec<String>,

    /// Optional Mermaid flowchart (TD or LR, rectangular nodes and --> edges).
    /// Invalid, unsafe, cyclic or oversized diagrams are rejected before publication.
    #[serde(default)]
    pub diagram: Option<String>,
}

/// Result of a successful publish.
///
/// Deliberately no `_display` field. `media_send` has one and the `_` prefix
/// suggests the infrastructure treats it specially — it does not: nothing in
/// the repository reads `_display`, only `_media`. Copying the convention would
/// propagate that fiction.
#[derive(Debug, Clone, Serialize)]
pub struct ArtifactPublishOutput {
    /// What just happened, in the model's own working language.
    ///
    /// Carries one fact the model cannot infer from anywhere else: the document
    /// is already in front of the user. Without it the very next move is to
    /// paste the whole report into the reply as well, which is precisely the
    /// chat-bubble burial this tool exists to avoid.
    pub published: String,
    /// Store id of the published document.
    pub artifact_id: String,
    /// Filename it was stored under.
    pub filename: String,
    /// Size of the rendered document in bytes.
    pub size: u64,
    /// Figure ids that could not be embedded, with why. Reported rather than
    /// swallowed so the model can correct an id instead of believing a figure
    /// made it in.
    pub skipped_figures: Vec<String>,
}

/// The `artifact_publish` tool.
#[derive(Clone, Default)]
pub struct ArtifactPublishTool;

impl ArtifactPublishTool {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

#[async_trait]
impl AlephTool for ArtifactPublishTool {
    const NAME: &'static str = "artifact_publish";
    const DESCRIPTION: &'static str = "Publish the finished work product as a standalone document \
         the user can read, keep and share. In Panel, it is available from Conversation files. \
         Use this when the task produced something worth having on its own — a report, an \
         analysis, a plan, a summary, a spec, a comparison — instead of burying it in a chat \
         message that scrolls away. Do NOT use it for a short conversational reply, an \
         acknowledgement, or a progress update; just answer normally for those. \
         `content` is Markdown: headings, lists, tables, code blocks and links all render. Raw \
         HTML is escaped, and the document loads no remote resources, so images must come from \
         `figures` (artifact ids already stored in this session, e.g. a chart a previous tool \
         produced) rather than from Markdown image links. Publishing again creates a new \
         document; it never overwrites an earlier one. Optional `diagram` accepts a bounded, \
         acyclic Mermaid flowchart (TD or LR, rectangular nodes and --> edges), rendered offline. \
         Unsupported syntax, active markup, external references and oversized diagrams fail \
         before publication; simplify the diagram and retry.";
    type Args = ArtifactPublishArgs;
    type Output = ArtifactPublishOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        let title = args.title.trim();
        if title.is_empty() {
            return Err(AlephError::tool("artifact_publish requires a title"));
        }
        if args.content.trim().is_empty() {
            return Err(AlephError::tool(
                "artifact_publish requires content: the document body cannot be empty",
            ));
        }

        // Without a turn there is no session to attribute the document to, and
        // a deliverable nobody can find is not a deliverable. Unlike the media
        // harvest — which is a side effect of a call that already succeeded and
        // so degrades silently — publishing IS the call, so this fails loudly.
        let turn = current_turn_context().ok_or_else(|| {
            AlephError::tool(
                "artifact_publish has no session context; it can only run inside an agent turn",
            )
        })?;
        let session_key = turn.session_key.to_key_string();
        let run_id = (!turn.run_id.is_empty()).then_some(turn.run_id.as_str());

        let store = ArtifactStore::shared().ok_or_else(|| {
            AlephError::tool("artifact_publish is unavailable: no artifact directory")
        })?;

        publish_document(args, store, &session_key, run_id, &turn.channel_id).await
    }
}

/// Validate and render before the only artifact commit boundary.
/// Only Core-rendered bytes enter the deliverable path. A retry must match the
/// original sidecar and content, even if the receipt was already committed.
pub(crate) async fn publish_office<G>(
    store: &ArtifactStore,
    receipt: &aleph_protocol::workbench::ExportReceipt,
    bytes: Option<&[u8]>,
    digest: &[u8],
    authorize: impl FnOnce() -> Option<G>,
) -> std::result::Result<(), crate::workbench::WorkbenchError> {
    use crate::workbench::WorkbenchError as Error;
    use aleph_protocol::workbench::OfficeFormat;
    use sha2::{Digest, Sha256};
    let (ext, mime) = match receipt.format {
        OfficeFormat::Markdown => ("md", "text/markdown"),
        OfficeFormat::Csv => ("csv", "text/csv"),
        OfficeFormat::Html => ("html", "text/html"),
    };
    let session = &receipt.key.session;
    let name = format!(
        "{}-v{}.{}",
        slug_filename(&receipt.key.id).trim_end_matches(".html"),
        receipt.revision.0,
        ext
    );
    if let Some(bytes) = bytes {
        if Sha256::digest(bytes).as_slice() != digest {
            return Err(Error::RequestMismatch);
        }
        store
            .put_with_id(
                receipt.artifact_id.parse().map_err(|_| Error::Invalid)?,
                session,
                None,
                ArtifactOrigin::Deliverable,
                &name,
                mime,
                bytes,
                Some(authorize),
            )
            .await
            .map_err(|e| match e {
                crate::artifacts::ArtifactError::Io(ref error)
                    if error.kind() == std::io::ErrorKind::PermissionDenied =>
                {
                    Error::Denied
                }
                _ => Error::Unavailable(e.to_string()),
            })?;
        publish_artifact_ping(session);
    } else {
        let (record, stored) = store
            .read(session, &receipt.artifact_id)
            .await
            .map_err(|_| Error::NotFound)?;
        if record.id != receipt.artifact_id
            || record.session_key != *session
            || record.origin != ArtifactOrigin::Deliverable
            || record.filename != name
            || record.mime_type != mime
            || Sha256::digest(&stored).as_slice() != digest
        {
            return Err(Error::RequestMismatch);
        }
    }
    Ok(())
}

async fn publish_document(
    args: ArtifactPublishArgs,
    store: &ArtifactStore,
    session_key: &str,
    run_id: Option<&str>,
    channel_id: &str,
) -> Result<ArtifactPublishOutput> {
    let title = args.title.trim();
    let diagram = args
        .diagram
        .as_deref()
        .map(layout_flowchart)
        .transpose()
        .map_err(|reason| {
            AlephError::tool(format!(
                "artifact_publish rejected diagram: {}",
                diagram_error(reason)
            ))
        })?;
    let (figures, skipped_figures) = resolve_figures(store, session_key, &args.figures).await;

    let doc = ExportDocument {
        title: title.to_string(),
        provenance: provenance_line(),
        markdown: args.content,
    };

    // Refuse before the document is built: the store would reject it
    // anyway, and the model is told why instead of watching a document
    // that was rendered in full get refused at the store's door.
    let projected = exported_document_bytes(doc.markdown.len() as u64, &figures);
    if projected > MAX_EXPORTED_DOCUMENT_BYTES {
        return Err(AlephError::tool(format!(
                "failed to publish the deliverable: the document would be {projected} bytes, over the {} byte limit",
                MAX_EXPORTED_DOCUMENT_BYTES
            )));
    }

    let html = render_document_html_with_diagram(&doc, &figures, diagram.as_ref());
    // The projection above counts the body text; the rendered markup is
    // larger, so the finished size is checked exactly here.
    if html.len() as u64 > MAX_EXPORTED_DOCUMENT_BYTES {
        return Err(AlephError::tool(format!(
            "failed to publish the deliverable: the document is {} bytes, over the {} byte limit",
            html.len(),
            MAX_EXPORTED_DOCUMENT_BYTES
        )));
    }

    let record = store
        .put(
            session_key,
            run_id,
            ArtifactOrigin::Deliverable,
            &slug_filename(title),
            "text/html",
            html.as_bytes(),
        )
        .await
        .map_err(|e| {
            crate::research::runtime::record_publication_rollback();
            AlephError::tool(format!("failed to publish the deliverable: {e}"))
        })?;

    // Content-free invalidation ping: the pane re-reads the authoritative
    // list. See `gateway::event_emitter::artifact_ping` for why the frame
    // deliberately carries nothing else.
    publish_artifact_ping(session_key);

    Ok(ArtifactPublishOutput {
        published: published_line(title, record.size, channel_id),
        artifact_id: record.id,
        filename: record.filename,
        size: record.size,
        skipped_figures,
    })
}

fn diagram_error(reason: FlowchartFallback) -> &'static str {
    match reason {
        FlowchartFallback::SourceLimit => "source exceeds 8192 bytes; shorten the flowchart",
        FlowchartFallback::NodeLimit => "more than 48 nodes; split the flowchart",
        FlowchartFallback::EdgeLimit => "more than 96 edges; remove edges or split the flowchart",
        FlowchartFallback::LabelLimit => "label exceeds 80 characters; shorten node labels",
        FlowchartFallback::CanvasLimit => {
            "layout exceeds canvas limits; split the flowchart or shorten labels"
        }
        FlowchartFallback::Unsupported => {
            "unsupported syntax; use flowchart TD or LR with rectangular nodes and --> edges"
        }
        FlowchartFallback::Unsafe => {
            "active markup or external references are not allowed; use plain text labels"
        }
        FlowchartFallback::Cycle => {
            "cycle detected; remove back edges to make an acyclic flowchart"
        }
    }
}

/// Read the named figures, reporting the ones that could not be used.
///
/// A bad id is not fatal: the report is still worth publishing without one of
/// its charts, and the model is told exactly which id failed so it can fix the
/// reference rather than assume the figure is there.
async fn resolve_figures(
    store: &ArtifactStore,
    session_key: &str,
    ids: &[String],
) -> (Vec<crate::export::ExportArtifact>, Vec<String>) {
    let mut records: Vec<ArtifactRecord> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();

    for id in ids.iter().take(MAX_FIGURES) {
        match store.read(session_key, id).await {
            Ok((record, _bytes)) => records.push(record),
            Err(e) => {
                warn!(artifact_id = %id, error = %e, "figure skipped while publishing a deliverable");
                skipped.push(format!("{id}: {e}"));
            }
        }
    }
    for id in ids.iter().skip(MAX_FIGURES) {
        skipped.push(format!("{id}: over the {MAX_FIGURES}-figure limit"));
    }

    // Second pass through the shared budget-aware reader rather than keeping
    // the bytes from the probe above: that reader is the one place that decides
    // what a document may inline, and duplicating its rule here is how the two
    // would drift.
    //
    // The reader also reports what it had to drop. A figure that lost the
    // budget race is still a figure the model asked for, so it is named here
    // rather than silently missing from the document.
    let (figures, dropped) = collect_artifacts_with_drops(store, session_key, &records).await;
    for drop in dropped {
        skipped.push(format!("{}: {}", drop.id, drop.reason.as_str()));
    }
    (figures, skipped)
}

/// One line of provenance under the title.
fn provenance_line() -> String {
    format!("Aleph · {}", chrono::Local::now().format("%Y-%m-%d %H:%M"))
}

/// Describe the durable result and how the current surface can deliver it.
fn published_line(title: &str, size: u64, channel_id: &str) -> String {
    let size = human_size(size);
    if channel_id.is_empty() {
        format!(
            "Published \"{title}\" ({size}) and stored it with this session. In Panel, the user \
             can open it from Conversation files. Name the document and briefly summarise it in your reply."
        )
    } else {
        format!(
            "Published \"{title}\" ({size}) and stored it with this session. This turn came from \
             the \"{channel_id}\" channel, which has no artifacts pane and no browser tab, so the \
             user has NOT seen it — do not tell them it opened. Summarise the substance in your \
             reply so the message stands on its own."
        )
    }
}

/// Derive a filename from the title.
///
/// Alphanumerics survive — including CJK, which `is_alphanumeric` covers and an
/// ASCII-only filter would erase entirely, leaving every Chinese-titled report
/// named `deliverable.html`. Everything else collapses to a single `-`.
fn slug_filename(title: &str) -> String {
    let mut slug = String::with_capacity(title.len().min(MAX_SLUG_CHARS));
    let mut pending_sep = false;

    for c in title.chars() {
        if c.is_alphanumeric() {
            if pending_sep && !slug.is_empty() {
                slug.push('-');
            }
            pending_sep = false;
            slug.extend(c.to_lowercase());
            if slug.chars().count() >= MAX_SLUG_CHARS {
                break;
            }
        } else {
            pending_sep = true;
        }
    }

    if slug.is_empty() {
        slug.push_str(FALLBACK_STEM);
    }
    format!("{slug}.html")
}

/// Byte count for the model-facing line. Kept local (rather than reaching into
/// `export`'s private helper) because this one string is all it is for.
fn human_size(bytes: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let n = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", n / 1024.0)
    } else {
        format!("{:.1} MB", n / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn publication_args(diagram: Option<String>) -> ArtifactPublishArgs {
        ArtifactPublishArgs {
            title: "设计交付".to_string(),
            content: "## Findings\n\n- 普通 Markdown\n- **ready**".to_string(),
            figures: Vec::new(),
            diagram,
        }
    }

    #[tokio::test]
    async fn invalid_diagram_is_rejected_before_artifact_commit() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ArtifactStore::new(tmp.path().to_path_buf());
        let session = "agent:main:diagram-rejection";
        let mut cases = vec![
            ("flowchart TD; A --> B --> A".to_string(), "cycle detected"),
            (
                "flowchart TD; A[<script>alert(1)</script>]".to_string(),
                "active markup",
            ),
            (
                "flowchart TD; A[https://example.com]".to_string(),
                "external references",
            ),
            (
                "flowchart TD; A[x]; click A bad".to_string(),
                "active markup",
            ),
            ("sequenceDiagram\nA->>B".to_string(), "unsupported syntax"),
            ("flowchart TD; A --> B[".to_string(), "unsupported syntax"),
            (" ".repeat(8193), "8192 bytes"),
            (
                format!("flowchart TD; A[{}]", "字".repeat(81)),
                "80 characters",
            ),
            (
                format!(
                    "flowchart TD; {}",
                    (0..49)
                        .map(|i| format!("N{i}"))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
                "48 nodes",
            ),
            (
                format!("flowchart TD; {}", "A --> B; ".repeat(97)),
                "96 edges",
            ),
            (
                format!(
                    "flowchart TD; {}",
                    (0..48)
                        .map(|i| format!("N{i}[{}]", "x".repeat(80)))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
                "canvas limits",
            ),
        ];
        cases.push((String::new(), "unsupported syntax"));
        for (source, diagnostic) in cases {
            let err = publish_document(publication_args(Some(source)), &store, session, None, "")
                .await
                .expect_err("invalid diagram must fail");
            assert!(
                err.to_string().contains(diagnostic),
                "expected {diagnostic}: {err}"
            );
            assert!(store.list(session).await.expect("list").is_empty());
            assert_eq!(
                std::fs::read_dir(tmp.path()).expect("root").count(),
                0,
                "rejected input must leave no blob, sidecar or temporary file"
            );
        }
    }

    #[tokio::test]
    async fn validated_unicode_diagram_is_published_offline() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ArtifactStore::new(tmp.path().to_path_buf());
        let session = "agent:main:diagram-publication";
        let output = publish_document(
            publication_args(Some("flowchart LR; A[开始] --> B[复查 😀]".to_string())),
            &store,
            session,
            Some("diagram-run"),
            "",
        )
        .await
        .expect("publish");
        let (record, bytes) = store
            .read(session, &output.artifact_id)
            .await
            .expect("read");
        let html = String::from_utf8(bytes).expect("HTML");
        assert_eq!(record.origin, ArtifactOrigin::Deliverable);
        assert_eq!(record.mime_type, "text/html");
        assert_eq!(record.run_id.as_deref(), Some("diagram-run"));
        assert_eq!(record.filename, "设计交付.html");
        assert_eq!(record.size, html.len() as u64);
        assert_eq!(output.size, record.size);
        assert!(output.skipped_figures.is_empty());
        assert_eq!(store.list(session).await.expect("list").len(), 1);
        assert!(html.contains("<svg"));
        assert!(html.contains("开始</text>"));
        assert!(html.contains("复查 😀</text>"));
        assert!(html.contains("<h2>Findings</h2>"));
        assert!(html.contains(&crate::export::CONTENT_SECURITY_POLICY.replace('\'', "&#39;")));
        assert!(!html.contains("<script"));
        assert!(!html.contains("src=\"http"));
        assert!(!html.contains("href=\"http"));
    }

    #[tokio::test]
    async fn ordinary_markdown_publication_preserves_metadata() {
        let args: ArtifactPublishArgs = serde_json::from_value(serde_json::json!({
            "title": "Q3 Review", "content": "## Findings\n\n**ready**"
        }))
        .expect("legacy arguments");
        assert!(args.diagram.is_none());
        assert!(args.figures.is_empty());
        let tmp = TempDir::new().expect("tempdir");
        let store = ArtifactStore::new(tmp.path().to_path_buf());
        let session = "agent:main:markdown-publication";
        let output = publish_document(args, &store, session, Some("markdown-run"), "telegram")
            .await
            .expect("publish Markdown");
        let (record, bytes) = store
            .read(session, &output.artifact_id)
            .await
            .expect("read");
        let html = String::from_utf8(bytes).expect("HTML");
        assert_eq!(record.session_key, session);
        assert_eq!(record.run_id.as_deref(), Some("markdown-run"));
        assert_eq!(record.origin, ArtifactOrigin::Deliverable);
        assert_eq!(record.mime_type, "text/html");
        assert_eq!(record.filename, "q3-review.html");
        assert_eq!(record.size, output.size);
        assert!(html.contains("<h2>Findings</h2>"));
        assert!(html.contains("<strong>ready</strong>"));
        assert!(!html.contains("<svg"));
        assert!(output.published.contains("has NOT seen it"));
        assert!(output.skipped_figures.is_empty());
    }

    #[test]
    fn a_title_becomes_a_readable_filename() {
        assert_eq!(slug_filename("Q3 Review"), "q3-review.html");
        assert_eq!(
            slug_filename("Cost/benefit: 2026 plan!"),
            "cost-benefit-2026-plan.html"
        );
    }

    #[test]
    fn a_cjk_title_keeps_its_characters() {
        // An ASCII-only filter would leave every Chinese report as
        // `deliverable.html`, which is indistinguishable from every other one.
        assert_eq!(slug_filename("季度复盘 报告"), "季度复盘-报告.html");
    }

    #[test]
    fn a_title_of_pure_punctuation_falls_back() {
        assert_eq!(slug_filename("***"), "deliverable.html");
        assert_eq!(slug_filename("   "), "deliverable.html");
    }

    #[test]
    fn a_long_title_is_truncated_without_splitting_a_char() {
        let slug = slug_filename(&"é".repeat(MAX_SLUG_CHARS * 2));
        let stem = slug.trim_end_matches(".html");
        assert_eq!(stem.chars().count(), MAX_SLUG_CHARS);
    }

    #[test]
    fn the_slug_never_carries_a_path_separator() {
        for title in ["a/b", "a\\b", "../etc/passwd", "C:\\x"] {
            let slug = slug_filename(title);
            assert!(!slug.contains('/'), "{slug}");
            assert!(!slug.contains('\\'), "{slug}");
            assert!(!slug.contains(".."), "{slug}");
        }
    }

    #[tokio::test]
    async fn a_missing_figure_is_reported_not_silently_dropped() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ArtifactStore::new(tmp.path().to_path_buf());
        let session = "agent:main:main";

        let real = store
            .put(
                session,
                None,
                ArtifactOrigin::Outbound,
                "chart.png",
                "image/png",
                b"png",
            )
            .await
            .expect("put");
        let ghost = uuid::Uuid::new_v4().to_string();

        let (figures, skipped) =
            resolve_figures(&store, session, &[real.id.clone(), ghost.clone()]).await;

        assert_eq!(figures.len(), 1, "the good figure still made it in");
        assert_eq!(figures[0].filename, "chart.png");
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].starts_with(&ghost), "{:?}", skipped);
    }

    #[tokio::test]
    async fn figures_past_the_limit_are_reported_rather_than_ignored() {
        let tmp = TempDir::new().expect("tempdir");
        let store = ArtifactStore::new(tmp.path().to_path_buf());
        let session = "agent:main:main";

        let mut ids = Vec::new();
        for i in 0..=MAX_FIGURES {
            let r = store
                .put(
                    session,
                    None,
                    ArtifactOrigin::Outbound,
                    &format!("f{i}.png"),
                    "image/png",
                    b"x",
                )
                .await
                .expect("put");
            ids.push(r.id);
        }

        let (figures, skipped) = resolve_figures(&store, session, &ids).await;
        assert_eq!(figures.len(), MAX_FIGURES);
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].contains("limit"), "{:?}", skipped);
    }

    #[test]
    fn the_published_line_describes_where_the_document_can_be_opened() {
        let panel = published_line("Q3", 2048, "");
        assert!(panel.contains("open it from Conversation files"), "{panel}");

        let channel = published_line("Q3", 2048, "telegram");
        assert!(channel.contains("has NOT seen it"), "{channel}");
        assert!(channel.contains("telegram"), "{channel}");
        assert!(channel.contains("Summarise the substance"), "{channel}");
    }

    #[test]
    fn the_published_line_always_names_the_document_and_its_size() {
        for channel in ["", "slack"] {
            let line = published_line("Q3 review", 2048, channel);
            assert!(line.contains("Q3 review"), "{line}");
            assert!(line.contains("2.0 KB"), "{line}");
        }
    }

    #[tokio::test]
    async fn publishing_without_a_turn_context_fails_loudly() {
        // A deliverable nobody can find is not a deliverable — unlike the media
        // harvest, this refuses rather than degrading.
        let err = ArtifactPublishTool::new()
            .call(ArtifactPublishArgs {
                title: "t".to_string(),
                content: "body".to_string(),
                figures: Vec::new(),
                diagram: None,
            })
            .await
            .expect_err("expected a failure without a turn");
        assert!(err.to_string().contains("session context"), "{err}");
    }

    #[tokio::test]
    async fn an_empty_body_is_refused_before_anything_is_stored() {
        let err = ArtifactPublishTool::new()
            .call(ArtifactPublishArgs {
                title: "t".to_string(),
                content: "   \n".to_string(),
                figures: Vec::new(),
                diagram: None,
            })
            .await
            .expect_err("expected a failure on an empty body");
        assert!(err.to_string().contains("content"), "{err}");
    }
}

#[tokio::test]
async fn office_publication_verifies_existing_bytes_and_version() {
    use aleph_protocol::workbench::*;
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let store = ArtifactStore::new(dir.path().into());
    let mut r = ExportReceipt {
        key: ResourceKey {
            session: "s".into(),
            kind: ResourceKind::Sheet,
            id: "a".into(),
        },
        revision: Revision(3),
        request_id: "retry".into(),
        format: OfficeFormat::Csv,
        artifact_id: uuid::Uuid::new_v4().to_string(),
    };
    let hash = Sha256::digest(b"2");
    publish_office(&store, &r, Some(b"2"), &hash, || Some(()))
        .await
        .unwrap();
    publish_office(&store, &r, Some(b"2"), &hash, || Some(()))
        .await
        .unwrap();
    assert!(
        publish_office(&store, &r, Some(b"3"), &Sha256::digest(b"3"), || Some(()))
            .await
            .is_err()
    );
    r.revision = Revision(4);
    assert!(publish_office(&store, &r, Some(b"2"), &hash, || Some(()))
        .await
        .is_err());
    r.revision = Revision(3);
    publish_office(&store, &r, None, &hash, || Some(()))
        .await
        .unwrap();
    assert_eq!(store.list("s").await.unwrap().len(), 1);
}

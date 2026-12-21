//! The published deliverable — the finished work product, on its own page.
//!
//! # Why this is not the transcript export
//!
//! [`super::session_html`] renders the whole conversation: every turn, in
//! order, with its attachments. That is the right artifact for "show me how we
//! got here" and the wrong one for "here is the thing you asked me to make".
//! Handing someone a chat log when they asked for a report buries the answer
//! in the process that produced it, and the two documents want opposite
//! things — the transcript wants completeness, the deliverable wants exactly
//! the finished text and nothing else.
//!
//! So a deliverable is one title, one body of Markdown the agent wrote on
//! purpose, and the figures it chose to include. No roles, no timestamps, no
//! tool calls.
//!
//! Everything about *how* it is rendered — the shell, the CSP, the typography,
//! the attachment budget — comes from [`super::page`], so the security
//! properties argued for the transcript hold here verbatim: no `<script>`, no
//! remote fetch, readable offline from a `file://` path.

use shared_ui_logic::transcript::mermaid::FlowchartScene;
use std::fmt::Write;

use super::markdown::{escape_text, render_markdown};
use super::page::{render_artifacts, render_page_head, wrap_document};
use super::{ExportArtifact, ExportDocument};

/// Heading over the figures a deliverable carries.
///
/// Not "Attachments": in a report these are the charts and tables the text
/// refers to, not incidental files that rode along with a conversation.
const FIGURES_HEADING: &str = "Figures";

/// Render a published deliverable as a self-contained HTML document.
///
/// `figures` are artifacts the agent named; they are inlined subject to the
/// same byte budget as any export and listed rather than dropped when they do
/// not fit.
#[must_use]
pub fn render_document_html(doc: &ExportDocument, figures: &[ExportArtifact]) -> String {
    render_document_html_with_diagram(doc, figures, None)
}

/// Render an optional scene produced by the shared flowchart validator.
#[must_use]
pub fn render_document_html_with_diagram(
    doc: &ExportDocument,
    figures: &[ExportArtifact],
    diagram: Option<&FlowchartScene>,
) -> String {
    let mut body = String::with_capacity(2048 + doc.markdown.len() * 2);

    body.push_str(&render_page_head(&doc.title, &doc.provenance));
    body.push_str("<main>\n<article class=\"doc prose\">\n");
    body.push_str(&render_markdown(&doc.markdown));
    body.push_str("\n</article>\n");
    if let Some(scene) = diagram {
        render_flowchart(&mut body, scene);
    }
    body.push_str(&render_artifacts(FIGURES_HEADING, figures));
    body.push_str("</main>\n");

    wrap_document(&doc.title, &body)
}

pub(crate) fn render_office_html(title: &str, revision: u64, contents: &str) -> String {
    let head = render_page_head(title, &format!("Aleph · v{revision}"));
    wrap_document(
        title,
        &format!(r#"{head}<main><article class="doc prose">{contents}</article></main>"#),
    )
}

/// Numeric geometry comes from the shared layout; labels always remain text.
fn render_flowchart(body: &mut String, scene: &FlowchartScene) {
    let _ = writeln!(body,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" role=\"img\" aria-label=\"Flowchart\" style=\"max-width:100%;height:auto\">",
        scene.width, scene.height, scene.width
    );
    body.push_str("<title>Flowchart</title>\n<defs><marker id=\"flowchart-arrow\" viewBox=\"0 0 10 10\" refX=\"10\" refY=\"5\" markerWidth=\"6\" markerHeight=\"6\" orient=\"auto\"><path d=\"M 0 0 L 10 5 L 0 10 z\" fill=\"#475569\"/></marker></defs>\n");
    for edge in &scene.edges {
        let from = &scene.nodes[edge.from];
        let to = &scene.nodes[edge.to];
        let (x1, y1, x2, y2) = if scene.left_to_right {
            (
                from.x + from.width,
                from.y + from.height / 2,
                to.x,
                to.y + to.height / 2,
            )
        } else {
            (
                from.x + from.width / 2,
                from.y + from.height,
                to.x + to.width / 2,
                to.y,
            )
        };
        let _ = writeln!(body, "<line x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\" stroke=\"#475569\" stroke-width=\"2\" marker-end=\"url(#flowchart-arrow)\"/>");
    }
    for node in &scene.nodes {
        let _ = writeln!(body,
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"6\" fill=\"#f1f5f9\" stroke=\"#475569\"/>\n<text x=\"{}\" y=\"{}\" text-anchor=\"middle\" dominant-baseline=\"central\" font-family=\"sans-serif\" font-size=\"16\" fill=\"#0f172a\">{}</text>",
            node.x, node.y, node.width, node.height,
            node.x + node.width / 2, node.y + node.height / 2, escape_text(&node.label)
        );
    }
    body.push_str("</svg>\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(title: &str, markdown: &str) -> ExportDocument {
        ExportDocument {
            title: title.to_string(),
            provenance: "Aleph · 2026-07-26 19:35".to_string(),
            markdown: markdown.to_string(),
        }
    }

    #[test]
    fn validated_diagram_is_escaped_and_offline() {
        use shared_ui_logic::transcript::mermaid::{FlowchartEdge, FlowchartNode};

        // The parser rejects markup; a synthetic scene checks the renderer's
        // independent escaping boundary even if another layout supplies text.
        let scene = FlowchartScene {
            width: 400,
            height: 200,
            left_to_right: false,
            nodes: vec![
                FlowchartNode {
                    label: "<script>alert(1)</script> & \"字\"".to_string(),
                    x: 24,
                    y: 24,
                    width: 300,
                    height: 40,
                },
                FlowchartNode {
                    label: "结束 😀".to_string(),
                    x: 24,
                    y: 100,
                    width: 300,
                    height: 40,
                },
            ],
            edges: vec![FlowchartEdge { from: 0, to: 1 }],
        };
        let html = render_document_html_with_diagram(&doc("图表", "**ready**"), &[], Some(&scene));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt; &amp;"));
        assert!(html.contains("结束 😀</text>"));
        assert!(html.contains("<strong>ready</strong>"));
        assert!(html.contains("viewBox=\"0 0 400 200\""));
        assert!(html.contains("x1=\"174\" y1=\"64\" x2=\"174\" y2=\"100\""));
        assert!(html.contains("marker-end=\"url(#flowchart-arrow)\""));
        assert!(html.contains(&super::super::CONTENT_SECURITY_POLICY.replace('\'', "&#39;")));
        for forbidden in [
            "<script",
            "<foreignObject",
            "<image",
            "src=\"http",
            "href=\"http",
        ] {
            assert!(!html.contains(forbidden), "unexpected {forbidden}");
        }
    }

    #[test]
    fn omitted_diagram_preserves_the_ordinary_markdown_document() {
        let d = doc(
            "Report",
            "# Findings\n\n- one\n- **two**\n\n<script>escaped</script>",
        );
        assert_eq!(
            render_document_html(&d, &[]),
            render_document_html_with_diagram(&d, &[], None)
        );
        assert!(!render_document_html(&d, &[]).contains("<svg"));
    }

    #[test]
    fn left_to_right_diagram_uses_shared_layout_geometry() {
        let scene = shared_ui_logic::transcript::mermaid::layout_flowchart(
            "flowchart LR; A[开始] --> B[完成]",
        )
        .expect("valid scene");
        let html = render_document_html_with_diagram(&doc("t", "body"), &[], Some(&scene));
        assert!(html.contains("x1=\"96\" y1=\"44\" x2=\"128\" y2=\"44\""));
    }

    #[test]
    fn the_body_is_the_markdown_and_nothing_else() {
        let html = render_document_html(&doc("Q3 review", "# Findings\n\n- one\n- two"), &[]);
        assert!(html.contains("<h1>Findings</h1>"), "{html}");
        assert!(html.contains("<li>one</li>"), "{html}");
        // None of the transcript's furniture leaks into a deliverable. The
        // assertions name the *markup*, not the string: the shared stylesheet
        // is embedded in every document and legitimately mentions `.msg-body`.
        assert!(
            !html.contains("class=\"msg-body"),
            "transcript chrome leaked: {html}"
        );
        assert!(!html.contains("class=\"role\""), "{html}");
        assert!(!html.contains("No messages."), "{html}");
    }

    #[test]
    fn the_body_carries_the_shared_prose_class() {
        let html = render_document_html(&doc("t", "text"), &[]);
        assert!(html.contains("class=\"doc prose\""), "{html}");
    }

    #[test]
    fn a_deliverable_never_contains_a_script_tag() {
        let html = render_document_html(
            &doc("t", "<script>alert(1)</script>\n\n[x](javascript:alert(1))"),
            &[],
        );
        assert!(!html.contains("<script"), "script tag present: {html}");
        assert!(html.contains("&lt;script&gt;"), "not escaped: {html}");
        assert!(!html.contains("javascript:alert"), "{html}");
    }

    #[test]
    fn the_title_and_provenance_are_escaped() {
        let mut d = doc("<b>t</b>", "body");
        d.provenance = "<i>when</i>".to_string();
        let html = render_document_html(&d, &[]);
        assert!(!html.contains("<b>t</b>"), "{html}");
        assert!(!html.contains("<i>when</i>"), "{html}");
        assert!(html.contains("&lt;i&gt;when&lt;/i&gt;"), "{html}");
    }

    #[test]
    fn figures_are_inlined_under_their_own_heading() {
        let fig = ExportArtifact {
            filename: "chart.png".to_string(),
            mime_type: "image/png".to_string(),
            bytes: Some(vec![0u8; 8]),
            size: 8,
        };
        let html = render_document_html(&doc("t", "See the chart."), &[fig]);
        assert!(
            html.contains(&format!("<h2>{FIGURES_HEADING}</h2>")),
            "{html}"
        );
        assert!(html.contains("<img src=\"data:image/png;base64,"), "{html}");
        // "Attachments" is the transcript's word, not this document's. Again
        // the assertion names the heading markup: the shared stylesheet carries
        // an `── Attachments ──` section comment.
        assert!(!html.contains("<h2>Attachments</h2>"), "{html}");
    }

    #[test]
    fn a_deliverable_with_no_figures_has_no_figure_section() {
        let html = render_document_html(&doc("t", "just text"), &[]);
        assert!(
            !html.contains(&format!("<h2>{FIGURES_HEADING}</h2>")),
            "{html}"
        );
        assert!(!html.contains("class=\"artifacts\""), "{html}");
    }

    #[test]
    fn an_empty_body_still_produces_a_valid_document() {
        let html = render_document_html(&doc("t", ""), &[]);
        assert!(html.starts_with("<!DOCTYPE html>"), "{html}");
        assert!(html.ends_with("</html>\n"), "{html}");
    }
}

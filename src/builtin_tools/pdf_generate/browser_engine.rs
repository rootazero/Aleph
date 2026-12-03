//! Render standalone documents inside the Browser Provider.

use std::path::Path;

use aleph_browser_provider_ipc::{AuthorizedProfile, ProfileScope, Reply, Request};
use aleph_slot_api::browser::BrowserError;
use pulldown_cmark::{html, Options, Parser};

use super::args::{ContentFormat, PdfGenerateArgs, PdfGenerateOutput};
use super::styles;
use crate::browser::provider_call::{receive_to_file, BrowserProviderCall};
use crate::builtin_tools::error::ToolError;
use crate::gateway::browser_provider::BrowserProviderRuntime;

/// Convert Markdown source to HTML fragment using pulldown-cmark.
///
/// Enables all extensions: tables, footnotes, strikethrough, task lists, etc.
pub fn markdown_to_html(markdown: &str) -> String {
    let options = Options::all();
    let parser = Parser::new_ext(markdown, options);
    let mut html_output = String::new();
    html::push_html(&mut html_output, parser);
    html_output
}

/// Build a complete HTML document from Markdown source.
///
/// Converts Markdown to HTML, then wraps with DOCTYPE, head, CSS, and body.
pub fn build_html_document(markdown: &str, title: Option<&str>) -> String {
    let html_body = markdown_to_html(markdown);
    styles::wrap_html_with_styles(&html_body, title)
}

pub fn is_browser_engine_available(provider: &BrowserProviderRuntime) -> bool {
    let desired = provider.desired();
    if !desired.policy.enabled {
        return false;
    }
    if let Some(pinned) = desired.settings.playwright_cli.binary_path {
        return Path::new(&pinned).is_file();
    }
    which::which("playwright-cli").is_ok()
}

pub async fn generate(
    args: &PdfGenerateArgs,
    output_path: &Path,
    provider: &BrowserProviderRuntime,
) -> Result<PdfGenerateOutput, ToolError> {
    let html = match args.format {
        ContentFormat::Markdown => build_html_document(&args.content, args.title.as_deref()),
        ContentFormat::Text => {
            let escaped = styles::html_escape(&args.content);
            styles::wrap_html_with_styles(&format!("<pre>{escaped}</pre>"), args.title.as_deref())
        }
    };
    let call = BrowserProviderCall::new(
        provider.clone(),
        AuthorizedProfile {
            name: "default".into(),
            scope: ProfileScope::MachineOwner,
        },
    );
    let source = call
        .stage_bytes(html.as_bytes())
        .await
        .map_err(tool_error)?;
    let destination = call.reserve_artifact().await.map_err(tool_error)?;
    let reply = call
        .request(Request::RenderPdf {
            source: source.id,
            destination: destination.id(),
            timeout_ms: 90_000,
        })
        .await
        .map_err(tool_error)?;
    let Reply::Artifact { manifest } = reply else {
        return Err(tool_error(call.unexpected_reply()));
    };
    if let Some(parent) = output_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|error| ToolError::Execution(format!("create output dir: {error}")))?;
    }
    receive_to_file(destination, manifest, output_path)
        .await
        .map_err(tool_error)?;
    Ok(PdfGenerateOutput {
        success: true,
        output_path: output_path.to_string_lossy().into_owned(),
        pages: 0,
        message: format!(
            "PDF generated via playwright-cli: {}",
            output_path.display()
        ),
    })
}

fn tool_error(error: BrowserError) -> ToolError {
    match error {
        BrowserError::ProviderOutcomeUnknown => ToolError::OutcomeUnknown {
            name: "pdf_generate".into(),
        },
        error => ToolError::Execution(error.to_string()),
    }
}

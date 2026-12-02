//! Tests for the PDF generation tool

use super::args::*;
use super::*;
use std::fs;

#[test]
fn test_wrap_text() {
    let text = "This is a long line of text that should be wrapped";
    let wrapped = native_engine::wrap_text(text, 50.0, 12.0);
    assert!(!wrapped.is_empty());
}

#[test]
fn test_page_size_dimensions() {
    let a4 = PageSize::A4;
    let (w, h) = a4.dimensions_mm();
    assert_eq!(w, 210.0);
    assert_eq!(h, 297.0);

    let letter = PageSize::Letter;
    let (w, h) = letter.dimensions_mm();
    assert!((w - 215.9).abs() < 0.1);
    assert!((h - 279.4).abs() < 0.1);
}

#[test]
fn test_page_size_dimensions_inches() {
    let a4 = PageSize::A4;
    let (w, h) = a4.dimensions_inches();
    assert!((w - 8.2677).abs() < 0.001);
    assert!((h - 11.6929).abs() < 0.001);

    let letter = PageSize::Letter;
    let (w, h) = letter.dimensions_inches();
    assert!((w - 8.5).abs() < 0.01);
    assert!((h - 11.0).abs() < 0.01);
}

/// Every test in this file that actually renders a PDF holds an
/// [`IsolatedAlephHome`], and that is not tidiness — it is the fix for a flake.
///
/// `resolve_output_path` rewrites the absolute path these tests pass onto the
/// run's workspace directory (the BT-C-R4-01 anchor), so the scratch tempdir
/// below never receives the file: `~/.aleph/workspaces/main/output/documents/`
/// does. Four tests, one fixed directory, run in parallel, ~23 MB apiece.
///
/// The race is the second-order one. `IsolatedAlephHome` sets a *process*-wide
/// `ALEPH_HOME`; libtest runs these concurrently, so one test isolating itself
/// silently relocates every sibling that has not. The sibling then writes into
/// a tempdir owned by a guard it knows nothing about — and when that guard
/// drops, the tree goes with it, mid-write. Single-run green, occasionally red
/// in a full `--lib` pass, and the file timestamps in the real home show it
/// happening: after one run `test_auto_fallback.pdf` was freshly written there
/// while `test_simple.pdf` still carried a date two days old.
///
/// Isolating all of them makes the guard's mutex serialise the group, which is
/// the point: `ALEPH_HOME` is process state, so "some tests isolate" is not a
/// weaker version of "all tests isolate", it is a different and worse thing.
#[tokio::test]
async fn test_simple_pdf_generation() {
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let tool = PdfGenerateTool::new();
    let (_scratch, temp_dir) = crate::utils::scratch::scratch_root();
    std::fs::create_dir_all(&temp_dir).unwrap();
    let output_path = temp_dir.join("test_simple.pdf");

    let args = PdfGenerateArgs {
        content: "Hello, World!\n\nThis is a test PDF.".to_string(),
        output_path: output_path.to_string_lossy().to_string(),
        format: ContentFormat::Text,
        page_size: PageSize::A4,
        title: Some("Test Document".to_string()),
        font_size: 12.0,
        line_spacing: 1.5,
        margin_mm: 20.0,
        render_engine: RenderEngine::Native,
    };

    let result = tool.call(args).await;
    assert!(result.is_ok(), "result: {result:?}");

    let output = result.unwrap();
    assert!(output.success);
    assert_eq!(output.pages, 1);

    // Cleanup
}

#[tokio::test]
async fn test_markdown_pdf_generation() {
    // See `test_simple_pdf_generation` for why every renderer here isolates.
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let tool = PdfGenerateTool::new();
    let (_scratch, temp_dir) = crate::utils::scratch::scratch_root();
    std::fs::create_dir_all(&temp_dir).unwrap();
    let output_path = temp_dir.join("test_markdown.pdf");

    let markdown_content = r#"# Main Title

This is a paragraph with some **bold** and *italic* text.

## Section 1

- Item 1
- Item 2
- Item 3

## Section 2

Some more text here.

```
code block
```
"#;

    let args = PdfGenerateArgs {
        content: markdown_content.to_string(),
        output_path: output_path.to_string_lossy().to_string(),
        format: ContentFormat::Markdown,
        page_size: PageSize::A4,
        title: None,
        font_size: 12.0,
        line_spacing: 1.5,
        margin_mm: 20.0,
        render_engine: RenderEngine::Auto,
    };

    let result = tool.call(args).await;
    assert!(result.is_ok());

    let output = result.unwrap();
    assert!(output.success);

    // Cleanup
}

#[tokio::test]
async fn test_chinese_pdf_generation() {
    // Without an isolated ALEPH_HOME the resolved output dir is the
    // developer's real `~/.aleph/workspaces/...` — the BT-C-R4-01 anchor
    // rewrites the absolute path below onto that dir.
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let tool = PdfGenerateTool::new();
    let (_scratch, temp_dir) = crate::utils::scratch::scratch_root();
    std::fs::create_dir_all(&temp_dir).unwrap();
    let output_path = temp_dir.join("test_chinese.pdf");

    let content = "# 比特币价格报告\n\n\
        ## 市场概览\n\n\
        当前比特币价格约为 67,284 美元，折合人民币约 464,274 元。\n\n\
        ## 趋势分析\n\n\
        - 24小时涨幅：+2.3%\n\
        - 7天涨幅：+5.1%\n\
        - 30天涨幅：+12.8%\n\n\
        市场整体呈现上涨趋势，投资者情绪积极。";

    let args = PdfGenerateArgs {
        content: content.to_string(),
        output_path: output_path.to_string_lossy().to_string(),
        format: ContentFormat::Markdown,
        page_size: PageSize::A4,
        title: Some("比特币交易报告".to_string()),
        font_size: 12.0,
        line_spacing: 1.5,
        margin_mm: 20.0,
        render_engine: RenderEngine::Native,
    };

    let result = tool.call(args).await;
    assert!(result.is_ok());

    let output = result.unwrap();
    assert!(output.success);
    assert!(output.pages >= 1);

    // BT-C-R4-01: the absolute path above is rewritten onto the workspace
    // output dir — assert where the tool says it wrote, not the input path.
    let metadata = fs::metadata(&output.output_path).unwrap();
    assert!(metadata.len() > 1000, "PDF should have substantial content");

    // Cleanup
}

/// The per-run `FsScope` task-local wins over the shared `ToolContextHandle`,
/// so a concurrent run rewriting the shared slot cannot redirect this run's PDF.
#[tokio::test]
async fn resolve_output_path_prefers_fs_scope_over_shared_handle() {
    use crate::tools::fs_scope::{with_fs_scope, FsScope};
    use std::path::PathBuf;

    // Real on-disk dirs (not synthetic "/run-a" / "/run-b") — Windows
    // canonicalize() rewrites a leading slash to `<current-drive>:\` and
    // prefixes `\\?\`, so a synthetic Linux-style path turns into
    // `\\?\D:\run-a\…` and fails an `assert_eq!` against the literal
    // `/run-b/…`. Use a tempdir so the path round-trips cleanly on every
    // platform while still proving that the FsScope beats the shared handle.
    let (_run_a_guard, run_a) = crate::utils::scratch::scratch_root();
    let (_run_b_guard, run_b) = crate::utils::scratch::scratch_root();
    std::fs::create_dir_all(&run_a).unwrap();
    std::fs::create_dir_all(&run_b).unwrap();

    let handle =
        crate::sync_primitives::Arc::new(tokio::sync::RwLock::new(crate::tools::ToolContext {
            output_dir: run_a.join("output"),
        }));
    let tool = PdfGenerateTool::new().with_tool_context(handle);
    let scope = FsScope::workspace(run_b.join("output/documents"));
    let resolved = with_fs_scope(Some(scope), tool.resolve_output_path("report.pdf"))
        .await
        .unwrap();

    // The function runs the result through `safe_normalize`, which adds
    // Windows' \`\\?\` UNC prefix for long-path support (and normalises
    // separators to \`\\\`). Strip the prefix and normalise both sides so
    // the test passes on every platform — the literal `/run-b/...` was only
    // correct on linux.
    let strip_unc = |p: PathBuf| -> PathBuf {
        let s = p.to_string_lossy().to_string();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            PathBuf::from(rest.replace('\\', "/"))
        } else {
            p
        }
    };
    let expected = strip_unc(
        run_b
            .canonicalize()
            .unwrap_or_else(|_| run_b.clone())
            .join("output/documents/report.pdf"),
    );
    let actual = strip_unc(resolved);
    assert_eq!(actual, expected);
}

/// Outside any run scope, resolution falls back to the shared handle — the
/// pre-scope behaviour, preserved for callers with no published `FsScope`.
#[tokio::test]
async fn resolve_output_path_falls_back_to_shared_handle_without_scope() {
    use std::path::PathBuf;

    // Real on-disk dir — see the FsScope test for why synthetic `/ws/…`
    // breaks under Windows canonicalize()'s `\\?\` prefix.
    let (_guard, ws) = crate::utils::scratch::scratch_root();
    std::fs::create_dir_all(&ws).unwrap();

    let handle =
        crate::sync_primitives::Arc::new(tokio::sync::RwLock::new(crate::tools::ToolContext {
            output_dir: ws.join("output"),
        }));
    let tool = PdfGenerateTool::new().with_tool_context(handle);

    let resolved = tool.resolve_output_path("report.pdf").await.unwrap();
    // Same `\\?\` UNC-prefix normalisation as the FsScope test above —
    // see that test for why we cannot use the literal path on Windows.
    let strip_unc = |p: PathBuf| -> PathBuf {
        let s = p.to_string_lossy().to_string();
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            PathBuf::from(rest.replace('\\', "/"))
        } else {
            p
        }
    };
    let expected = strip_unc(
        ws.canonicalize()
            .unwrap_or_else(|_| ws.clone())
            .join("output/documents/report.pdf"),
    );
    let actual = strip_unc(resolved);
    assert_eq!(actual, expected);
}

#[test]
fn test_wrap_text_cjk() {
    // CJK characters should be counted as 2 units wide
    let chinese = "这是一段测试中文文本，用于验证换行功能";
    let wrapped = native_engine::wrap_text(chinese, 30.0, 12.0);
    // With ~30mm at 12pt, about 10 units, CJK chars are 2 units each -> ~5 chars/line
    assert!(
        wrapped.len() > 1,
        "Chinese text should wrap to multiple lines"
    );
}

#[test]
fn test_is_cjk() {
    assert!(native_engine::is_cjk('中'));
    assert!(native_engine::is_cjk('の'));
    assert!(native_engine::is_cjk('한'));
    assert!(!native_engine::is_cjk('A'));
    assert!(!native_engine::is_cjk('1'));
}

// ── Browser engine unit tests ───────────────────────────────────────────

#[test]
fn test_css_contains_essential_rules() {
    let css = super::styles::github_markdown_css();
    assert!(css.contains("font-family"));
    assert!(css.contains("code"));
    assert!(css.contains("table"));
    assert!(css.contains("blockquote"));
}

#[test]
fn test_markdown_to_html_conversion() {
    let md = "# Hello\n\nThis is **bold** and *italic*.\n\n- item 1\n- item 2\n";
    let html = super::browser_engine::markdown_to_html(md);
    assert!(html.contains("<h1>"));
    assert!(html.contains("<strong>"));
    assert!(html.contains("<em>"));
    assert!(html.contains("<li>"));
}

#[test]
fn test_markdown_to_html_with_table() {
    let md = "| A | B |\n|---|---|\n| 1 | 2 |\n";
    let html = super::browser_engine::markdown_to_html(md);
    assert!(html.contains("<table>"));
    assert!(html.contains("<th>"));
}

#[test]
fn test_markdown_to_html_with_code_block() {
    let md = "```rust\nfn main() {}\n```\n";
    let html = super::browser_engine::markdown_to_html(md);
    assert!(html.contains("<pre>"));
    // pulldown-cmark adds class="language-rust" so we match the tag prefix
    assert!(html.contains("<code"));
}

#[test]
fn test_build_full_html_document() {
    let md = "# Test\n\nContent here.\n";
    let doc = super::browser_engine::build_html_document(md, Some("My Title"));
    assert!(doc.contains("<!DOCTYPE html>"));
    assert!(doc.contains("My Title"));
    assert!(doc.contains("<h1>"));
    assert!(doc.contains("font-family"));
}

// ── Browser engine integration tests ────────────────────────────────────

/// Integration test: browser engine generates valid PDF from Markdown.
/// Skipped if Chrome is not available.
/// Run against a locally staged provider beside the built Gateway executable.
#[tokio::test]
#[ignore = "requires a staged Browser Provider beside ALEPH_TEST_SERVER"]
async fn test_browser_engine_markdown_pdf() {
    let server = std::env::var_os("ALEPH_TEST_SERVER").expect("ALEPH_TEST_SERVER is required");
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let runtime = crate::gateway::browser_provider::BrowserProviderRuntime::new(
        server.into(),
        crate::utils::paths::get_data_dir()
            .unwrap()
            .join("browser-provider"),
        crate::gateway::browser_provider::BrowserProviderDesired::from_config(
            &crate::config::Config::default(),
        ),
    );
    let tool = PdfGenerateTool::new().with_browser_provider(Some(runtime.clone()));
    let (_scratch, temp_dir) = crate::utils::scratch::scratch_root();
    std::fs::create_dir_all(&temp_dir).unwrap();
    let output_path = temp_dir.join("test_browser_engine.pdf");

    let markdown_content = r#"# Browser Engine Test

This PDF was rendered by the **browser engine**.

## Features

- Proper heading sizes
- **Bold** and *italic* text
- Lists with correct indentation

## Table

| Feature | Status |
|---------|--------|
| Headings | Done |
| Lists | Done |
| Tables | Done |
| Code blocks | Done |

## Code

```rust
fn main() {
    println!("Hello from browser engine!");
}
```

> This is a blockquote. It should have a left border and muted color.

中文内容测试：这是一段中文文本，用于验证 CJK 字体渲染。
"#;

    let args = PdfGenerateArgs {
        content: markdown_content.to_string(),
        output_path: output_path.to_string_lossy().to_string(),
        format: ContentFormat::Markdown,
        page_size: PageSize::A4,
        title: Some("Browser Engine Test".to_string()),
        font_size: 12.0,
        line_spacing: 1.5,
        margin_mm: 20.0,
        render_engine: RenderEngine::Browser,
    };

    let result = tool.call(args).await;
    assert!(
        result.is_ok(),
        "Browser engine should produce PDF: {:?}",
        result.err()
    );

    let output = result.unwrap();
    assert!(output.success);
    assert!(output.pages >= 1);

    // BT-C-R4-01: the absolute input path is rewritten onto the workspace
    // output dir — assert where the tool says it wrote.
    let metadata = tokio::fs::metadata(&output.output_path).await.unwrap();
    assert!(
        metadata.len() > 5000,
        "Browser-rendered PDF should be substantial"
    );

    let receipt = runtime.shutdown(std::time::Duration::from_secs(8)).await;
    assert!(receipt.error.is_none(), "{:?}", receipt.error);
}

/// Test: Auto engine falls back to native when Chrome is unavailable.
#[tokio::test]
async fn test_auto_engine_fallback() {
    // See `test_simple_pdf_generation` for why every renderer here isolates.
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let tool = PdfGenerateTool::new();
    let (_scratch, temp_dir) = crate::utils::scratch::scratch_root();
    std::fs::create_dir_all(&temp_dir).unwrap();
    let output_path = temp_dir.join("test_auto_fallback.pdf");

    let args = PdfGenerateArgs {
        content: "# Fallback Test\n\nThis should work regardless of Chrome.\n".to_string(),
        output_path: output_path.to_string_lossy().to_string(),
        format: ContentFormat::Markdown,
        page_size: PageSize::A4,
        title: None,
        font_size: 12.0,
        line_spacing: 1.5,
        margin_mm: 20.0,
        render_engine: RenderEngine::Auto,
    };

    let result = tool.call(args).await;
    assert!(
        result.is_ok(),
        "Auto engine should always succeed: {:?}",
        result.err()
    );

    let output = result.unwrap();
    assert!(output.success);
}

// ── Content format auto-detection ────────────────────────────────────────

#[test]
fn test_detect_markdown_headings() {
    let content = "# Title\n\nSome text\n\n## Section\n\nMore text";
    assert!(matches!(
        ContentFormat::detect(content),
        ContentFormat::Markdown
    ));
}

#[test]
fn test_detect_markdown_mixed() {
    let content = "# Report\n\n**Bold text** and *italic*.\n\n- item 1\n- item 2\n";
    assert!(matches!(
        ContentFormat::detect(content),
        ContentFormat::Markdown
    ));
}

#[test]
fn test_detect_plain_text() {
    let content = "Hello, this is just plain text.\nNothing special here.";
    assert!(matches!(
        ContentFormat::detect(content),
        ContentFormat::Text
    ));
}

#[test]
fn test_detect_markdown_code_blocks() {
    let content = "Here is some code:\n\n```rust\nfn main() {}\n```\n\nEnd.";
    assert!(matches!(
        ContentFormat::detect(content),
        ContentFormat::Markdown
    ));
}

#[test]
fn test_detect_markdown_links() {
    let content = "Check out [this link](https://example.com) for details.\n\nAlso **bold**.";
    assert!(matches!(
        ContentFormat::detect(content),
        ContentFormat::Markdown
    ));
}

// ── Schema verification ─────────────────────────────────────────────────

#[test]
fn test_args_schema_includes_render_engine() {
    let schema = schemars::schema_for!(PdfGenerateArgs);
    let json = serde_json::to_string_pretty(&schema).unwrap();
    assert!(
        json.contains("render_engine"),
        "Schema should include render_engine field"
    );
    assert!(json.contains("auto"), "Schema should include auto option");
    assert!(
        json.contains("browser"),
        "Schema should include browser option"
    );
    assert!(
        json.contains("native"),
        "Schema should include native option"
    );
}

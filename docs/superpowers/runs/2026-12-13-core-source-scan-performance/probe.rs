use source_scan::*;
use std::io::{self, Write};
use std::path::Path;

fn emit(value: &str) {
    let mut out = io::stdout().lock();
    out.write_all(&value.len().to_le_bytes()).unwrap();
    out.write_all(value.as_bytes()).unwrap();
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = std::env::args().nth(1).unwrap();
    let fixture = Path::new(&fixture);
    let mut batch = Batch::default();
    for (base, subtree) in [
        (root, "src"),
        (root, "shared/protocol/src"),
        (root, "crates/aleph-browser-provider/src"),
        (fixture, "good"),
    ] {
        let files = rust_sources_under_root(base, Path::new(subtree)).unwrap();
        let bytes: usize = files.iter().map(|(_, text)| text.len()).sum();
        eprintln!("{subtree} files={} bytes={bytes}", files.len());
        for (rel, raw) in files {
            let path = base.join(&rel);
            let prod = batch.production_text(&path, &raw);
            let code = batch.production_code_text(&path, &raw);
            emit(&rel);
            emit(&raw);
            emit(&prod);
            emit(&code);
            emit(&code_text(&prod));
            emit(&code_keeping_literals(&prod));
            emit(&strip_comment_lines(&prod));
            emit(&test_text(&path, &raw));
        }
    }
    for subtree in ["bad", "missing", "empty", "../good", "link"] {
        let err = rust_sources_under_root(fixture, Path::new(subtree)).unwrap_err();
        assert!(err.contains(subtree), "{err}");
        emit(&err);
    }
    let partial = rust_sources_under(&fixture.join("bad"));
    assert_eq!(partial.len(), 1);
    emit(&format!("{partial:?}"));
    let (methods, unknown) = method_census::tests::sweep_rpc_methods();
    let topics = source_census::all_topic_producers();
    assert!(!methods.is_empty() && unknown.is_empty() && !topics.is_empty());
    eprintln!(
        "methods={} events={} unknown={}",
        methods.len(),
        topics.len(),
        unknown.len()
    );
    emit(&format!("{methods:?} {unknown:?} {topics:?}"));
    let file = "\u{feff}#[cfg(test)]\r\nfn skip(registry: &mut HandlerRegistry) { registry.register(\"skip\", h); }\r\nfn go(registry: &mut HandlerRegistry) { registry.register(\"ok\", h); registry.register(bad, h); }";
    let (hits, errors) = method_census::tests::scan_rpc_methods(&[
        ("src/z.rs".into(), file.into()),
        ("src/a.rs".into(), file.into()),
    ]);
    let mut hits = hits;
    let extra = hits.remove("skip");
    eprintln!("BOM test-only origin: {extra:?}");
    assert_eq!(
        extra.as_deref(),
        if cfg!(original) {
            Some("src/z.rs")
        } else {
            None
        }
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits["ok"], "src/z.rs");
    assert_eq!(errors.len(), 2);
    for (error, path) in errors.iter().zip(["src/z.rs", "src/a.rs"]) {
        assert!(
            error.starts_with(path) && error.contains(".register(bad,"),
            "{error}"
        );
    }
    emit(&format!("{hits:?} {errors:?}"));
}

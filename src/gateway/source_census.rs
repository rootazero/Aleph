//! Shared scanners for the gateway's source-level census tests.
//!
//! Several pins in this directory answer a question no compile-anchored test
//! can: what does a producer's *source text* actually publish? They used to
//! each name the file they read, and a file split is enough to blind that:
//! `event_scope`'s `node.*` pin read `server/handler.rs` alone, `4d1061370`
//! moved both producers into `server/connection/`, and the pin kept compiling
//! against a file that now only re-exports — it scraped nothing and said so
//! only because its non-vacuity assert happened to be first (N7, r11). A third
//! producer (`cluster/enrollment.rs`) was never in its corpus at all.
//! [`all_topic_producers`] walks the whole `src/` tree instead, so a moved
//! producer is still found and a new one is found on the day it lands.
//!
//! The scan follows the repo rules for source scanning: `\r` is stripped,
//! `#[cfg(test)]` items AND whole-file test modules are removed by
//! [`crate::utils::source_scan::production_text`] (path-aware — a `tests.rs`
//! its parent declares under `#[cfg(test)]` contributes nothing), and comments
//! are removed by the lexer, so a doc comment naming a topic can neither
//! satisfy nor break a census. The first argument is read up to its first
//! top-level comma: an earlier scraper required the quote to sit right after
//! the paren and saw 2 of the 4 topics once rustfmt wrapped the call.
//!
//! The PTY manager forwards the first argument of `self.publish_frame` to
//! `TopicEvent::new`. For that producer the census checks each caller, so a
//! new topic still needs a visibility classification.
//!
//! A first argument that is neither a literal nor a resolvable `&str`
//! constant comes back as `topic: None` — "this scan cannot say", never "no
//! topic". Each such producer is registered in [`COMPOSED_TOPICS`] with the
//! reason and a function that derives its topics from the code that owns
//! them, so `event_visibility`'s classification census still checks them; an
//! unregistered one is reported there as unresolved (red), and a row that no
//! longer matches a producer is red in this module's own self-check.
//!
//! It sees `TopicEvent::new` producers only: an envelope built by hand as
//! `json!({"topic": …})` is out of its view, stated so no one reads this
//! census as exhaustive.

/// The half of a Rust source file that ships: CRLF-normalized, everything from
/// the first `#[cfg(test)]` onward removed, comment lines dropped.
pub(crate) fn production_prefix(src: &str) -> String {
    crate::utils::source_scan::strip_comment_lines(&crate::utils::source_scan::production_prefix(
        src,
    ))
}

use once_cell::sync::OnceCell;
use std::collections::BTreeMap;
use std::path::Path;

use crate::utils::source_scan::{
    code_keeping_literals, production_text, strip_visibility, ModuleDeclarations,
};

/// One topic supplied to `TopicEvent::new` in production code under `src/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TopicProducer {
    /// Path relative to the crate root, `/`-separated (`src/gateway/…`).
    pub(crate) file: String,
    /// The first argument's source text, whitespace runs collapsed.
    pub(crate) expr: String,
    /// The topic, when `expr` is a string literal or a `&str` constant this
    /// census can resolve. `None` means "composed — this scan cannot say",
    /// never "no topic".
    pub(crate) topic: Option<String>,
}

/// How many `const A: &str = B;` hops a resolution may follow. Deep enough
/// for every alias chain at HEAD (the longest is two: `TREE_TOPIC` →
/// `aleph_protocol::subagent_tree::TOPIC` → literal), shallow enough that a
/// cycle ends as `None` rather than a hang.
const RESOLVE_HOPS: usize = 4;

/// Every raw `TopicEvent::new` producer in production code under `src/`.
///
/// Constants and their imports are resolved against the production halves
/// of `src/` and `shared/protocol/src/`.
pub(crate) fn all_topic_producers() -> Vec<TopicProducer> {
    static TOPICS: OnceCell<Vec<TopicProducer>> = OnceCell::new();
    inventory(&TOPICS, ROOT, collect_topics, Vec::is_empty)
}

fn collect_topics(census: &mut Census<'_>, sources: &[(String, String)]) -> Vec<TopicProducer> {
    let src = census.production(sources);
    let consts = census.with_protocol(&src);
    let mut out = Vec::new();
    for (rel, code) in &src {
        for expr in topic_event_first_args(code) {
            let topic = consts.resolve(&expr, rel, RESOLVE_HOPS);
            out.push(TopicProducer {
                file: rel.clone(),
                expr,
                topic,
            });
        }
    }
    out
}

/// A `TopicEvent::new` whose first argument no scan can turn into a string,
/// registered with WHY and with where its topics come from instead — so the
/// classification census still checks them. Keyed by `(file, expr)`;
/// `every_composed_topic_row_still_describes_a_producer` keeps every row
/// matching a live producer.
pub(crate) struct ComposedTopic {
    pub(crate) file: &'static str,
    pub(crate) expr: &'static str,
    pub(crate) reason: &'static str,
    /// The topics this producer can publish, derived from the code that owns
    /// them — not listed here.
    pub(crate) topics: fn() -> Vec<String>,
}

pub(crate) const COMPOSED_TOPICS: &[ComposedTopic] = &[
    ComposedTopic {
        file: "src/gateway/agent_lifecycle.rs",
        expr: "self.topic()",
        reason: "AgentLifecycleEvent::publish — the topic is the variant's own topic()",
        topics: agent_lifecycle_topics,
    },
    ComposedTopic {
        file: "src/bin/aleph-server/commands/start/builder/agent_init/mod.rs",
        expr: "lifecycle_event.topic()",
        reason: "boot-time `Registered` publish; hand-rolls the TopicEvent wrap \
                 AgentLifecycleEvent::publish already owns",
        topics: agent_lifecycle_topics,
    },
];

/// The row for `producer`, if it is a registered composed producer.
pub(crate) fn composed_topic_for(producer: &TopicProducer) -> Option<&'static ComposedTopic> {
    COMPOSED_TOPICS
        .iter()
        .find(|row| row.file == producer.file && row.expr == producer.expr)
}

/// Every string literal in `AgentLifecycleEvent::topic`'s body — the match
/// that decides each variant's topic, read rather than restated.
fn agent_lifecycle_topics() -> Vec<String> {
    const FILE: &str = "src/gateway/agent_lifecycle.rs";
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(FILE))
        .unwrap_or_else(|e| panic!("{FILE}: {e}"));
    let code = code_keeping_literals(&production_text(Path::new(FILE), &text));
    crate::utils::source_scan::string_literals_in_fn(&code, "pub const fn topic(&self)").1
}

pub(crate) const ROOT: &str = env!("CARGO_MANIFEST_DIR");

pub(crate) struct Census<'a> {
    root: &'a Path,
    pub(crate) batch: ModuleDeclarations,
}

// Only the fixed checkout stays immutable for the lifetime of a test process.
// Return partial findings to this caller without publishing them to later ones.
pub(crate) fn inventory<T: Clone>(
    cell: &OnceCell<T>,
    root: impl AsRef<Path>,
    scan: impl FnOnce(&mut Census<'_>, &[(String, String)]) -> T,
    empty: impl FnOnce(&T) -> bool,
) -> T {
    cell.get_or_try_init(|| {
        let mut census = Census::new(root.as_ref());
        let sources = census.batch.sources(&census.root.join("src"));
        let result = scan(&mut census, &sources);
        if census.batch.complete() && !empty(&result) {
            Ok(result)
        } else {
            Err(result)
        }
    })
    .cloned()
    .unwrap_or_else(|partial| partial)
}

impl<'a> Census<'a> {
    pub(crate) fn new(root: &'a Path) -> Self {
        Self {
            root,
            batch: ModuleDeclarations::default(),
        }
    }

    pub(crate) fn production(&mut self, sources: &[(String, String)]) -> Vec<(String, String)> {
        sources
            .iter()
            .map(|(rel, text)| {
                let code = code_keeping_literals(&self.batch.production_text(Path::new(rel), text));
                (rel.clone(), code)
            })
            .collect()
    }

    pub(crate) fn with_protocol(&mut self, src: &[(String, String)]) -> StrConsts {
        let raw = self.batch.sources(&self.root.join("shared/protocol/src"));
        let mut consts = StrConsts::default();
        for (rel, code) in src.iter().chain(&self.production(&raw)) {
            consts.absorb(rel, code);
        }
        consts
    }
}

/// The topic arguments reaching `TopicEvent::new(`, with `publish_frame`'s
/// forwarded parameter expanded to its callers' arguments. Whitespace runs
/// collapse to one space.
///
/// Ends at the first top-level `,` (or the call's closing paren), tracking
/// `()[]{}` depth and string literals, so a composed argument such as
/// `format!("a.{}", b)` comes back whole rather than cut at its inner comma.
pub(crate) fn topic_event_first_args(code: &str) -> Vec<String> {
    const CALL: &str = "TopicEvent::new(";
    let mut out = Vec::new();
    for (start, _) in code.match_indices(CALL) {
        let seg = &code[start + CALL.len()..];
        let mut depth = 0usize;
        let mut in_str = false;
        let mut escaped = false;
        let mut end = None;
        for (i, c) in seg.char_indices() {
            if in_str {
                match (escaped, c) {
                    (true, _) => escaped = false,
                    (false, '\\') => escaped = true,
                    (false, '"') => in_str = false,
                    _ => {}
                }
                continue;
            }
            match c {
                '"' => in_str = true,
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' if depth == 0 => {
                    end = Some(i);
                    break;
                }
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    end = Some(i);
                    break;
                }
                _ => {}
            }
        }
        let Some(end) = end else { continue };
        let arg = seg[..end].split_whitespace().collect::<Vec<_>>().join(" ");
        if arg == "topic" {
            if let Some(args) = publish_frame_topics(code, start) {
                out.extend(args);
                continue;
            }
        }
        if !arg.is_empty() {
            out.push(arg);
        }
    }
    out
}

/// Expand only the direct `publish_frame(&self, topic, …)` forwarder in the
/// enclosing impl. If the link cannot be established, keep the unresolved
/// `topic` in the census so the visibility check fails closed.
fn publish_frame_topics(code: &str, start: usize) -> Option<Vec<String>> {
    use syn::spanned::Spanned;
    use syn::visit::{self, Visit};

    // Do not infer caller topics when a local pattern can shadow the parameter.
    struct Shadow(bool);
    impl<'ast> Visit<'ast> for Shadow {
        fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
            self.0 |= pat.ident == "topic";
            visit::visit_pat_ident(self, pat);
        }
    }

    struct Callers<'a> {
        code: &'a str,
        args: Vec<String>,
    }
    impl<'ast> Visit<'ast> for Callers<'_> {
        fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
            if call.method == "publish_frame"
                && matches!(&*call.receiver, syn::Expr::Path(p) if p.path.is_ident("self"))
            {
                if let Some(arg) = call.args.first() {
                    let text = &self.code[arg.span().byte_range()];
                    self.args
                        .push(text.split_whitespace().collect::<Vec<_>>().join(" "));
                }
            }
            visit::visit_expr_method_call(self, call);
        }
    }

    let file = syn::parse_file(code).ok()?;
    for item in file.items {
        let syn::Item::Impl(block) = item else {
            continue;
        };
        let forwards = block.items.iter().any(|item| {
            let syn::ImplItem::Fn(method) = item else {
                return false;
            };
            let mut shadow = Shadow(false);
            shadow.visit_block(&method.block);
            !shadow.0 && method.sig.ident == "publish_frame"
                && method.block.span().byte_range().contains(&start)
                && method.sig.receiver().is_some()
                && matches!(method.sig.inputs.iter().nth(1), Some(syn::FnArg::Typed(arg))
                    if matches!(&*arg.pat, syn::Pat::Ident(p) if p.ident == "topic" && p.mutability.is_none()))
        });
        if forwards {
            let mut callers = Callers {
                code,
                args: Vec::new(),
            };
            callers.visit_item_impl(&block);
            return (!callers.args.is_empty()).then_some(callers.args);
        }
    }
    None
}

/// The payload of a plain `"…"` literal, or `None` for anything else.
fn literal_payload(expr: &str) -> Option<&str> {
    expr.strip_prefix('"')?
        .strip_suffix('"')
        .filter(|inner| !inner.contains('"'))
}

/// The module name a file defines: its stem, or its directory for `mod.rs`.
fn module_stem(file: &str) -> Option<&str> {
    let path = Path::new(file);
    let stem = path.file_stem()?.to_str()?;
    if stem == "mod" {
        path.parent()?.file_name()?.to_str()
    } else {
        Some(stem)
    }
}

/// String constants by name and explicit imports by source file.
#[derive(Default)]
pub(crate) struct StrConsts {
    definitions: BTreeMap<String, Vec<(String, String)>>,
    imports: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

impl StrConsts {
    pub(crate) fn resolve_in(&self, expr: &str, file: &str) -> Option<String> {
        self.resolve(expr, file, RESOLVE_HOPS)
    }

    // Scan explicit imports, including rustfmt-wrapped groups. A glob does not
    // tell the census which definition the caller intended to use.
    fn absorb(&mut self, file: &str, code: &str) {
        let mut lines = code.lines();
        while let Some(line) = lines.next() {
            let line = strip_visibility(line.trim());
            if line.starts_with("use ") {
                let mut declaration = line.to_owned();
                while !declaration.contains(';') {
                    let Some(line) = lines.next() else { break };
                    declaration.push(' ');
                    declaration.push_str(line.trim());
                }
                if let Ok(import) = syn::parse_str::<syn::ItemUse>(&declaration) {
                    Self::absorb_import(
                        self.imports.entry(file.into()).or_default(),
                        "",
                        &import.tree,
                    );
                }
            } else if let Some((name, rhs)) = line.strip_prefix("const ").and_then(|rest| {
                let (name, rest) = rest.split_once(':')?;
                let (ty, rhs) = rest.split_once('=')?;
                if !matches!(ty.trim(), "&str" | "&'static str") {
                    return None;
                }
                Some((name.trim(), rhs.trim().strip_suffix(';')?.trim()))
            }) {
                self.definitions
                    .entry(name.into())
                    .or_default()
                    .push((file.into(), rhs.into()));
            }
        }
    }

    fn absorb_import(
        imports: &mut BTreeMap<String, Vec<String>>,
        prefix: &str,
        tree: &syn::UseTree,
    ) {
        let (name, path) = match tree {
            syn::UseTree::Path(path) => {
                Self::absorb_import(imports, &format!("{prefix}{}::", path.ident), &path.tree);
                return;
            }
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    Self::absorb_import(imports, prefix, tree);
                }
                return;
            }
            syn::UseTree::Name(name) => (name.ident.to_string(), format!("{prefix}{}", name.ident)),
            syn::UseTree::Rename(rename) => {
                let path = if rename.ident == "self" {
                    prefix.trim_end_matches("::").to_owned()
                } else {
                    format!("{prefix}{}", rename.ident)
                };
                (rename.rename.to_string(), path)
            }
            syn::UseTree::Glob(_) => return,
        };
        imports.entry(name).or_default().push(path);
    }

    /// Resolve `expr` (as written in `file`) to a string, or `None`.
    ///
    /// A qualified path (`aleph_protocol::pty::X`, `crate::gateway::event_bus::X`)
    /// picks the definition whose module stem equals the qualifier; a bare
    /// name prefers a definition in the same file, else the unique one
    /// anywhere. Ambiguity is `None` — never a guess.
    fn resolve(&self, expr: &str, file: &str, hops: usize) -> Option<String> {
        if let Some(lit) = literal_payload(expr) {
            return Some(lit.to_string());
        }
        if hops == 0 {
            return None;
        }
        let segments: Vec<&str> = expr.split("::").map(str::trim).collect();
        let name = *segments.last()?;
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            return None;
        }
        if let Some(paths) = self
            .imports
            .get(file)
            .and_then(|imports| imports.get(segments[0]))
        {
            let [path] = paths.as_slice() else {
                return None;
            };
            let suffix = segments[1..].join("::");
            let qualified = if suffix.is_empty() {
                path.clone()
            } else {
                format!("{path}::{suffix}")
            };
            return self.resolve(&qualified, file, hops - 1);
        }
        let candidates = self.definitions.get(name)?;
        let qualifier = segments
            .len()
            .checked_sub(2)
            .map(|i| segments[i])
            .filter(|q| !matches!(*q, "self" | "super" | "crate"));
        let picked: Vec<&(String, String)> = match qualifier {
            Some(q) => candidates
                .iter()
                .filter(|(def, _)| module_stem(def) == Some(q))
                .collect(),
            None => {
                let local: Vec<_> = candidates.iter().filter(|(def, _)| def == file).collect();
                if local.is_empty() {
                    candidates.iter().collect()
                } else {
                    local
                }
            }
        };
        let [only] = picked.as_slice() else {
            return None;
        };
        let (def_file, rhs) = &**only;
        self.resolve(rhs, def_file, hops - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_sources_are_not_published() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let core = root.join("src");
        let protocol = root.join("shared/protocol/src");
        for dir in [&core, &protocol] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let calls = AtomicUsize::new(0);
        let check = |cell: &OnceCell<Vec<TopicProducer>>| {
            inventory(
                cell,
                root,
                |census, sources| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    collect_topics(census, sources)
                },
                Vec::is_empty,
            )
        };
        let cell = OnceCell::new();
        assert!(check(&cell).is_empty());
        assert!(cell.get().is_none());
        std::fs::write(
            core.join("one.rs"),
            r#"fn f() { TopicEvent::new("first", ()); }"#,
        )
        .unwrap();
        assert_eq!(check(&cell).len(), 1);
        assert!(cell.get().is_none());
        std::fs::write(protocol.join("topic.rs"), "pub const EVENT: &str = \"ok\";").unwrap();
        for dir in [&core, &protocol] {
            let cell = OnceCell::new();
            let bad = dir.join("bad.rs");
            std::fs::write(&bad, [0xff]).unwrap();
            assert_eq!(check(&cell).len(), 1);
            assert!(cell.get().is_none());
            std::fs::write(&bad, "").unwrap();
            let before = calls.load(Ordering::SeqCst);
            std::thread::scope(|scope| {
                let other = scope.spawn(|| check(&cell));
                let recovered = check(&cell);
                assert_eq!(recovered.len(), 1);
                assert_eq!(recovered[0].topic.as_deref(), Some("first"));
                assert_eq!(other.join().unwrap(), recovered);
                assert_eq!(cell.get(), Some(&recovered));
            });
            assert_eq!(calls.load(Ordering::SeqCst), before + 1);
        }
    }

    #[test]
    fn the_production_prefix_drops_test_code_and_comments() {
        let src =
            "let a = 1;\r\n// TopicEvent::new(\"commented.out\", x)\r\n#[cfg(test)]\nlet b = 2;";
        let prod = production_prefix(src);
        assert!(prod.contains("let a = 1;"));
        assert!(
            !prod.contains("commented.out"),
            "a commented-out producer must not satisfy a census"
        );
        assert!(
            !prod.contains("let b = 2;"),
            "the CRLF checkout must split on `#[cfg(test)]` like the LF one"
        );
    }

    /// The exemption table describes the tree, both ways: every row still
    /// matches a composed producer, every row's topic derivation finds
    /// something, and no `(file, expr)` is registered twice. A stale row is
    /// the thing that later hides a real composed producer.
    #[test]
    fn every_composed_topic_row_still_describes_a_producer() {
        let producers = all_topic_producers();
        for row in COMPOSED_TOPICS {
            assert!(
                producers
                    .iter()
                    .any(|p| p.topic.is_none() && p.file == row.file && p.expr == row.expr),
                "stale exemption: no composed `TopicEvent::new({}, …)` in {} any more — \
                 delete the row ({})",
                row.expr,
                row.file,
                row.reason
            );
            assert!(
                !(row.topics)().is_empty(),
                "{}: the topic derivation for `{}` found nothing — it is pointed at the \
                 wrong code and every classification check through it passes vacuously",
                row.file,
                row.expr
            );
        }
        let mut keys: Vec<(&str, &str)> =
            COMPOSED_TOPICS.iter().map(|r| (r.file, r.expr)).collect();
        let rows = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), rows, "a (file, expr) pair is registered twice");
    }

    #[test]
    fn the_first_argument_scanner_keeps_composed_arguments_whole() {
        let src = "publish(&TopicEvent::new(\n    \"node.connected\",\n    data,\n));\n\
                   publish(&TopicEvent::new(\"presence.joined\", data));\n\
                   publish(&TopicEvent::new(format!(\"a.{}\", b), data));\n\
                   publish(&crate::gateway::event_bus::TopicEvent::new(\n    \
                   aleph_protocol::pty::PTY_EXIT_TOPIC,\n    d,\n));";
        assert_eq!(
            topic_event_first_args(src),
            vec![
                "\"node.connected\"".to_string(),
                "\"presence.joined\"".to_string(),
                "format!(\"a.{}\", b)".to_string(),
                "aleph_protocol::pty::PTY_EXIT_TOPIC".to_string(),
            ],
            "a wrapped literal, an inline literal, a composed argument with an inner \
             comma, and a path-qualified constant — each read up to its top-level comma"
        );
    }

    #[test]
    fn publish_frame_follows_only_calls_that_feed_the_topic_event() {
        let code = r#"
            impl Manager {
                fn send(&self, other: &Bus) {
                    self.publish_frame(
                        PTY_SCREEN_TOPIC, id, data,
                    );
                    self.publish_frame(aleph_protocol::pty::PTY_EXIT_TOPIC, id, data);
                    self.publish_frame(format!("new.{}", id), id, data);
                    other.publish_frame(UNRELATED, data);
                }
                fn publish_frame(&self, topic: &'static str, id: &str, data: Value) {
                    send(TopicEvent::new(topic, data));
                }
                fn unrelated(&self, topic: &str) {
                    send(TopicEvent::new(topic, data));
                }
            }
            impl Other {
                fn send(&self) { self.publish_frame(UNRELATED, data); }
            }
        "#;
        assert_eq!(
            topic_event_first_args(code),
            [
                "PTY_SCREEN_TOPIC",
                "aleph_protocol::pty::PTY_EXIT_TOPIC",
                r#"format!("new.{}", id)"#,
                "topic",
            ]
        );
        let changed = code.replace("TopicEvent::new(topic,", "TopicEvent::new(OTHER,");
        assert_eq!(topic_event_first_args(&changed), ["OTHER", "OTHER"]);
    }

    #[test]
    fn worktree_publish_frame_shadowed_parameter_stays_unresolved() {
        let code = r#"
            impl Manager {
                fn send(&self) { self.publish_frame(ALLOWED, data); }
                fn publish_frame(&self, topic: &'static str, data: Value) {
                    let topic = LOCAL;
                    send(TopicEvent::new(topic, data));
                }
            }
        "#;
        assert_eq!(topic_event_first_args(code), ["topic"]);
    }

    #[test]
    fn publish_frame_without_visible_callers_stays_unresolved() {
        let code = r#"
            impl Manager {
                fn publish_frame(&self, topic: &'static str, data: Value) {
                    send(TopicEvent::new(topic, data));
                }
            }
        "#;
        assert_eq!(topic_event_first_args(code), ["topic"]);
    }

    #[test]
    fn a_constant_resolves_through_its_qualifier_and_through_an_alias() {
        let mut consts = StrConsts::default();
        consts.absorb(
            "shared/protocol/src/pty.rs",
            "pub const PTY_EXIT_TOPIC: &str = \"pty.exit\";",
        );
        consts.absorb(
            "shared/protocol/src/artifact.rs",
            "pub const TOPIC: &str = \"session.artifact\";",
        );
        consts.absorb(
            "shared/protocol/src/canvas.rs",
            "pub const TOPIC: &str = \"canvas.updated\";",
        );
        consts.absorb(
            "src/gateway/x.rs",
            "pub use aleph_protocol::artifact::TOPIC as ARTIFACT_TOPIC;\n\
             const LOCAL: &'static str = aleph_protocol::canvas::TOPIC;",
        );
        let resolve = |expr: &str, file: &str| consts.resolve(expr, file, RESOLVE_HOPS);
        assert_eq!(
            resolve("aleph_protocol::pty::PTY_EXIT_TOPIC", "src/a.rs").as_deref(),
            Some("pty.exit")
        );
        assert_eq!(
            resolve("ARTIFACT_TOPIC", "src/gateway/x.rs").as_deref(),
            Some("session.artifact"),
            "a `pub use … as NAME` alias resolves through its path"
        );
        assert_eq!(
            resolve("LOCAL", "src/gateway/x.rs").as_deref(),
            Some("canvas.updated"),
            "a const whose right-hand side is another const resolves transitively"
        );
        assert_eq!(
            resolve("TOPIC", "src/a.rs"),
            None,
            "two `TOPIC`s, neither local, no qualifier: unknown — never a guess"
        );
        assert_eq!(resolve("self.topic()", "src/a.rs"), None);
    }

    #[test]
    fn grouped_imports_resolve_names_and_module_aliases() {
        let mut consts = StrConsts::default();
        consts.absorb(
            "shared/protocol/src/subagent_tree.rs",
            "pub const TOPIC: &str = \"run.subagent_tree\";",
        );
        consts.absorb(
            "shared/protocol/src/artifact.rs",
            "pub const TOPIC: &str = \"session.artifact\";",
        );
        let caller = "src/gateway/subagent_tree_relay.rs";
        consts.absorb(
            caller,
            "use aleph_protocol::subagent_tree::{\n    self as tree,\n    SubagentTreeEvent, TOPIC,\n};",
        );
        assert_eq!(
            consts.resolve_in("TOPIC", caller).as_deref(),
            Some("run.subagent_tree")
        );
        assert_eq!(
            consts.resolve_in("tree::TOPIC", caller).as_deref(),
            Some("run.subagent_tree")
        );
        assert_eq!(consts.resolve_in("tree::UNKNOWN_TOPIC", caller), None);
    }

    #[test]
    fn the_census_walks_the_whole_tree() {
        let producers = all_topic_producers();
        let has = |file: &str, topic: &str| {
            producers
                .iter()
                .any(|p| p.file == file && p.topic.as_deref() == Some(topic))
        };
        // Anchors for the WALK, not a coverage list: each is a producer the
        // named-file pins could not see, or a constant spelling they skipped.
        for (file, topic) in [
            ("src/gateway/server/connection/mod.rs", "node.connected"),
            (
                "src/gateway/server/connection/cleanup.rs",
                "node.disconnected",
            ),
            ("src/cluster/enrollment.rs", "node.disconnected"),
            ("src/gateway/pty/manager.rs", "pty.screen"),
            ("src/gateway/pty/manager.rs", "pty.exit"),
            ("src/gateway/subagent_tree_relay.rs", "run.subagent_tree"),
            (
                "src/gateway/event_emitter/artifact_ping.rs",
                "session.artifact",
            ),
            (
                "src/gateway/handlers/runtimes.rs",
                "runtimes.install.progress",
            ),
        ] {
            assert!(
                has(file, topic),
                "the census missed `{topic}` in {file} — the walk, the scraper or the \
                 constant resolver stopped matching; saw {producers:#?}"
            );
        }
        assert!(
            !producers
                .iter()
                .any(|p| p.file == "src/gateway/server/handler.rs"),
            "server/handler.rs publishes only from its test modules — a hit here means \
             the production cut regressed"
        );
        assert!(
            !producers
                .iter()
                .any(|p| p.file == "src/gateway/source_census.rs"),
            "this file's own scanner literals are test code and must not count"
        );
    }
}

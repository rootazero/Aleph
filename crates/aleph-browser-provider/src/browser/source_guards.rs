//! Source guards shared by Core and the Browser Provider tests.

use std::path::Path;

use crate::utils::source_scan::{
    code_text, production_text, rust_sources_under_root, ModuleDeclarations,
};

fn provider_root() -> &'static Path {
    Path::new(super::PROVIDER_SOURCE_ROOT)
}

fn sources_under(subtree: &str) -> Vec<(String, String)> {
    rust_sources_under_root(provider_root(), Path::new(subtree))
        .expect("the Provider source tree is readable")
}

fn provider_code() -> &'static [(String, String)] {
    static CODE: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
    CODE.get_or_init(|| scanned_sources("src").collect())
}

fn production_source(rel: &str) -> String {
    let path = provider_root().join(rel);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{} is unreadable: {e}", path.display()));
    production_text(&path, &text)
}

fn scanned_sources(subtree: &str) -> impl Iterator<Item = (String, String)> {
    let mut batch = ModuleDeclarations::default();
    sources_under(subtree).into_iter().map(move |(rel, text)| {
        let code = code_text(&batch.production_text(&provider_root().join(&rel), &text));
        (rel, code)
    })
}

pub(crate) fn fill_forms_exemption_holds_because_this_backend_does_not_override_it() {
    let dir = provider_root().join("src/browser/cdp_backend");
    // `production_text` drops `#[cfg(test)]` items, so this test's own
    // mention of the name cannot answer the question about it; `code_text`
    // is lexer-based and additionally removes comment text and literal
    // payloads, so prose about `fill_form` is not read as an override.
    let read = |path: &std::path::Path, text: &str| code_text(&production_text(path, text));
    let defines = |text: &str, name: &str| text.contains(&format!("fn {name}("));

    // The two controls differ by exactly two characters — `// ` — and they
    // run the same input through the same pipeline as the corpus below.
    let probe = dir.join("actions.rs");
    let decl = "pub(super) async fn fill_form(be: &CdpBackend) {}\n";
    assert!(
        defines(&read(&probe, decl), "fill_form"),
        "the recogniser does not see a definition it is looking straight \
         at, so the green below would only mean the recogniser is broken"
    );
    // This one is what makes the filter's presence a checked fact rather
    // than prophylaxis indistinguishable from its absence: drop `code_text`
    // from `read` and this reddens (判据 §2).
    assert!(
        !defines(&read(&probe, &format!("// {decl}")), "fill_form"),
        "a `fn fill_form(` written in a COMMENT is being read as a \
         definition, so this guard reports on prose"
    );

    let scanned: String = scanned_sources("src/browser/cdp_backend")
        .map(|(_, code)| code)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        scanned.contains("impl BrowserBackend for CdpBackend {"),
        "found no `impl BrowserBackend for CdpBackend {{` under {} — either \
         the scan is pointed at the wrong tree, or that impl was \
         reformatted, renamed or moved and this literal needs updating",
        dir.display()
    );

    assert!(
        !defines(&scanned, "fill_form"),
        "`CdpBackend` now DEFINES `fill_form`, so the reason it was exempt \
         from the ref gate is FALSE: with an override here, \
         `BrowserBackend::fill_form`'s shared default no longer runs, and \
         the per-field `self.fill(..)` calls that each went through \
         `prepare` no longer happen. Route the new override through \
         `prepare`/`resolve_target`, or delete this test and say what \
         replaced it."
    );
}

pub(crate) fn engine_handle_is_built_in_exactly_one_production_place() {
    let sources = provider_code();
    assert!(sources.len() >= 60, "the source walk scanned nothing");
    check_engine_handle_sites(sources);
}

fn check_engine_handle_sites(sources: &[(String, String)]) {
    let mut sites: Vec<String> = Vec::new();
    for (rel, code) in sources {
        for _ in 0..code.matches("EngineHandle::new(").count() {
            sites.push(rel.clone());
        }
    }
    assert_eq!(
        sites,
        vec!["src/browser/engine/registry.rs".to_string()],
        "an engine handle is assembled somewhere other than \
         EngineRegistry::handle — that path skips the launch, the CDP \
         connect and ready_gate, and nothing at runtime would say so"
    );
}

pub(crate) fn states_of_reads_no_attribute_outside_this_list() {
    use crate::utils::source_scan::{code_keeping_literals, string_literals_in_fn};

    let rel = "src/browser/page_state/build.rs";
    let code = code_keeping_literals(&production_source(rel));
    let (body, found) = string_literals_in_fn(&code, "fn states_of(");

    assert!(
        body.contains("NodeStates {"),
        "the scan, not the tree: the slice does not contain the struct \
         `states_of` builds, so it is reading some other function"
    );

    let mut allowed: Vec<String> = [
        // The eleven attribute names, each with a row above.
        "disabled",
        "aria-disabled",
        "checked",
        "aria-checked",
        "aria-expanded",
        "selected",
        "aria-selected",
        "required",
        "aria-required",
        "readonly",
        "aria-readonly",
        // The two values `aria_bool` parses. Not attribute names, and the
        // reason they are listed rather than filtered out: a filter would
        // be a rule about what counts, and this list is supposed to be the
        // rule.
        "true",
        "false",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    allowed.sort();

    assert_eq!(
        found, allowed,
        "`states_of` reads a literal this list does not name. Every page \
         attribute it consults is one the model can be made to believe \
         something by, so each needs a row in \
         `every_attribute_states_of_reads_reaches_the_model` and a line \
         here — or, if one was removed, a deliberate re-ruling."
    );
}

pub(crate) fn no_wire_field_skips_itself_when_its_value_is_uninteresting() {
    check_wire_fields(&sources_under("src/browser/page_state"));
}

fn check_wire_fields(files: &[(String, String)]) {
    assert!(
        files.len() >= 7,
        "the walk found only {} files under page_state/ — the census \
         scanned nothing, which is not the same as finding nothing wrong",
        files.len()
    );

    let mut batch = ModuleDeclarations::default();
    let mut offenders = Vec::new();
    let mut saw_default = false;
    for (rel, text) in files {
        let code = code_text(&batch.production_text(&provider_root().join(rel), text));
        if code.contains("skip_serializing_if") {
            offenders.push(rel.as_str());
        }
        saw_default |= rel.ends_with("raw.rs") && code.contains("serde(default)");
    }
    assert!(
        offenders.is_empty(),
        "a wire field skips itself on some values: {offenders:?}. \"we \
         looked and the answer is no\" and \"nobody looked\" then read \
         identically to every consumer of the JSON face, and the key list \
         above cannot see it — it compares key sets, and this moves both."
    );

    assert!(
        saw_default,
        "the instrument, not the tree: the scan can no longer see a serde \
         attribute it is known to contain, so its clean sheet means nothing"
    );
}

pub(crate) fn page_state_has_at_most_one_builder_call_site_outside_the_module() {
    let sources = provider_code();
    assert!(
        sources.len() >= 60,
        "the source walk found only {} files under src/ — the census \
         scanned nothing, which is not the same as finding nothing wrong",
        sources.len()
    );

    // Non-vacuity, anchored on text production code ACTUALLY CONTAINS.
    // `PageState::build(` never appears inside page_state/: the definition
    // is `pub fn build(` in an `impl PageState`, every doc mention is
    // stripped by `code_text`, and every call is `#[cfg(test)]`. Anchoring
    // on it would make this guard red on its own first run for a reason
    // that has nothing to do with what it guards (判据 §3).
    let build_prod = production_source("src/browser/page_state/build.rs");
    assert!(
        build_prod.contains("impl PageState") && build_prod.contains("pub fn build("),
        "the builder is not where this guard thinks it is — the scan, not \
         the tree, is what is broken"
    );

    check_builder_sites(sources);
}

fn check_builder_sites(sources: &[(String, String)]) {
    let mut outside: Vec<String> = Vec::new();
    for (rel, code) in sources {
        if rel.starts_with("src/browser/page_state/") {
            continue;
        }
        // `production_text`, not `production_prefix`: a whole-file test
        // module carries no `#[cfg(test)]` of its own, so the per-file cut
        // would hand this walk 100% of a test file as production.
        // `code_text` on top, so a mention inside a string literal or a
        // doc comment is not a call site.
        for _ in 0..code.matches("PageState::build(").count() {
            outside.push(rel.clone());
        }
    }

    assert!(
        outside.len() <= 1,
        "a second `PageState::build(` call site appeared: {outside:?}. One \
         page state comes from one builder; a second derivation is a second \
         page for the model to disagree with itself about."
    );
    assert!(
        !outside.is_empty(),
        "the Provider snapshot must construct a PageState"
    );
    if let Some(site) = outside.first() {
        assert_eq!(
            site, "src/browser/cdp_backend/snapshot.rs",
            "the single builder call site moved out of the snapshot path"
        );
    }
}

pub(crate) fn only_the_two_page_state_fetchers_touch_a_sessions_dom_agent() {
    let files = sources_under("src");
    // The walk finding nothing must read as the walk being broken, not as
    // the tree being clean — the same floor `fetch_obscura`'s stamp census
    // puts under its own walk.
    assert!(
        files.len() >= 60,
        "the walk found {} sources under src/, which is the walk failing, \
         not the tree being small",
        files.len()
    );

    let mut batch = ModuleDeclarations::default();
    let mut enablers: Vec<String> = Vec::new();
    let mut disablers: Vec<String> = Vec::new();
    for (rel, text) in files {
        let production = batch.production_text(&provider_root().join(&rel), &text);
        let code = crate::utils::source_scan::strip_comment_lines(&production);
        // Four spellings of "turn the agent on". The two raw strings are
        // here because the wrappers are not the only way to send a frame —
        // `conn.call` is public, and a probe spelled that way was measured
        // slipping through when only `"DOM.enable"` was listed.
        if code.contains("dom::get_document(")
            || code.contains("dom::enable(")
            || code.contains("\"DOM.enable\"")
            || code.contains("\"DOM.getDocument\"")
        {
            enablers.push(rel.clone());
        }
        // And one of "turn it off", which only Chromium's fetcher may say.
        if code.contains("dom::disable(") || code.contains("\"DOM.disable\"") {
            disablers.push(rel);
        }
    }
    enablers.sort();
    disablers.sort();
    assert_eq!(
        enablers,
        vec![
            "src/browser/page_state/fetch_chromium.rs".to_string(),
            "src/browser/page_state/fetch_obscura.rs".to_string(),
        ],
        "exactly two production files may enable a session's DOM agent, and \
         this is the list. `fetch_chromium::top_layer_backend_ids` now sends \
         `DOM.disable` when it is done, and that is SESSION-WIDE: a new \
         caller here is a caller whose events and nodeIds a concurrent \
         snapshot can switch off with no error on either side. If you are \
         adding one, decide which of you owns the agent's lifetime and say \
         so at both sites — then widen this list deliberately. (The two \
         here do not collide: they are different engines on different \
         connections, and only the Chromium one disables.) Found: \
         {enablers:?}"
    );
    assert_eq!(
        disablers,
        vec!["src/browser/page_state/fetch_chromium.rs".to_string()],
        "`DOM.disable` belongs to the Chromium fetcher. The Obscura fetcher \
         leaves the DOM agent alone to preserve support for older engines. \
         Found: {disablers:?}"
    );
}

pub(crate) fn shape_gate_precedes_ref_table_lookup() {
    let source = code_text(&production_source("src/browser/cdp_backend/actions.rs"));
    let resolve_target = source
        .split_once("async fn resolve_target(")
        .expect("the Provider resolves targets")
        .1;
    let shape = resolve_target
        .find("require_minted_ref(ref_id)?")
        .expect("the Provider shape gate");
    let lookup = resolve_target
        .find("ref_backend_node_id(&tab.refs, ref_id)?")
        .expect("the Provider ref-table lookup");
    assert!(
        shape < lookup,
        "a selector-shaped string must reach the selector diagnostic first"
    );
    assert!(source.contains("is_minted_shape(ref_id)"));
}

pub(crate) fn chromium_capture_reads_the_live_properties() {
    let code = code_text(&production_source(
        "src/browser/page_state/fetch_chromium.rs",
    ));
    assert!(
        code.contains("live_properties_observed"),
        "the census can no longer see the field it is about — the \
         instrument is what is broken, not the tree"
    );
    for read in [
        "doc.nodes.input_checked",
        "doc.nodes.option_selected",
        "doc.nodes.input_value",
        "doc.nodes.text_value",
    ] {
        assert!(
            code.contains(read),
            "the frame declares that this capture read the live properties, \
             but production code no longer contains `{read}` — the \
             declaration has become a claim about work nobody does"
        );
    }
}

pub(crate) fn only_the_page_state_fetchers_construct_a_raw_dom() {
    let sources = provider_code();
    assert!(sources.len() >= 60, "the source walk scanned nothing");

    let mut builders = Vec::new();
    for (rel, code) in sources {
        if code.contains("RawDom {") {
            builders.push(rel);
        }
    }
    assert!(
        !builders.is_empty(),
        "no file constructs a RawDom — the pattern, not the tree, is broken"
    );
    for file in &builders {
        assert!(
            file.starts_with("src/browser/page_state/"),
            "{file} builds a RawDom outside page_state/. A third producer \
             is a third set of rules for what a capture means."
        );
    }
}

pub(crate) fn no_tag_or_aria_token_is_routed_by_hand_outside_the_tables() {
    use crate::utils::source_scan::{code_keeping_literals, string_literals_in_fn};

    let rel = "src/browser/page_state/roles.rs";
    let code = code_keeping_literals(&production_source(rel));

    let (tag_body, tag_literals) = string_literals_in_fn(&code, "pub fn role_for(");
    let mut allowed: Vec<String> = [
        // Tags whose role is NOT a constant — each has its own test above.
        "a", "area", "input", "select",
        // Constant-role tags that also sit in `SIMPLE_TAGS`; the table
        // guard's `assert_eq!(role_for(tag), *role)` half pins these two
        // spellings against each other in both directions.
        "button", "summary", "textarea",
        // Attribute names the attribute-dependent rules read.
        "role", "href", "multiple", "size",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    allowed.sort();

    // Non-vacuity FIRST, so a slice that lost the function reports THAT
    // rather than a diff against an empty set (判据 §2). The NAME anchor
    // leads, for the reason the ARIA half below spells out: a count can be
    // satisfied by the wrong function, and this half gets the same
    // instrument as its twin (判据 §16).
    assert!(
        tag_body.contains("input_role("),
        "the scan, not the tree: the slice does not contain the delegation \
         `role_for` owns, so it is reading some other function"
    );
    assert!(
        tag_literals.len() > 8 && tag_literals.contains(&"select".to_string()),
        "the scan, not the tree: the slice yielded {} literals \
         ({tag_literals:?}), so it is reading something other than \
         `role_for`'s body",
        tag_literals.len()
    );
    assert_eq!(
        tag_literals, allowed,
        "the literals `role_for` routes by hand are no longer the ones \
         written down here. If a tag was ADDED to the match: its role is a \
         constant, so it belongs in SIMPLE_TAGS where the completeness \
         guard can see it — a match arm is invisible there however much \
         that guard's name promises. If one was REMOVED: re-rule this list \
         on purpose."
    );

    // `role_from_aria` routes NOTHING by hand: every token is a table row,
    // so its body has no string literals at all. The anchor is the table's
    // NAME rather than a count, because "no literals" is exactly what a
    // slice that found the wrong function also reports.
    let (aria_body, aria_literals) = string_literals_in_fn(&code, "pub fn role_from_aria(");
    assert!(
        aria_body.contains("ARIA_ROLES"),
        "the scan, not the tree: the slice does not contain the table \
         `role_from_aria` reads, so it is reading some other function"
    );
    assert_eq!(
        aria_literals,
        Vec::<String>::new(),
        "`role_from_aria` mentions a token literal. Every ARIA token is a \
         row in ARIA_ROLES, where `the_aria_role_table_is_complete` can \
         see it; a match arm beside the table is invisible to that guard \
         — the third time this class has been found in this file."
    );
}

pub(crate) mod engine_arm_census {
    use super::production_source;
    use crate::browser::engine::Engine;
    use crate::utils::source_scan::code_text;

    const REL: &str = "src/browser/cdp_backend/snapshot.rs";
    /// The head of the one engine branch. Also this census's non-vacuity
    /// anchor: if it is not found, the scan is broken, not the tree.
    const HEAD: &str = "match handle.engine {";

    /// The branch body, delimited by a BRACE WALK rather than by a text
    /// terminator.
    ///
    /// A corpus bound and a backstop assertion about it are in tension by
    /// construction: make the bound exact and any backstop is 恒真; leave it
    /// approximate (rustfmt's column-0 `"\n}\n"`, say) and the backstop means
    /// something while the corpus can be wrong. **This site picks the exact
    /// bound**, because the property under test is structural — "which arms are
    /// in this match" — and a text terminator would quietly re-scope the corpus
    /// the first time someone nested a block in an arm.
    ///
    /// Liveness is therefore asserted separately and about things a brace walk
    /// can actually get wrong: a walk that returns nothing, or that returns the
    /// whole file, fails the emptiness and strict-subset checks below, and a
    /// walk that lands on the wrong match fails the variant-name check.
    fn engine_match_body(code: &str) -> String {
        let start = code.find(HEAD).unwrap_or_else(|| {
            panic!(
                "`{HEAD}` is not in {REL}'s production code — the \
                 scan is looking at the wrong text, which is not the same as \
                 finding nothing wrong"
            )
        }) + HEAD.len();
        let mut depth = 1usize;
        for (i, ch) in code[start..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return code[start..start + i].to_string();
                    }
                }
                _ => {}
            }
        }
        panic!("the engine branch in {REL} never closes its brace");
    }

    /// Each arm as `(variant name, the text from its `Engine::X` head to the
    /// next arm's head or the end of the body)`, in source order.
    ///
    /// **This exists because counting occurrences is not counting arms.** The
    /// first version of this census asserted
    /// `body.matches("page_state::fetch_").count() == arms`, which is green for
    /// one arm calling a fetcher twice beside one calling none — `2 == 2` — and
    /// that is precisely the state it was built to catch. The reverting
    /// mutation reddened it only by removing an occurrence and unbalancing the
    /// total, so the guard's own falsification did not distinguish "every arm
    /// reaches a fetcher" from "the totals happen to match" (判据 §6: the thing
    /// to count is the arms, and a sum over them is a different quantity).
    ///
    /// An arm head is `Engine::<Variant>` followed by `=>`, which is what keeps
    /// a mention of the same path inside an arm BODY from starting a new arm.
    ///
    /// Carries the [`Engine`] itself rather than its printed name, so the
    /// assertion below can ask each arm for ITS OWN fetcher instead of for any
    /// fetcher. A `String` here would have made that spelling a second literal.
    fn engine_arms(body: &str) -> Vec<(Engine, String)> {
        let mut heads: Vec<(usize, Engine)> = Vec::new();
        for engine in Engine::ALL {
            let marker = format!("Engine::{engine:?}");
            let mut from = 0usize;
            while let Some(p) = body[from..].find(&marker) {
                let at = from + p;
                if body[at + marker.len()..].trim_start().starts_with("=>") {
                    heads.push((at, engine));
                }
                from = at + marker.len();
            }
        }
        heads.sort_by_key(|(at, _)| *at);
        (0..heads.len())
            .map(|k| {
                let end = heads.get(k + 1).map_or(body.len(), |(at, _)| *at);
                (heads[k].1, body[heads[k].0..end].to_string())
            })
            .collect()
    }

    /// `=>` occurrences at the body's own nesting level — one per arm. A `=>`
    /// inside a nested block, tuple or index belongs to something else.
    ///
    /// Kept alongside [`engine_arms`] because the two answer different
    /// questions: this one sees an arm that has NO `Engine::` head at all — a
    /// wildcard `_ =>` — which the head walk cannot, and which would serve one
    /// engine's page state out of another engine's fetcher.
    ///
    /// **What the pair still cannot see, so that this doc does not read as a
    /// closed perimeter.** Both halves are `contains` over arm TEXT, and
    /// `contains` is existential by construction: it answers "is this spelled
    /// here", never "is this what runs". An arm that names its own fetcher and
    /// then calls something else — in a nested block, behind a binding, after
    /// an early return — satisfies every assertion below. Requiring each arm's
    /// OWN fetcher name (rather than any fetcher) closes the copy-paste shape
    /// that was measured live on this branch; it does not turn a text scan into
    /// a reachability proof, and nothing short of exercising the arm would
    /// (判据 §4).
    fn top_level_arms(body: &str) -> usize {
        let b = body.as_bytes();
        let (mut depth, mut arms, mut i) = (0i32, 0usize, 0usize);
        while i < b.len() {
            match b[i] {
                b'{' | b'(' | b'[' => depth += 1,
                b'}' | b')' | b']' => depth -= 1,
                b'=' if depth == 0 && b.get(i + 1) == Some(&b'>') => {
                    arms += 1;
                    i += 1;
                }
                _ => {}
            }
            i += 1;
        }
        arms
    }

    #[test]
    #[should_panic(expected = "arm does not call `page_state::fetch_obscura`")]
    fn a_snapshot_arm_cannot_use_the_other_engines_fetcher() {
        let code = code_text(&production_source(REL));
        let wrong_engine = code.replacen(
            "page_state::fetch_obscura(",
            "page_state::fetch_chromium(",
            1,
        );
        assert_ne!(wrong_engine, code);
        check_engine_arms(&wrong_engine);
    }

    pub(crate) fn every_engine_arm_in_the_read_path_reaches_a_fetcher() {
        check_engine_arms(&code_text(&production_source(REL)));
    }

    fn check_engine_arms(code: &str) {
        let body = engine_match_body(code);

        // Liveness, before anything is concluded from the slice.
        assert!(
            !body.trim().is_empty(),
            "the engine branch came back empty — the brace walk, not the tree"
        );
        assert!(
            body.len() < code.len(),
            "the brace walk returned the whole file, so the bound below bounds \
             nothing"
        );
        for engine in Engine::ALL {
            assert!(
                body.contains(&format!("Engine::{engine:?}")),
                "{REL}'s read path does not name Engine::{engine:?}. Either the \
                 walk found the wrong match, or an engine reaches the snapshot \
                 verb through no arm of its own — and a wildcard arm would serve \
                 it a page state nobody measured for it.\n{body}"
            );
        }

        let arms = top_level_arms(&body);
        assert_eq!(
            arms,
            Engine::ALL.len(),
            "the read path has {arms} arm(s) for {} engine(s). A wildcard or a \
             merged arm makes one engine's page state be produced by another's \
             fetcher.\n{body}",
            Engine::ALL.len()
        );

        // **The assertion this census exists for, asserted PER ARM.**
        //
        // A sum over the arms is a different quantity from a property of each
        // arm, and the difference is not academic: `matches(..).count() == arms`
        // is green for one arm calling a fetcher twice beside one calling none.
        // That is the shipped state this census was built to catch, so the
        // earlier total made the guard 恒真 in exactly its own subject case.
        let arm_bodies = engine_arms(&body);
        assert_eq!(
            arm_bodies.len(),
            Engine::ALL.len(),
            "found {} arm head(s) for {} engine(s) — the head walk, not the \
             tree.\n{body}",
            arm_bodies.len(),
            Engine::ALL.len()
        );
        // **Its OWN fetcher, not any fetcher** (判据 §4). `contains` can only
        // answer "is this path MENTIONED in this arm", never "is it REACHED",
        // and the previous spelling — `arm.contains("page_state::fetch_")` —
        // asked the weaker of the two questions about the weaker of two paths.
        // Measured, not argued: with `Engine::Obscura => fetch_chromium(…)` in
        // the read path, a one-line copy-paste slip that compiles and runs, the
        // whole browser suite scored 533 passed / 0 failed, identical to the
        // control — every assertion in this census included. The default
        // engine's page state was produced by the other engine's fetcher and
        // nothing in the crate could see it.
        //
        // The required name is DERIVED from the arm's own variant via
        // `Engine::as_str`, which is also the wire spelling and has one author,
        // so a third engine gets this assertion by being declared rather than
        // by being remembered here (判据 §5).
        for (engine, arm) in &arm_bodies {
            let required = format!("page_state::fetch_{}", engine.as_str());
            assert!(
                arm.contains(&required),
                "the read path's `Engine::{engine:?}` arm does not call \
                 `{required}`. Two shapes land here and both have shipped on \
                 this branch: an arm that returns instead of fetching, which \
                 leaves `browser_snapshot` refusing on that engine while \
                 `page_state`'s own census still reports one builder with the \
                 right identity; and an arm that calls the OTHER engine's \
                 fetcher, which refuses nothing, reddens nothing, and answers \
                 this engine's snapshot out of a fetcher nobody measured for \
                 it.\n{arm}"
            );
        }

        // The specific shape that was here, named so a revert is unmistakable.
        assert!(
            !body.contains("UnsupportedByEngine"),
            "an engine arm in the read path refuses the snapshot verb again. If \
             an engine genuinely cannot answer it, the refusal belongs in that \
             engine's fetcher, where the error can say what it could not read — \
             not here, where the arm is invisible to every guard above.\n{body}"
        );
    }
}

#[test]
#[should_panic(expected = "an engine handle is assembled somewhere other than")]
fn a_missing_engine_handle_constructor_is_rejected() {
    let mut sources = provider_code().to_vec();
    let (_, registry) = sources
        .iter_mut()
        .find(|(rel, _)| rel == "src/browser/engine/registry.rs")
        .expect("the engine registry is part of the census");
    let without_constructor = registry.replace("EngineHandle::new(", "removed_constructor(");
    assert_ne!(without_constructor, *registry);
    *registry = without_constructor;
    check_engine_handle_sites(&sources);
}

#[test]
#[should_panic(expected = "the Provider snapshot must construct a PageState")]
fn a_snapshot_without_a_page_state_builder_is_rejected() {
    let mut sources = provider_code().to_vec();
    let (_, snapshot) = sources
        .iter_mut()
        .find(|(rel, _)| rel == "src/browser/cdp_backend/snapshot.rs")
        .expect("the snapshot source is part of the census");
    let without_builder = snapshot.replace("PageState::build(", "removed_builder(");
    assert_ne!(without_builder, *snapshot);
    *snapshot = without_builder;
    check_builder_sites(&sources);
}

#[test]
#[should_panic(expected = "a wire field skips itself on some values")]
fn an_omitted_page_state_wire_field_is_rejected() {
    let mut files = sources_under("src/browser/page_state");
    let (_, raw) = files
        .iter_mut()
        .find(|(rel, _)| rel == "src/browser/page_state/raw.rs")
        .expect("the raw wire types are part of the census");
    let with_omission = raw.replacen(
        "pub x: i32,",
        "#[serde(skip_serializing_if = \"is_zero_i32\")] pub x: i32,",
        1,
    );
    assert_ne!(with_omission, *raw);
    *raw = with_omission;
    check_wire_fields(&files);
}

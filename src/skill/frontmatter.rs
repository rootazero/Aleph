pub use aleph_skills_parser::frontmatter::{
    normalize_allowed_tools, split, NoFrontmatter, ALLOWED_TOOLS_KEY,
};
pub(crate) use aleph_skills_parser::frontmatter::{
    parse_frontmatter_yaml, pregrant_tool_name, read_allowed_tools,
};

#[cfg(test)]
mod tests {
    use aleph_skills_parser::frontmatter::ALLOWED_TOOLS_KEY;

    fn walk_rs(root: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk_rs(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }

    /// Does the part-1 matcher below actually go red for anything?
    ///
    /// A source census that cannot be shown to fail is [判据 §2] — it looks
    /// identical to one that passes because nothing is wrong. This states the
    /// specific line shape it catches, and the specific near-misses it does
    /// not (a doc comment naming the key; a YAML fixture inside a test).
    #[test]
    fn the_serde_rename_matcher_flags_exactly_the_shape_it_claims() {
        assert!(spells_kebab_key_in_a_serde_attr(
            "    #[serde(rename = \"allowed-tools\", default)]"
        ));
        assert!(!spells_kebab_key_in_a_serde_attr(
            "    /// The `allowed-tools:` frontmatter block."
        ));
        assert!(!spells_kebab_key_in_a_serde_attr(
            "        let content = \"---\\nallowed-tools: grep\\n---\";"
        ));
        assert!(!spells_kebab_key_in_a_serde_attr(
            "    #[serde(rename = \"mcpServers\", default)]"
        ));
    }

    /// One line's worth of the part-1 predicate: a serde attribute that spells
    /// the kebab key by hand.
    fn spells_kebab_key_in_a_serde_attr(line: &str) -> bool {
        let code = line.trim_start();
        !code.starts_with("//") && code.starts_with("#[serde(") && code.contains(ALLOWED_TOOLS_KEY)
    }

    /// Self-defence, part 1 — the hand-written serde rename.
    ///
    /// A fourth ingestion path that writes `#[serde(rename = "allowed-tools")]`
    /// of its own is exactly how the third one happened: `extension::manifest::
    /// parsers::SkillFm` had a strict `Option<Vec<String>>` under that rename,
    /// with zero readers and the skill-deleting shape
    /// [`normalize_allowed_tools`] exists to avoid.
    ///
    /// The sanctioned way to reach this wire key is `rename_all =
    /// "kebab-case"` on the container plus a field named `allowed_tools`, with
    /// [`ALLOWED_TOOLS_KEY`] as the name anything else refers to it by — so
    /// the expected count of hand-written renames is **zero**, here included.
    /// `walk_rs` finding a plausible number of files is the positive control
    /// that keeps "zero" from meaning "the walk broke".
    ///
    /// This is a source scan, not a runtime assertion, for the same reason
    /// `extension::projection`'s census is: at runtime a second speller looks
    /// exactly like the first one being read twice.
    #[test]
    fn no_file_hand_writes_a_serde_rename_for_the_kebab_key() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        walk_rs(&src, &mut files);
        walk_rs(
            &src.parent().unwrap().join("crates/aleph-skills-parser/src"),
            &mut files,
        );
        assert!(
            files.len() > 100,
            "census scanned only {} files — the walk is broken, not the tree",
            files.len()
        );

        let mut offenders: Vec<String> = Vec::new();
        for path in files {
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            for (idx, line) in content.lines().enumerate() {
                if spells_kebab_key_in_a_serde_attr(line) {
                    offenders.push(format!("{}:{}", path.display(), idx + 1));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "`{ALLOWED_TOOLS_KEY}` is hand-written in a serde attribute at {offenders:?}. \
             Use `rename_all = \"kebab-case\"` + a field named `allowed_tools`, route the \
             value through `skill::frontmatter::read_allowed_tools` (a skill: \
             `normalize_allowed_tools`), and make sure the \
             new path actually reaches an enforcement point before honouring the key at all."
        );
    }

    /// Self-defence, part 2 — the `rename_all = "kebab-case"` back door.
    ///
    /// Part 1 cannot see a struct that spells the key implicitly: a serde
    /// container with `rename_all = "kebab-case"` and a field named
    /// `allowed_tools` produces the same wire key with no literal anywhere.
    /// So: any file that both deserialises YAML *and* names `allowed_tools`
    /// is a frontmatter reader of this key and must be on this list.
    ///
    /// The entries are not "the files that happen to match today" — each is
    /// here for a stated reason, and a new one is a decision, not a merge
    /// conflict:
    /// * `crates/aleph-skills-parser/src/manifest.rs` — the SKILL.md reader; it delegates the shape
    ///   handling to [`normalize_allowed_tools`] above.
    /// * `agents/loader.rs` — a **different concept**: agent `.md`
    ///   frontmatter, snake-cased `allowed_tools`, feeding `AgentDef`. It is
    ///   listed so the scan's blindness to it is a recorded decision rather
    ///   than an accident.
    /// * `extension/manifest/parsers.rs` — a plugin's `commands/*.md`; it
    ///   delegates the shape to [`read_allowed_tools`] and maps the names
    ///   through the CC alias table. It reaches an enforcement point for
    ///   commands only (`slash_effect::plugin_command_skill_info` →
    ///   `register_plugin_commands` → `slash_skill_scope`; the file → catalog-row half
    ///   is pinned by
    ///   `lifecycle::tests::a_mounted_commands_frontmatter_reaches_its_catalog_row`,
    ///   the row → run-loop half by `slash_skill_scope`'s wire tests), and
    ///   leaves a skill's declaration uncarried — `crates/aleph-skills-parser/src/manifest.rs` reads the
    ///   same SKILL.md.
    #[test]
    fn yaml_frontmatter_readers_of_allowed_tools_are_an_enumerated_set() {
        const ALLOWED: [&str; 3] = [
            "crates/aleph-skills-parser/src/manifest.rs",
            "agents/loader.rs",
            "extension/manifest/parsers.rs",
        ];

        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        walk_rs(&src, &mut files);

        let repo = src.parent().unwrap();
        let parser = repo.join("crates/aleph-skills-parser/src");
        walk_rs(&parser, &mut files);
        let mut found: Vec<String> = Vec::new();
        for path in files {
            let content = std::fs::read_to_string(&path).expect("frontmatter census source");
            if !reads_allowed_tools_from_yaml(&path, &content) {
                continue;
            }
            found.push(
                path.strip_prefix(&src)
                    .or_else(|_| path.strip_prefix(repo))
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace('\\', "/"),
            );
        }

        // Positive control first: if the predicate stopped matching the
        // files it is *supposed* to match, an empty offender list means the
        // scan broke, not that the tree is clean.
        for expected in ALLOWED {
            assert!(
                found.iter().any(|f| f == expected),
                "census did not find `{expected}`, which is known to read `allowed_tools` \
                 from YAML — the predicate is broken, so its silence proves nothing. \
                 Found: {found:?}"
            );
        }

        let offenders: Vec<&String> = found
            .iter()
            .filter(|f| !ALLOWED.contains(&f.as_str()))
            .collect();
        assert!(
            offenders.is_empty(),
            "a YAML frontmatter parser outside the enumerated set reads `allowed_tools`: \
             {offenders:?}. Either route it through skill::frontmatter, or add it here with \
             a reason — and answer first whether that path reaches an enforcement point at \
             all, because a parsed-but-unenforced declaration is a no-op that reports success."
        );
    }

    fn reads_allowed_tools_from_yaml(path: &std::path::Path, source: &str) -> bool {
        use crate::utils::source_scan::{
            production_code_text, production_text, strip_comment_lines,
        };
        use syn::visit::{self, Visit};

        let code = production_code_text(path, source);
        if !(code.contains("parse_frontmatter_yaml")
            || code.contains("from_str")
            || code.contains("from_value"))
            || !code
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|word| word == "allowed_tools")
        {
            return false;
        }

        #[derive(Default)]
        struct YamlCall(bool);

        impl<'ast> Visit<'ast> for YamlCall {
            fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
                if let syn::Expr::Path(path) = &*call.func {
                    let mut segments = path.path.segments.iter().rev();
                    if let Some(function) = segments.next() {
                        self.0 |= function.ident == "parse_frontmatter_yaml"
                            || ((function.ident == "from_str" || function.ident == "from_value")
                                && segments.next().is_some_and(|module| module.ident == "yaml"));
                    }
                }
                visit::visit_expr_call(self, call);
            }
        }

        let file = syn::parse_file(&strip_comment_lines(&production_text(path, source)))
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let mut found = YamlCall::default();
        found.visit_file(&file);
        found.0
    }

    #[test]
    fn frontmatter_reader_scan_distinguishes_calls_from_reexports() {
        let path = std::path::Path::new("src/skill/frontmatter.rs");
        let source = r#"
            pub use parser::parse_frontmatter_yaml;
            struct Frontmatter { allowed_tools: Option<Vec<String>> }
            // parse_frontmatter_yaml(input);
            #[cfg(test)] fn fixture() { parse_frontmatter_yaml(input); }
        "#;
        assert!(!reads_allowed_tools_from_yaml(path, source));
        let with_reader =
            format!("{source} fn parse() {{ parser :: parse_frontmatter_yaml (input); }}");
        assert!(reads_allowed_tools_from_yaml(path, &with_reader));
    }
}

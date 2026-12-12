//! The Panel's style guard: pages build from the control kit
//! (`interfaces/panel/ui`), not from hand-written class strings. Every rule
//! must match nowhere in a page: the migration is finished, so there is no
//! allowlist, and a new hand-written style fails with its file and line.
//!
//! An exemptable match that is not a look at all (an invisible key-capture
//! field) is exempted where it stands: the line above it says
//! `// style-guard-exempt <rule>: <why>`, and the reason is required.

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

const EXEMPT_MARK: &str = "style-guard-exempt ";
/// A reason short enough to be a placeholder (`ok`, `todo`) is no reason.
const MIN_REASON_CHARS: usize = 12;

/// A retired host channel that may not be used by the Panel or its host.
const WINDOW_TOP_CHANNEL: (&str, &str) = ("window-top-channel", r"\baleph\.windowTop\b");
const UNEXEMPTABLE_RULES: &[&str] = &[WINDOW_TOP_CHANNEL.0];

/// `(rule, pattern)`: what each rule counts in a page's source.
const RULES: &[(&str, &str)] = &[
    // A text size outside the type scale.
    ("arbitrary-text", r"text-\[|text-\(length:|\bfontSize:"),
    // One class literal that draws its own box: corners and a border.
    (
        "bordered-box",
        r#"["`][^"`\n]*\brounded[^"`\n]*\bborder\b[^"`\n]*["`]|["`][^"`\n]*\bborder\b[^"`\n]*\brounded[^"`\n]*["`]"#,
    ),
    // A spring tuned by hand (`stiffness: 300`) instead of a named one
    // (`ui/motion.ts`); code reading `SPRINGS.settle`'s fields is fine.
    ("spring-literal", r"\b(stiffness|damping)\s*:\s*[\d.]"),
    // A pre-kit name that still has a caller.
    (
        "legacy-constant",
        r"\b(PANEL_CONTROL|PANEL_CARD|PANEL_FIELD|PANEL_POPOVER|PANEL_CHOICE|PANEL_DIALOG_BODY|PANEL_DIALOG_FRAME|PANEL_HEADING|ACTION_CLASSES|glassChrome|SettingsButton|SettingsChoices|SettingsGroup|SettingsSelect)\b",
    ),
    // A raw `nsh/base` button painted by hand, whatever attribute comes first.
    (
        "raw-button-style",
        r#"<Button\b[^>]*?\bclass=\{?["`][^"`\n]*(\bborder\b|\bbg-)"#,
    ),
    // An `nsh/base` control or surface the kit already wraps (`PanelRadio`,
    // `PanelDialog`/`PanelSheet`, `PanelPopover`, `PanelTabs`, ...). Caught at
    // the import, so a control with no class at all (an invisible radio) and
    // a dialog that copies the kit's frame by hand both fail.
    (
        "raw-kit-import",
        r#"import\s*\{[^}]*\b(Radio|RadioGroup|Dialog|Popover|Tabs|Tab|Switch|Checkbox|Slider)\b[^}]*\}\s*from\s*"nsh/base""#,
    ),
    // A raw `nsh/base` control the kit already wraps (`PanelSwitch`,
    // `PanelCheck`, `PanelSlider`, `PanelInput`): it misses the kit's sizing,
    // labels and optimistic writes.
    ("raw-control", r"<(Switch|Checkbox|Slider|Input)\b"),
    WINDOW_TOP_CHANNEL,
    // The title band owns its geometry and desktop drag region.
    (
        "band-geometry",
        concat!(
            r"\bTITLE_BAND_HEIGHT\b|\bwindowChrome\s*\(",
            r#"|\bimport\b\s*(?:[\w$]+\s*,\s*)?\{(?:\s|/\*(?s:.*?)\*/|//[^\n]*|[\w$]+|,)*\bwindowChrome\b"#,
            r#"(?:\s|/\*(?s:.*?)\*/|//[^\n]*|[\w$]+|,)*\}\s*from\s*["']"#,
            r#"|\bpaddingTop\s*:\s*40(?:\.0+)?\s*[,}]"#,
        ),
    ),
    ("raw-window-drag", r"\bwindowDrag\b"),
];

/// The checkout being tested. Read at run time: every worktree shares one
/// cargo target dir (`.cargo/config.toml`), so a binary built in another
/// worktree must still scan the sources of the checkout running it.
fn panel_root() -> PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")))
}

/// Production page sources: `App.tsx`, `shell/` and `modules/`, without tests.
fn page_sources(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![root.join("App.tsx")];
    for dir in ["shell", "modules"] {
        collect(&root.join(dir), &mut files, true, is_typescript_source);
    }
    files.sort();
    files
}

fn is_typescript_source(name: &str) -> bool {
    name.ends_with(".ts") || name.ends_with(".tsx")
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>, recursive: bool, is_source: fn(&str) -> bool) {
    for entry in fs::read_dir(dir).expect("read a source directory") {
        let path = entry.expect("read a directory entry").path();
        let name = path.file_name().and_then(|name| name.to_str());
        if path.is_dir() {
            if recursive
                && !name.is_some_and(|name| {
                    matches!(name, "target" | "node_modules") || name.starts_with("out-")
                })
            {
                collect(&path, files, recursive, is_source);
            }
        } else if name.is_some_and(|name| !name.contains(".test.") && is_source(name)) {
            files.push(path);
        }
    }
}

fn violations(root: &Path) -> Vec<String> {
    let mut found = violations_in(root, page_sources(root), RULES);
    let mut extra_sources = vec![root.join("nsh.json")];
    collect(
        &root.join("ui"),
        &mut extra_sources,
        true,
        is_typescript_source,
    );
    for dir in ["src", "../../desktop/nsh-shell/src"] {
        collect(&root.join(dir), &mut extra_sources, true, |name| {
            name.ends_with(".rs")
        });
    }
    collect(&root.join("web"), &mut extra_sources, false, |name| {
        name.ends_with(".js")
    });
    extra_sources.sort();
    found.extend(violations_in(root, extra_sources, &[WINDOW_TOP_CHANNEL]));
    found
}

/// Every unexempted match, as `path:line: rule: source line`.
fn violations_in(root: &Path, paths: Vec<PathBuf>, rules: &[(&str, &str)]) -> Vec<String> {
    let rules: Vec<(&str, Regex)> = rules
        .iter()
        .map(|(name, pattern)| (*name, Regex::new(pattern).expect("a valid rule pattern")))
        .collect();
    let mut found = Vec::new();
    for path in paths {
        let text = fs::read_to_string(&path).expect("read a source file");
        let relative = path
            .strip_prefix(root)
            .expect("a path relative to the Panel")
            .to_string_lossy()
            .replace('\\', "/");
        let line_starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(index, _)| index + 1))
            .collect();
        let lines: Vec<&str> = text.lines().collect();
        for (name, pattern) in &rules {
            for matched in pattern.find_iter(&text) {
                let line = line_starts.partition_point(|start| *start <= matched.start()) - 1;
                if line > 0
                    && !UNEXEMPTABLE_RULES.contains(name)
                    && exemption(lines[line - 1], name).is_some()
                {
                    continue;
                }
                found.push(format!(
                    "{relative}:{}: {name}: {}",
                    line + 1,
                    lines[line].trim()
                ));
            }
        }
    }
    found
}

/// The reason a `// style-guard-exempt <rule>: <why>` line gives for `rule`.
fn exemption<'a>(line: &'a str, rule: &str) -> Option<&'a str> {
    let (_, mark) = line.split_once(EXEMPT_MARK)?;
    let (marked_rule, reason) = mark.split_once(':')?;
    (marked_rule.trim() == rule).then(|| reason.trim())
}

#[test]
fn pages_use_the_control_kit() {
    let found = violations(&panel_root());
    assert!(
        found.is_empty(),
        "style guard: build controls from interfaces/panel/ui and remove retired channels. \
         Use `// style-guard-exempt <rule>: <why>` on the line above an exemptable match:\n{}",
        found.join("\n")
    );
}

#[test]
fn exemptions_name_a_rule_and_a_reason() {
    let root = panel_root();
    let mut bad = Vec::new();
    for path in page_sources(&root) {
        let text = fs::read_to_string(&path).expect("read a Panel source");
        for (number, line) in text.lines().enumerate() {
            if !line.contains(EXEMPT_MARK) {
                continue;
            }
            let known = RULES.iter().any(|(rule, _)| {
                !UNEXEMPTABLE_RULES.contains(rule)
                    && exemption(line, rule)
                        .is_some_and(|reason| reason.chars().count() >= MIN_REASON_CHARS)
            });
            if !known {
                bad.push(format!(
                    "{}:{}: {}",
                    path.display(),
                    number + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "an exemption needs an exemptable rule and a reason:\n{}",
        bad.join("\n")
    );
}

fn sample_rule(name: &str) -> Regex {
    let (_, pattern) = RULES
        .iter()
        .find(|(rule, _)| *rule == name)
        .unwrap_or_else(|| panic!("unknown style guard rule: {name}"));
    Regex::new(pattern).expect("a valid rule pattern")
}

#[test]
#[should_panic(expected = "unknown style guard rule: missing-rule")]
fn unknown_sample_rule_is_rejected() {
    let _ = sample_rule("missing-rule");
}

/// Each rule catches the shapes that once slipped past it, and leaves alone
/// what the kit itself is made of.
#[test]
fn rules_catch_known_escapes() {
    let button = sample_rule("raw-button-style");
    assert!(button.is_match(r#"<Button testID="x" class="rounded border px-2">"#));
    assert!(button.is_match(r#"<Button class={`bg-muted ${size}`}>"#));
    assert!(!button.is_match(r#"<Button class="flex-1" onPress={go}>"#));

    let import = sample_rule("raw-kit-import");
    assert!(import.is_match(r#"import { Radio, RadioGroup } from "nsh/base";"#));
    assert!(import.is_match("import {\n  Dialog,\n} from \"nsh/base\";"));
    assert!(import.is_match(r#"import { Progress, Tabs } from "nsh/base";"#));
    assert!(!import.is_match(r#"import { Progress, TextView } from "nsh/base";"#));
    assert!(!import.is_match(r#"import { PanelDialog, PanelRadio } from "../ui";"#));

    let title_band_samples = [
        (
            "window-top-channel",
            concat!(r#"host.call("aleph."#, r#"windowTop", x)"#),
            true,
        ),
        (
            "window-top-channel",
            r#"host.call("aleph.windowChrome", x)"#,
            false,
        ),
        ("band-geometry", "paddingTop: TITLE_BAND_HEIGHT", true),
        ("band-geometry", "windowChrome()", true),
        (
            "band-geometry",
            r#"import { windowChrome as readChrome } from "../ui"; readChrome()"#,
            true,
        ),
        (
            "band-geometry",
            "import {\n  watchWindowChrome,\n  windowChrome,\n} from '../ui';",
            true,
        ),
        (
            "band-geometry",
            "import { /* { geometry */ windowChrome as readChrome /* } */ } from '../ui';",
            true,
        ),
        (
            "band-geometry",
            "import { watchWindowChrome, // geometry\n  windowChrome } from '../ui';",
            true,
        ),
        ("band-geometry", "style={{ paddingTop: 40 }}", true),
        ("band-geometry", "style={{ paddingTop: 400 }}", false),
        ("band-geometry", "style={{ paddingTop: 40.5 }}", false),
        ("band-geometry", "style={{ paddingTop: 4 }}", false),
        ("band-geometry", "style={{ paddingLeft: 40 }}", false),
        (
            "band-geometry",
            "import { /* windowChrome */ watchWindowChrome } from '../ui';",
            false,
        ),
        ("band-geometry", "watchWindowChrome()", false),
        ("band-geometry", "parseWindowChrome()", false),
        (
            "band-geometry",
            "import { type WindowChrome } from '../ui';",
            false,
        ),
        (
            "band-geometry",
            r#"host.call("aleph.windowChrome", x)"#,
            false,
        ),
        ("raw-window-drag", "<View windowDrag>", true),
    ];
    let mut mismatches = Vec::new();
    for (name, sample, expected) in title_band_samples {
        let actual = sample_rule(name).is_match(sample);
        if actual != expected {
            mismatches.push(format!("{name}: expected match={expected} for {sample}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

//! The Panel's style guard: pages build from the control kit
//! (`interfaces/panel/ui`), not from hand-written class strings. For each
//! rule and file the count of matches must equal its line in
//! `style_allowlist.txt` (no line means 0): a new hand-written style fails,
//! and so does a migration that forgets to lower the allowlist, which keeps
//! the list an exact record of what is left to move.
//!
//! A match that is not a look at all (an invisible key-capture field) is
//! exempted where it stands: the line above it says
//! `// style-guard-exempt <rule>: <why>`, and the reason is required.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

const ALLOWLIST: &str = "tests/style_allowlist.txt";
const EXEMPT_MARK: &str = "style-guard-exempt ";
/// A reason short enough to be a placeholder (`ok`, `todo`) is no reason.
const MIN_REASON_CHARS: usize = 12;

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
    // A raw `nsh/base` button painted by hand.
    ("raw-button-style", r#"<Button\s+class=\{?["`][^"`\n]*(\bborder\b|\bbg-)"#),
    // A raw `nsh/base` control the kit already wraps (`PanelSwitch`,
    // `PanelCheck`, `PanelSlider`, `PanelInput`): it misses the kit's sizing,
    // labels and optimistic writes.
    ("raw-control", r"<(Switch|Checkbox|Slider|Input)\b"),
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
        collect(&root.join(dir), &mut files);
    }
    files.sort();
    files
}

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read a Panel source directory") {
        let path = entry.expect("read a directory entry").path();
        if path.is_dir() {
            collect(&path, files);
            continue;
        }
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let source = name.ends_with(".ts") || name.ends_with(".tsx");
        if source && !name.contains(".test.") {
            files.push(path);
        }
    }
}

/// `"rule path" -> count` for every non-zero count.
fn measure(root: &Path) -> BTreeMap<String, usize> {
    let rules: Vec<(&str, Regex)> = RULES
        .iter()
        .map(|(name, pattern)| (*name, Regex::new(pattern).expect("a valid rule pattern")))
        .collect();
    let mut counts = BTreeMap::new();
    for path in page_sources(root) {
        let text = fs::read_to_string(&path).expect("read a Panel source");
        let relative = path.strip_prefix(root).expect("a path under the Panel").to_string_lossy().replace('\\', "/");
        let line_starts: Vec<usize> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(index, _)| index + 1))
            .collect();
        let lines: Vec<&str> = text.lines().collect();
        for (name, pattern) in &rules {
            let found = pattern
                .find_iter(&text)
                .filter(|found| {
                    let line = line_starts.partition_point(|start| *start <= found.start()) - 1;
                    line == 0 || exemption(lines[line - 1], name).is_none()
                })
                .count();
            if found > 0 {
                counts.insert(format!("{name} {relative}"), found);
            }
        }
    }
    counts
}

/// The reason a `// style-guard-exempt <rule>: <why>` line gives for `rule`.
fn exemption<'a>(line: &'a str, rule: &str) -> Option<&'a str> {
    let (_, mark) = line.split_once(EXEMPT_MARK)?;
    let (marked_rule, reason) = mark.split_once(':')?;
    (marked_rule.trim() == rule).then(|| reason.trim())
}

fn allowlist(root: &Path) -> BTreeMap<String, usize> {
    let text = fs::read_to_string(root.join(ALLOWLIST)).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (key, count) = line.rsplit_once(' ').expect("an allowlist line is `rule path count`");
            (key.to_owned(), count.parse().expect("an allowlist count"))
        })
        .collect()
}

#[test]
fn pages_use_the_control_kit() {
    let root = panel_root();
    let found = measure(&root);
    let allowed = allowlist(&root);
    let mut keys: Vec<&String> = found.keys().chain(allowed.keys()).collect();
    keys.sort();
    keys.dedup();
    let mismatches: Vec<String> = keys
        .into_iter()
        .filter_map(|key| {
            let actual = found.get(key).copied().unwrap_or(0);
            let expected = allowed.get(key).copied().unwrap_or(0);
            (actual != expected).then(|| {
                format!("{key}: allowlist {expected}, found {actual} — migrate to interfaces/panel/ui or lower the allowlist")
            })
        })
        .collect();
    assert!(mismatches.is_empty(), "style guard:\n{}", mismatches.join("\n"));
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
                exemption(line, rule).is_some_and(|reason| reason.chars().count() >= MIN_REASON_CHARS)
            });
            if !known {
                bad.push(format!("{}:{}: {}", path.display(), number + 1, line.trim()));
            }
        }
    }
    assert!(bad.is_empty(), "an exemption needs a known rule and a reason:\n{}", bad.join("\n"));
}

/// Prints the allowlist for the current sources:
/// `cargo test -p aleph-panel-ui --test style_guard -- --ignored --nocapture print_allowlist`.
#[test]
#[ignore]
fn print_allowlist() {
    for (key, count) in measure(&panel_root()) {
        println!("{key} {count}");
    }
}

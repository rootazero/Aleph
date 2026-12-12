use extension::PermissionAction::{self, Allow, Ask, Deny};
use tool_permissions::{ToolPermissionsConfig, restrictive_min};
use std::{collections::HashMap, hint::black_box, time::Instant};
fn policy(default: PermissionAction, rules: &[(&str, PermissionAction)]) -> ToolPermissionsConfig {
    ToolPermissionsConfig { default, overrides: rules.iter().map(|(k,v)| (k.to_string(),*v)).collect() }
}
fn bench(label: &str, rounds: usize, per_round: usize, mut f: impl FnMut(usize)) {
    for index in 0..per_round { f(index); }
    let mut samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let t = Instant::now();
        for index in 0..per_round { f(index); }
        samples.push(t.elapsed().as_nanos()/per_round as u128);
    }
    samples.sort_unstable();
    println!("{label}: samples={rounds} calls_per_sample={per_round} p50={}ns/op p95={}ns/op",samples[rounds/2],samples[(rounds*95).div_ceil(100)-1]);
}
fn baseline() {
    let global = policy(Deny,&[("catalog_*",Allow)]);
    let agent = policy(Ask,&[("catalog_*",Allow)]);
    let channel = policy(Allow,&[]);
    let name = "catalog_read";
    let merged = ToolPermissionsConfig::merge(&ToolPermissionsConfig::merge(&global,&agent),&channel);
    let layer_decision = restrictive_min(restrictive_min(global.resolve(name),agent.resolve(name)),channel.resolve(name));
    println!("synthetic catalog layers: global={:?} agent={:?} channel={:?} min_of_resolved={layer_decision:?} current_merge={:?}",global.resolve(name),agent.resolve(name),channel.resolve(name),merged.resolve(name));
    let names: Vec<_> = (0..64).map(|idx| format!("family_{idx:02}_read")).collect();
    let patterns: Vec<_> = (0..64).map(|idx| format!("family_{idx:02}_*")).collect();
    for size in [0,8,32,64] {
        let glob = ToolPermissionsConfig { default: Allow, overrides: patterns.iter().take(size).map(|p| (p.clone(),Ask)).collect::<HashMap<_,_>>() };
        let mut exact = glob.clone();
        exact.overrides.insert("catalog_read".into(),Ask);
        bench(&format!("glob_rules={size} exact"),31,2000,|_| { black_box(exact.resolve(black_box("catalog_read"))); });
        bench(&format!("glob_rules={size} family_or_default"),31,2000,|idx| { black_box(glob.resolve(black_box(&names[idx%names.len()]))); });
        bench(&format!("glob_rules={size} three_layer_merge"),31,500,|_| { black_box(ToolPermissionsConfig::merge(&ToolPermissionsConfig::merge(black_box(&glob),black_box(&exact)),black_box(&glob))); });
    }
}

use tool_permissions::PermissionMatch;

fn precedence(action: PermissionAction) -> u8 {
    match action {
        Deny => 0,
        Ask => 1,
        Allow => 2,
    }
}

fn ordered_globs(policy: &ToolPermissionsConfig) -> Vec<PermissionMatch<'_>> {
    let mut rules: Vec<_> = policy.overrides.iter()
        .filter(|(pattern, _)| frontmatter::is_glob_pattern(pattern))
        .map(|(pattern, action)| PermissionMatch { pattern, action: *action, exact: false })
        .collect();
    rules.sort_unstable_by_key(|rule| (precedence(rule.action), rule.pattern));
    rules
}

struct OrderedGlobs<'a> {
    policy: &'a ToolPermissionsConfig,
    rules: Vec<(PermissionMatch<'a>, regex::Regex)>,
}

impl<'a> OrderedGlobs<'a> {
    fn new(policy: &'a ToolPermissionsConfig) -> Option<Self> {
        if policy.overrides.len() > 64 {
            return None;
        }
        let rules = ordered_globs(policy).into_iter()
            .map(|rule| approval::cached_glob_regex(rule.pattern).map(|pattern| (rule, pattern)))
            .collect::<Result<_, _>>().ok()?;
        Some(Self { policy, rules })
    }

    fn explain(&self, name: &str) -> Option<PermissionMatch<'a>> {
        exact(self.policy, name).or_else(|| self.rules.iter()
            .find_map(|(rule, pattern)| pattern.is_match(name).then_some(*rule)))
    }
}

struct RuleSet<'a> {
    policy: &'a ToolPermissionsConfig,
    rules: Vec<PermissionMatch<'a>>,
    set: regex::RegexSet,
}

impl<'a> RuleSet<'a> {
    fn new(policy: &'a ToolPermissionsConfig) -> Option<Self> {
        if policy.overrides.len() > 64 {
            return None;
        }
        let rules = ordered_globs(policy);
        let mut builder = regex::RegexSetBuilder::new(rules.iter()
            .map(|rule| approval::glob_to_regex_str(rule.pattern)));
        builder.size_limit(security::safe_regex::MAX_COMPILED_SIZE)
            .dfa_size_limit(security::safe_regex::MAX_COMPILED_SIZE);
        let set = builder.build().ok()?;
        Some(Self { policy, rules, set })
    }

    fn explain(&self, name: &str) -> Option<PermissionMatch<'a>> {
        exact(self.policy, name).or_else(|| self.set.matches(name).iter()
            .next().map(|index| self.rules[index]))
    }
}

fn exact<'a>(policy: &'a ToolPermissionsConfig, name: &str) -> Option<PermissionMatch<'a>> {
    policy.overrides.get_key_value(name).map(|(pattern, action)| {
        PermissionMatch { pattern, action: *action, exact: true }
    })
}

fn synthetic_parity() {
    let patterns = ["tool*", "*read", "tool_read", "tool_read?", "legacy/**", "**/legacy", "?ool**", "exact*entry"];
    let names = ["", "tool_read", "tool_read?", "tool_readX", "tool/other", "tool\nread", "legacy", "legacy/A/B", "x/legacy", "unmatched", "exact*entry"];
    let actions = [Allow, Ask, Deny];
    let mut cases = 0;
    for rotation in 0..24 {
        let policy = ToolPermissionsConfig { default: actions[rotation % 3], overrides: (0..patterns.len()).map(|i| {
            let pattern = patterns[(i + rotation) % patterns.len()].to_owned();
            let action = actions[(i * i + rotation * (i + 1)) % actions.len()];
            (pattern, action)
        }).collect() };
        let ordered = OrderedGlobs::new(&policy).unwrap();
        let set = RuleSet::new(&policy).unwrap();
        for name in names {
            let want = policy.explain(name);
            assert_eq!(ordered.explain(name), want, "ordered {name:?}");
            assert_eq!(set.explain(name), want, "set {name:?}");
            cases += 1;
        }
    }
    println!("synthetic full-match parity: {cases} per candidate");
}

fn fallback_parity() {
    let oversized_pattern = "?".repeat(32_768);
    assert!(approval::cached_glob_regex(&oversized_pattern).is_err());
    let invalid = policy(Allow, &[(oversized_pattern.as_str(), Deny), ("exact", Allow)]);
    let too_many = ToolPermissionsConfig {
        default: Ask,
        overrides: (0..65).map(|i| (format!("cap_{i}_*"), Deny)).collect(),
    };
    let configured = ToolPermissionsConfig::merge(
        &ToolPermissionsConfig::merge(
            &policy(Deny, &[("catalog_*", Allow)]),
            &policy(Ask, &[("catalog_*", Allow)]),
        ),
        &policy(Allow, &[]),
    );
    assert_eq!(configured.resolve("catalog_read"), Deny);
    for (policy, expects_fallback) in [
        (invalid, true),
        (too_many, true),
        (configured, false),
        (policy(Ask, &[]), false),
    ] {
        let ordered = OrderedGlobs::new(&policy);
        let set = RuleSet::new(&policy);
        assert_eq!(ordered.is_none(), expects_fallback);
        assert_eq!(set.is_none(), expects_fallback);
        for name in ["exact", "catalog_read", "cap_30_test", "missing"] {
            let expected = policy.explain(name);
            assert_eq!(ordered.as_ref().map_or_else(|| policy.explain(name), |m| m.explain(name)), expected);
            assert_eq!(set.as_ref().map_or_else(|| policy.explain(name), |m| m.explain(name)), expected);
        }
    }
    println!("parity with 16 default, composed and fallback cases per candidate");
}

fn first_use(candidate: &str, size: usize) {
    let policy = ToolPermissionsConfig {
        default: Allow,
        overrides: (0..size).map(|i| (format!("family_{i:02}_*"), [Ask, Deny, Allow][i % 3])).collect(),
    };
    let start = Instant::now();
    let result = match candidate {
        "legacy" => policy.explain(black_box("family_00_read")),
        "ordered" => OrderedGlobs::new(&policy).unwrap().explain(black_box("family_00_read")),
        "set" => RuleSet::new(&policy).unwrap().explain(black_box("family_00_read")),
        _ => panic!("unknown candidate"),
    };
    black_box(result);
    println!("{}", start.elapsed().as_nanos());
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [mode] if mode == "--baseline" => return baseline(),
        [mode, candidate, size] if mode == "--first" => return first_use(candidate, size.parse().unwrap()),
        _ => {}
    }
    synthetic_parity();
    fallback_parity();
    let names: Vec<_> = (0..64).map(|i| format!("family_{i:02}_read")).collect();
    let patterns: Vec<_> = (0..64).map(|i| format!("family_{i:02}_*")).collect();
    for size in [0, 1, 2, 8, 32, 64] {
        let policy = ToolPermissionsConfig { default: Allow, overrides: patterns.iter().take(size)
            .enumerate().map(|(i, pattern)| (pattern.clone(), [Ask, Deny, Allow][i % 3])).collect() };
        let ordered = OrderedGlobs::new(&policy).unwrap();
        let set = RuleSet::new(&policy).unwrap();
        for name in &names {
            assert_eq!(policy.explain(name), ordered.explain(name));
            assert_eq!(policy.explain(name), set.explain(name));
        }
        for mode in ["settled", "prep", "cold1", "cold2", "cold4", "cold8", "cold12", "cold32"] {
            let test = |label| format!("glob_rules={size} {mode} {label}");
            if mode == "settled" {
                bench(&test("legacy"), 31, 2000, |i| { black_box(policy.explain(black_box(&names[i % 64]))); });
                bench(&test("ordered"), 31, 2000, |i| { black_box(ordered.explain(black_box(&names[i % 64]))); });
                bench(&test("set"), 31, 2000, |i| { black_box(set.explain(black_box(&names[i % 64]))); });
                continue;
            }
            let lookups = match mode { "prep" => 0, "cold1" => 1, "cold2" => 2, "cold4" => 4, "cold8" => 8, "cold12" => 12, "cold32" => 32, _ => unreachable!() };
            bench(&test("legacy"), 31, 64, |start| {
                for i in 0..lookups { black_box(policy.explain(black_box(&names[(start + i) % 64]))); }
            });
            bench(&test("ordered"), 31, 64, |start| {
                let matcher = OrderedGlobs::new(black_box(&policy)).unwrap();
                for i in 0..lookups { black_box(matcher.explain(black_box(&names[(start + i) % 64]))); }
            });
            bench(&test("set"), 31, 64, |start| {
                let matcher = RuleSet::new(black_box(&policy)).unwrap();
                for i in 0..lookups { black_box(matcher.explain(black_box(&names[(start + i) % 64]))); }
            });
        }
    }
}

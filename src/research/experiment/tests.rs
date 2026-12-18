use super::*;
use serde_json::json;

fn plan() -> ExperimentPlan {
    ExperimentPlan {
        baseline: "printf '%s' '{ \"n\": 1 }'".into(),
        candidate: "printf '%s' '{\"n\":1}'".into(),
        cwd: std::env::current_dir().unwrap().to_str().unwrap().into(),
        inputs: vec!["n=1".into()],
        metric: "bytes".into(),
        direction: "lower".into(),
        repetitions: 2,
    }
}

fn bash(command: &str) -> Value {
    json!({"cmd": command, "working_dir": plan().cwd})
}

#[test]
fn confirmation_covers_all_plan_fields_and_defaults_to_one_pair() {
    let mut raw = serde_json::to_value(plan()).unwrap();
    raw.as_object_mut().unwrap().remove("repetitions");
    let default: ExperimentPlan = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(default.repetitions, 1);
    for (key, value) in [
        ("baseline", json!(" ")),
        ("candidate", json!(default.baseline)),
        ("metric", json!("\0")),
        ("direction", json!("either")),
        ("repetitions", json!(0)),
        ("repetitions", json!(6)),
        ("cwd", json!(".")),
        ("inputs", json!([" "])),
    ] {
        let mut changed = raw.clone();
        changed[key] = value;
        let invalid: ExperimentPlan = serde_json::from_value(changed).unwrap();
        assert!(invalid.validate().is_err(), "{key}");
        assert_ne!(default.detail(&[], "test"), invalid.detail(&[], "test"));
    }
    raw["arbitrary"] = json!(true);
    assert!(serde_json::from_value::<ExperimentPlan>(raw).is_err());
}

#[test]
fn permits_exec_requires_exact_prefix_and_directory() {
    let p = plan();
    let mut prior = vec![];
    for _ in 0..p.repetitions {
        assert!(permits_exec(&p, &p.candidate, &p.cwd, &prior).is_err());
        assert!(permits_exec(&p, &p.baseline, "elsewhere", &prior).is_err());
        assert!(permits_exec(&p, &format!("{} ", p.baseline), &p.cwd, &prior).is_err());
        permits_exec(&p, &p.baseline, &p.cwd, &prior).unwrap();
        prior.push(p.baseline.clone());
        permits_exec(&p, &p.candidate, &p.cwd, &prior).unwrap();
        prior.push(p.candidate.clone());
    }
    assert!(permits_exec(&p, &p.baseline, &p.cwd, &prior).is_err());
    assert!(permits_exec(&p, &p.candidate, &p.cwd, &["wrong".into()]).is_err());
}

#[test]
fn interrupted_measurement_is_not_reissued() {
    let p = plan();
    let mut prior = vec![];
    let mut budget = Budget::default();
    permits_exec(&p, &p.baseline, &p.cwd, &prior).unwrap();
    budget.reserve("bash", &bash(&p.baseline), 10).unwrap();
    prior.push(p.baseline.clone());
    let snapshot = serde_json::to_string(&(budget, prior)).unwrap();
    let (recovered, prior): (Budget, Vec<String>) = serde_json::from_str(&snapshot).unwrap();
    assert!(permits_exec(&p, &p.baseline, &p.cwd, &prior).is_err());
    assert_eq!(recovered.experiments, 1);
    assert_eq!(recovered.in_flight, 1);
}

fn rejected(budget: &mut Budget, tool: &str, args: &Value, time: i64) {
    let before = budget.clone();
    assert!(budget.reserve(tool, args, time).is_err());
    assert_eq!(budget, &before);
}

#[test]
fn rejected_calls_are_atomic_and_search_charges_distinct_queries() {
    let mut budget = Budget::default();
    for unsupported in ["shell", "exec", "code_exec", "automation", "unknown"] {
        rejected(&mut budget, unsupported, &bash("pwd"), 0);
    }
    for args in [
        json!({"cmd":""}),
        json!({"process_action":"list"}),
        json!({"cmd":"pwd","background":true}),
        json!({"cmd":"pwd","working_dir":42}),
        json!({"cmd":"pwd","working_dir":" "}),
        json!({"cmd":"pwd","allow_network":true}),
    ] {
        rejected(&mut budget, "bash", &args, 0);
    }
    for args in [
        json!({}),
        json!({"query":"a","queries":[1]}),
        json!({"queries":["a","b","c","d","e","f"]}),
    ] {
        rejected(&mut budget, "search", &args, 0);
    }
    rejected(&mut budget, "web_fetch", &json!({"url":" "}), 0);
    let args = json!({"query":" a ","queries":["a","b"," ","c"]});
    budget.reserve("search", &args, 10).unwrap();
    assert_eq!(budget.queries, 3);
    budget.settle();
    rejected(&mut budget, "search", &args, 9);
    budget.reserve("search", &args, 1_800_009).unwrap();
    budget.settle();
    rejected(&mut budget, "search", &args, 1_800_010);
}

#[test]
fn ceilings_survive_settlement_and_exhaustion() {
    let mut budget = Budget::default();
    for (tool, args, limit) in [
        ("search", json!({"query":"q"}), 20),
        ("web_fetch", json!({"url":"https://example.org"}), 40),
        ("bash", bash("pwd"), 10),
    ] {
        for _ in 0..limit {
            budget.reserve(tool, &args, 10).unwrap();
            budget.settle();
        }
        rejected(&mut budget, tool, &args, 10);
    }
    budget.settle();
    assert_eq!(
        (
            budget.queries,
            budget.fetches,
            budget.experiments,
            budget.in_flight
        ),
        (20, 40, 10, 0)
    );
}

#[test]
fn persisted_usage_rejects_unknown_history_and_oversized_batch_atomically() {
    let mut budget = Budget::default();
    let one = json!({"query":"q"});
    for _ in 0..19 {
        budget.reserve("search", &one, 1).unwrap();
        budget.settle();
    }
    rejected(&mut budget, "search", &json!({"queries":["a", "b"]}), 2);
    budget.reserve("search", &one, 2).unwrap();
    let mut saved = serde_json::to_value(budget).unwrap();
    saved.as_object_mut().unwrap().remove("started_ms");
    let mut recovered: Budget = serde_json::from_value(saved).unwrap();
    rejected(&mut recovered, "bash", &bash("pwd"), 3);
}

#[test]
fn concurrent_children_share_the_in_flight_limit() {
    let shared = std::sync::Mutex::new(Budget::default());
    std::thread::scope(|scope| {
        let calls: Vec<_> = (0..12)
            .map(|_| {
                scope.spawn(|| {
                    shared
                        .lock()
                        .unwrap()
                        .reserve("search", &json!({"query":"q"}), 0)
                })
            })
            .collect();
        let accepted = calls
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(Result::is_ok)
            .count();
        assert_eq!(accepted, 3);
    });
    let mut budget = shared.into_inner().unwrap();
    assert_eq!((budget.in_flight, budget.queries), (3, 3));
    budget.settle();
    budget.reserve("search", &json!({"query":"q"}), 1).unwrap();
    assert_eq!((budget.in_flight, budget.queries), (3, 4));
}

fn sample(plan: &ExperimentPlan, command: &str, value: f64) -> Sample {
    Sample {
        command: command.to_owned(),
        cwd: plan.cwd.clone(),
        inputs: vec!["observed-digest".into()],
        environment: environment(),
        elapsed_ms: 1,
        exit_code: Some(0),
        failure: None,
        simulated: false,
        value: Some(value),
        log_ref: "fixture.log".into(),
    }
}

fn receipt() -> Receipt {
    let p = plan();
    let mut receipt = Receipt::new(p.clone()).unwrap();
    receipt.versions = vec!["observed-digest".into()];
    for (command, value) in p.commands().zip([1., 0., 1., 3.]) {
        receipt.samples.push(sample(&p, command, value));
    }
    receipt
}

#[test]
fn declared_files_do_not_attest_every_shell_input() {
    let mut r = receipt();
    r.plan.baseline = "cat undeclared.data".into();
    r.plan.candidate = "head undeclared.data".into();
    for (sample, command) in r.samples.iter_mut().zip(r.plan.commands()) {
        sample.command = command.to_owned();
    }
    let result = serde_json::to_value(r.compare().unwrap()).unwrap();
    assert!(result.get("unverified").is_some(), "{result}");
}

#[test]
fn compare_uses_every_sample_without_assuming_input_isolation() {
    let mut r = receipt();
    assert_eq!(
        r.compare().unwrap(),
        Comparison::Unverified {
            baseline_mean: 1.,
            candidate_mean: 1.5
        }
    );
    r.plan.direction = "higher".into();
    assert_eq!(
        r.compare().unwrap(),
        Comparison::Unverified {
            baseline_mean: 1.,
            candidate_mean: 1.5
        }
    );
    r.samples[3].value = Some(2.);
    assert_eq!(
        r.compare().unwrap(),
        Comparison::Unverified {
            baseline_mean: 1.,
            candidate_mean: 1.
        }
    );
}

#[test]
fn incomplete_simulated_changed_or_failed_runs_never_win() {
    let mut missing = receipt();
    missing.samples.pop();
    assert!(missing.compare().is_err());
    let mut extra = receipt();
    extra.samples.push(extra.samples[0].clone());
    assert!(extra.compare().is_err());
    let changes: &[fn(&mut Sample)] = &[
        |s| s.simulated = true,
        |s| s.exit_code = Some(1),
        |s| s.exit_code = None,
        |s| s.failure = Some("timed out".into()),
        |s| s.value = None,
        |s| s.value = Some(f64::NAN),
        |s| s.value = Some(f64::INFINITY),
        |s| s.command.push(' '),
        |s| s.cwd.push(' '),
        |s| s.inputs.clear(),
        |s| s.environment = "other host".into(),
        |s| s.environment.clear(),
        |s| s.log_ref.clear(),
    ];
    for change in changes {
        let mut r = receipt();
        change(&mut r.samples[1]);
        assert!(r.compare().is_err(), "{r:?}");
    }
    let mut overflow = receipt();
    overflow.samples[0].value = Some(f64::MAX);
    overflow.samples[2].value = Some(f64::MAX);
    assert!(overflow.compare().is_err());
}

#[cfg(unix)]
#[test]
fn local_json_experiment_preserves_raw_output_and_exit_status() {
    let p = plan();
    let mut receipt = Receipt::new(p.clone()).unwrap();
    receipt.versions = vec!["observed-digest".into()];
    for command in p.commands() {
        let started = std::time::Instant::now();
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", command])
            .current_dir(&p.cwd)
            .env_clear()
            .output()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            json!({"n":1})
        );
        let mut measurement = sample(&p, command, output.stdout.len() as f64);
        measurement.elapsed_ms = started.elapsed().as_millis() as u64;
        measurement.environment = format!(
            "{}/{} /bin/sh, empty env",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        receipt.environment = measurement.environment.clone();
        measurement.exit_code = output.status.code();
        measurement.log_ref = format!(
            "data:application/json,{}",
            String::from_utf8(output.stdout).unwrap()
        );
        receipt.samples.push(measurement);
    }
    let serialized = serde_json::to_string(&receipt).unwrap();
    println!("{serialized}");
    let recovered: Receipt = serde_json::from_str(&serialized).unwrap();
    assert_eq!(
        recovered.compare().unwrap(),
        Comparison::Unverified {
            baseline_mean: 10.,
            candidate_mean: 7.
        }
    );
    assert_eq!(
        recovered
            .samples
            .iter()
            .map(|s| s.value.unwrap())
            .collect::<Vec<_>>(),
        vec![10., 7., 10., 7.]
    );
}

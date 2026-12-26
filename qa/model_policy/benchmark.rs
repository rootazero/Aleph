// Included inside the selected revision's failover tests, in a disposable worktree.
#[tokio::test]
async fn model_policy_measure() {
    use crate::providers::session_model_handle::{
        publish_selectable_models, selectable_models, SelectableModelsSnapshot,
    };
    let case = std::env::var("PROBE_CASE").unwrap();
    let n: usize = std::env::var("PROBE_COUNT").unwrap().parse().unwrap();
    let models: Vec<_> = (0..n).map(|i| format!("gpt-4o-mini-qa-{i:03}")).collect();
    let mut config = crate::Config::default();
    let mut provider = crate::ProviderConfig::test_config(&models[0]);
    provider.models = models.clone();
    config.providers.insert("qa".into(), provider);
    config.general.default_provider = Some("qa".into());
    let snapshot = |config: &crate::Config| {
        let names = std::collections::BTreeSet::from(["qa".to_owned()]);
        SelectableModelsSnapshot::from_config(config, names.clone(), &names, |_| true)
    };
    publish_selectable_models(snapshot(&config));
    let mut samples = Vec::new();
    let mut calls = 0;
    let mut errors = 0;
    for i in 0..110 {
        let (elapsed, requests, failed) = match case.as_str() {
            "success" | "exhausted" => {
                let fail = case == "exhausted";
                let mock = if fail {
                    ScriptProvider::err("qa", "HTTP 429 too many requests")
                } else {
                    ScriptProvider::ok("qa")
                };
                // Reset health between samples so cooling cannot bypass a request.
                let chain = build(
                    mock.clone(),
                    vec![("qa", models.iter().map(String::as_str).collect())],
                    vec![],
                );
                let messages = [UnifiedMessage::user("ping")];
                let start = Instant::now();
                let result = chain.process(RequestPayload::new(&messages)).await;
                let elapsed = start.elapsed();
                let count = mock.call_count();
                assert_eq!(result.is_err(), fail, "{:?}", result.as_ref().err());
                assert_eq!(count, if fail { n } else { 1 }, "{:?}", mock.models());
                assert_eq!(
                    mock.models().into_iter().flatten().collect::<Vec<_>>(),
                    models[..count]
                );
                (elapsed, count, result.is_err())
            }
            "catalog" => {
                let start = Instant::now();
                let choices = selectable_models().unwrap().choices();
                let elapsed = start.elapsed();
                assert_eq!(
                    choices.iter().map(|c| &c.model).collect::<Vec<_>>(),
                    models.iter().collect::<Vec<_>>()
                );
                (elapsed, 0, false)
            }
            "refresh" => {
                let last = format!("gpt-4o-mini-rev-{i:03}");
                config.providers.get_mut("qa").unwrap().models[n - 1] = last.clone();
                let start = Instant::now();
                publish_selectable_models(snapshot(&config));
                let elapsed = start.elapsed();
                let choices = selectable_models().unwrap().choices();
                assert_eq!(choices.len(), n);
                assert!(choices.iter().any(|c| c.model == last));
                (elapsed, 0, false)
            }
            _ => panic!("unknown case"),
        };
        if i >= 10 {
            samples.push(elapsed.as_nanos());
            calls += requests;
            errors += usize::from(failed);
        }
    }
    samples.sort_unstable();
    println!(
        "MEASURE {}",
        serde_json::json!({"p50_ns":samples[49],"p95_ns":samples[94],"requests":calls,"errors":errors})
    );
}

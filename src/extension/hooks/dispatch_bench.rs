//! Reproducible in-process benchmark for Hook dispatch and publication.

use std::future::Future;
use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

use super::{HookContext, HookExecutor, HookInput, HookRegistry};
use crate::extension::types::{HookAction, HookConfig, HookEvent, HookKind, HookPriority};
use crate::extension::visibility::ScopeKey;
use crate::routing::session_key::SessionKey;

const EVENT: HookEvent = HookEvent::BeforeToolCall;
const SAMPLES: usize = 12;

async fn measure<F, T>(case: &str, lane: &str, iterations: usize, mut run: impl FnMut() -> F)
where
    F: Future<Output = T>,
{
    for _ in 0..iterations {
        black_box(run().await);
    }
    for _ in 0..SAMPLES {
        let start = Instant::now();
        for _ in 0..iterations {
            black_box(run().await);
        }
        let ns = start.elapsed().as_nanos() as f64 / iterations as f64;
        println!("hook_sample,{case},{lane},{ns:.3}");
    }
}

fn config(index: usize, event: HookEvent, kind: HookKind) -> HookConfig {
    HookConfig {
        event,
        kind,
        priority: [HookPriority::Low, HookPriority::High, HookPriority::Normal][index % 3],
        matcher: (index % 2 == 0).then(|| "Read".to_owned()),
        actions: vec![HookAction::Prompt {
            prompt: "hook-probe-context".to_owned(),
        }],
        plugin_name: format!("probe:{index}"),
        plugin_root: PathBuf::from("."),
        handler: None,
        timeout_secs: None,
        declared_event: None,
        scope_key: ScopeKey::Global,
    }
}

#[tokio::test]
#[ignore = "run with scripts/bench-hook-runtime.py"]
async fn benchmark_hook_dispatch() {
    let context = HookContext::new("hook-probe").with_tool_name("Read");
    let session = SessionKey::main("hook-probe");
    for size in [0, 1, 16, 128, 1024] {
        for layout in ["sparse", "mixed", "dense"] {
            if size == 0 && layout != "sparse" {
                continue;
            }
            let case = format!("{layout}-{size}");
            let hooks: Vec<_> = (0..size)
                .map(|index| {
                    let selected = layout == "dense" || (layout == "mixed" && index % 8 < 2);
                    let event = if selected {
                        EVENT
                    } else {
                        HookEvent::Notification
                    };
                    let kind = if selected && index % 2 == 0 {
                        HookKind::Interceptor
                    } else {
                        HookKind::Observer
                    };
                    config(index, event, kind)
                })
                .collect();
            let executor = HookExecutor::new(hooks.clone());
            let expected = hooks
                .iter()
                .filter(|hook| hook.event == EVENT && hook.kind == HookKind::Interceptor)
                .count();
            let iterations = if size >= 128 { 64 } else { 512 };
            let (_, checked) = executor
                .execute_interceptors(EVENT, context.clone())
                .await
                .unwrap();
            assert_eq!(checked.hooks_executed, expected);
            assert_eq!(
                checked.additional_contexts,
                vec!["hook-probe-context"; expected]
            );
            measure(&case, "snapshot_memo", iterations, || async {
                black_box(&executor)
                    .clone()
                    .with_session_memo_sink(session.clone(), "hook_probe")
            })
            .await;
            measure(&case, "presence", iterations, || async {
                black_box(&executor).has_hooks_for(black_box(EVENT))
            })
            .await;
            measure(&case, "interceptor", iterations, || async {
                executor
                    .execute_interceptors(black_box(EVENT), context.clone())
                    .await
                    .unwrap()
            })
            .await;
            measure(&case, "observer", iterations, || async {
                executor.execute_observers(black_box(EVENT), &context).await;
            })
            .await;
            measure(&case, "construction", 8, || async {
                HookExecutor::new(black_box(&hooks).clone())
            })
            .await;
            let registry = HookRegistry::new(HookExecutor::empty());
            let inputs: Vec<_> = hooks
                .into_iter()
                .enumerate()
                .map(|(index, hook)| {
                    let path = PathBuf::from(format!("probe-{index}/hooks.json"));
                    HookInput::user(hook, &path, &ScopeKey::Global)
                })
                .collect();
            registry.replace_users(inputs.clone()).await.unwrap();
            assert_eq!(registry.read().await.hook_count(), size);
            measure(&case, "publication", 8, || async {
                registry
                    .replace_users(black_box(&inputs).clone())
                    .await
                    .unwrap();
            })
            .await;
        }
    }

    let mut hook = config(0, EVENT, HookKind::Interceptor);
    hook.actions = vec![HookAction::Command {
        command: "printf 'context: command-control\\n'".to_owned(),
    }];
    let executor = HookExecutor::new(vec![hook]);
    let run = || async {
        let (_, result) = executor
            .execute_interceptors(EVENT, context.clone())
            .await
            .unwrap();
        assert_eq!(result.additional_contexts, ["command-control"]);
        result.hooks_executed
    };
    measure("command-1", "command_io", 1, run).await;
}

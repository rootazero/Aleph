use aleph_protocol::plan::PlanSnapshot;
use std::{collections::BTreeMap, hint::black_box, time::Instant};

fn sample<T>(phase: &str, iterations: u128, mut operation: impl FnMut() -> T) -> (&str, u128) {
    black_box(operation());
    let start = Instant::now();
    for _ in 0..iterations {
        black_box(operation());
    }
    (phase, start.elapsed().as_nanos().div_ceil(iterations))
}

#[test]
fn measure_session_plan_rows() {
    let input = std::fs::File::open(std::env::var_os("PLAN_INPUT").unwrap()).unwrap();
    let plans: BTreeMap<String, PlanSnapshot> = serde_json::from_reader(input).unwrap();
    let trials: usize = std::env::var("PLAN_TRIALS").unwrap().parse().unwrap();
    for (case, plan) in &plans {
        #[cfg(probe_baseline)]
        let (indices, measure) = {
            let window = super::row_window(plan);
            let indices = (window.start..window.end).collect::<Vec<_>>();
            assert_eq!(indices.len(), plan.items.len().min(8));
            (indices, || {
                [sample("collapsed_selection", 4096, || {
                    super::row_window(black_box(plan))
                })]
            })
        };
        #[cfg(probe_candidate)]
        let rows = shared_ui_logic::session_plan::PlanRows::new(plan);
        #[cfg(probe_candidate)]
        let (indices, measure) = {
            use shared_ui_logic::session_plan::PlanRows;
            let indices = rows.visible(false).to_vec();
            let expected = (0..plan.items.len()).collect::<Vec<_>>();
            assert_eq!(rows.visible(true), expected);
            let current = plan
                .items
                .iter()
                .position(|item| item.status == aleph_protocol::plan::PlanItemStatus::InProgress);
            assert_eq!(indices, current.as_slice());
            (indices, || {
                [
                    sample("collapsed_selection", 4096, || {
                        black_box(&rows).visible(black_box(false))
                    }),
                    sample("build_rows", 64, || PlanRows::new(black_box(plan))),
                    sample("build_and_select", 64, || {
                        let fresh = PlanRows::new(black_box(plan));
                        black_box(fresh.visible(black_box(false)));
                    }),
                ]
            })
        };
        println!("\nPLAN_INDICES {case} {indices:?}");
        for trial in 0..trials {
            for (phase, ns) in measure() {
                println!("PLAN_SAMPLE {case} {phase} {trial} {ns}");
            }
        }
    }
}

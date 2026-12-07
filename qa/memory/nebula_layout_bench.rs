//! Run with `rustc --edition=2021 -O qa/memory/nebula_layout_bench.rs -o /tmp/nebula-layout-bench`.

use std::{hint::black_box, time::Instant};

#[path = "../../shared/ui_logic/src/nebula/fnv1a.rs"]
mod fnv1a;
#[path = "../../shared/ui_logic/src/nebula/layout.rs"]
mod layout;
#[path = "../../shared/ui_logic/src/nebula/vec3.rs"]
mod vec3;

use fnv1a::fnv1a_32;
use layout::ForceLayout;
use vec3::Vec3;

fn main() {
    const SAMPLES: usize = 100;
    const WARMUP: usize = 24;
    for nodes in [100_u32, 500] {
        let ids: Vec<_> = (0..nodes).map(|id| format!("note-{id:03}")).collect();
        let edges: Vec<_> = (0..nodes)
            .flat_map(|node| (1..=6).map(move |offset| (node, (node + offset) % nodes)))
            .collect();
        let communities: Vec<_> = (0..nodes).map(|node| Some(node / 100)).collect();
        let mut samples = Vec::with_capacity(SAMPLES);
        for iteration in 0..WARMUP + SAMPLES {
            let start = Instant::now();
            let mut layout = ForceLayout::new(ids.len(), &edges, &communities);
            let mut points = layout.seed(&ids);
            for _ in 0..8 {
                layout.step(&mut points);
            }
            black_box(points);
            if iteration >= WARMUP {
                samples.push(start.elapsed().as_secs_f64() * 1_000.0);
            }
        }
        samples.sort_by(f64::total_cmp);
        println!(
            "{nodes} nodes, {} edges, {WARMUP} warm-up, {SAMPLES} samples, P50 {:.6} ms, P95 {:.6} ms",
            edges.len(), samples[49], samples[94],
        );
    }
}

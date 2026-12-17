use super::{fixture, variants, Ids, SHAPES, VARIANTS};
use std::{env, fs, process::Command, time::Instant};

const SIZES: [usize; 3] = [32, 256, 2048];
const WARMUPS: usize = 5;
const SAMPLES: usize = 30;
const PEAK_CASE: &str = "RESEARCH_INVALIDATION_PEAK_CASE";

// Each process gets just one fixture and algorithm. VmHWM includes inputs, output,
// test harness, allocator and SQLite native memory. Never sum across variants.
fn peak_rss(shape: usize, size: usize, variant: usize) -> usize {
    let output = Command::new(env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "bench::research_invalidation_bench",
            "--nocapture",
        ])
        .env(PEAK_CASE, format!("{shape} {size} {variant}"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    String::from_utf8(output.stdout)
        .unwrap()
        .split_once("VmHWM:")
        .unwrap()
        .1
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
#[ignore = "standalone Linux benchmark"]
fn research_invalidation_bench() {
    if let Ok(case) = env::var(PEAK_CASE) {
        let params: Vec<usize> = case
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect();
        let (edges, changed) = fixture(SHAPES[params[0]], params[1]);
        let result = VARIANTS[params[2]].1(&edges, &changed).unwrap();
        let status = fs::read_to_string("/proc/self/status").unwrap();
        println!(
            "{}",
            status.lines().find(|s| s.starts_with("VmHWM:")).unwrap()
        );
        std::hint::black_box(result);
        return;
    }
    println!("shape,n,variant,p50_ns,p95_ns,peak_rss_kib,stale_ids,index_edges,sql_row_writes,samples_ns");
    for (shape_id, shape) in SHAPES.iter().enumerate() {
        for n in SIZES {
            let (edges, changed) = fixture(shape, n);
            let expected = variants::rescan(&edges, &changed).unwrap();
            let edge_count = edges.values().map(Vec::len).sum::<usize>();
            let internal = edges
                .values()
                .flatten()
                .filter(|d| edges.contains_key(*d))
                .count();
            let index = variants::Index::build(&edges).unwrap();
            let sql = variants::Sql::build(&edges).unwrap();
            assert_eq!(index.entries(), edge_count);
            assert_eq!(sql.writes(), edge_count as u64);
            let mut samples = vec![vec![]; VARIANTS.len() + 2];
            let mut first_writes = 0;
            let mut repeat_writes = 0;
            for round in 0..WARMUPS + SAMPLES {
                // Rotate the five complete operations. Report prebuilt lookups separately.
                let before = sql.writes();
                for slot in 0..samples.len() {
                    let i = if slot < VARIANTS.len() {
                        (round + slot) % VARIANTS.len()
                    } else {
                        slot
                    };
                    let start = Instant::now();
                    let result: Ids = match i {
                        5 => index.lookup(&changed),
                        6 => sql.lookup(&changed),
                        _ => VARIANTS[i].1(&edges, &changed).unwrap(),
                    };
                    let ns = start.elapsed().as_nanos();
                    assert_eq!(result, expected, "{shape} {n} variant {i}");
                    if round >= WARMUPS {
                        samples[i].push(ns);
                    }
                }
                if round == 0 {
                    first_writes = sql.writes();
                } else {
                    repeat_writes = sql.writes() - before;
                }
            }
            for (i, values) in samples.iter().enumerate() {
                let mut sorted = values.clone();
                sorted.sort_unstable();
                let percentile = |p: usize| sorted[(p * SAMPLES).div_ceil(100) - 1];
                let (name, rss) = match i {
                    5 => ("maintained_lookup", String::new()),
                    6 => ("sqlite_lookup", String::new()),
                    _ => (VARIANTS[i].0, peak_rss(shape_id, n, i).to_string()),
                };
                // Logical reverse edges populated, and SQL rows inserted or deleted.
                let index_edges = match name {
                    "transient" => internal,
                    "maintained" | "sqlite" => edge_count,
                    _ => 0,
                };
                let writes = match name {
                    "sqlite" => first_writes,
                    "sqlite_lookup" => repeat_writes,
                    _ => 0,
                };
                let raw = values
                    .iter()
                    .map(u128::to_string)
                    .collect::<Vec<_>>()
                    .join(" ");
                println!(
                    "{shape},{n},{name},{},{},{rss},{},{index_edges},{writes},{raw}",
                    percentile(50),
                    percentile(95),
                    expected.len()
                );
            }
        }
    }
}

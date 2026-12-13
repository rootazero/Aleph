//! Compare serial construction with a private two-worker pool. No requests are sent.
use rayon::prelude::*;
use std::time::{Duration, Instant};

fn make(_: usize) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

fn peak_kib() -> usize {
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

fn main() {
    let workers: usize = std::env::args().nth(1).unwrap().parse().unwrap();
    let pool = (workers > 1).then(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .unwrap()
    });
    let base = peak_kib();
    for i in 0..35 {
        let start = Instant::now();
        let clients: Vec<_> = match &pool {
            Some(p) => p.install(|| (0..100).into_par_iter().map(make).collect()),
            None => (0..100).map(make).collect(),
        };
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(clients.len(), 100);
        let hwm = peak_kib();
        let drop_start = Instant::now();
        drop(clients);
        let drop_ns = drop_start.elapsed().as_nanos();
        println!("{workers},{i},{elapsed},{base},{hwm},{drop_ns}");
    }
}

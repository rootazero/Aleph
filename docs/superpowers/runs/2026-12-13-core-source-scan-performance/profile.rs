use source_scan::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

static TIMES: Mutex<BTreeMap<&str, (u64, u128)>> = Mutex::new(BTreeMap::new());
static READS: Mutex<BTreeMap<PathBuf, (usize, usize, usize)>> = Mutex::new(BTreeMap::new());
struct Clock(&'static str, Instant);
impl Drop for Clock {
    fn drop(&mut self) {
        let elapsed = self.1.elapsed().as_nanos();
        let mut map = TIMES.lock().unwrap();
        let row = map.entry(self.0).or_default();
        row.0 += 1;
        row.1 += elapsed;
    }
}
fn read(path: impl AsRef<Path>, kind: &'static str) -> std::io::Result<String> {
    let clock = Clock(kind, Instant::now());
    let text = std::fs::read_to_string(&path);
    drop(clock);
    let mut reads = READS.lock().unwrap();
    let row = reads.entry(path.as_ref().to_path_buf()).or_default();
    row.0 += 1;
    if let Ok(s) = &text {
        row.1 += 1;
        row.2 += s.len();
    }
    text
}
fn measure<T: Clone + std::fmt::Debug>(name: &str, scan: impl Fn() -> T) {
    let t = Instant::now();
    let value = scan();
    let elapsed = t.elapsed().as_nanos();
    let t = Instant::now();
    for _ in 0..50 {
        std::hint::black_box(value.clone());
    }
    let copy = t.elapsed().as_nanos() / 50;
    let reads = std::mem::take(&mut *READS.lock().unwrap());
    let times = std::mem::take(&mut *TIMES.lock().unwrap());
    let calls: usize = reads.values().map(|v| v.0).sum();
    let ok: usize = reads.values().map(|v| v.1).sum();
    let bytes: usize = reads.values().map(|v| v.2).sum();
    let unique = reads.values().filter(|v| v.1 > 0).count();
    println!("{name} total_ns={elapsed} copy_ns={copy} calls={calls} reads={ok} bytes={bytes} unique={unique} {times:?}");
    if name != "provider" {
        let t = Instant::now();
        let other = scan();
        println!("{name} second_ns={}", t.elapsed().as_nanos());
        assert_eq!(format!("{value:?}"), format!("{other:?}"));
        READS.lock().unwrap().clear();
        TIMES.lock().unwrap().clear();
    }
}
fn main() {
    if std::env::args().nth(1).as_deref() == Some("core") {
        measure("rpc", method_census::tests::sweep_rpc_methods);
        measure("events", source_census::all_topic_producers);
        return;
    }
    measure("provider", || {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut batch = Batch::default();
        rust_sources_under_root(root, Path::new("src"))
            .unwrap()
            .into_iter()
            .map(|(rel, text)| {
                let code = code_text(&batch.production_text(&root.join(&rel), &text));
                (rel, code)
            })
            .collect::<Vec<_>>()
    });
}

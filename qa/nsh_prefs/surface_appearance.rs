//! CPU microbenchmarks for the shared Rust appearance paths. No application host.
use serde_json::{json, Value};
use shared_ui_logic::prefs::{
    appearance::{theme_tokens, Backdrop, DarkAltitude, FontScale},
    restore, set_appearance,
};
use std::hint::black_box;
use std::time::{Duration, Instant};

const STORED: &str = r#"{"version":1,"appearance":{"scheme":"dark","dark":"andromeda","fontScale":"cozy"},"workspaceWidth":420,"typingSpeed":85}"#;

fn sample<T>(warmup: usize, count: usize, mut op: impl FnMut(usize) -> T) -> Vec<u64> {
    for i in 0..warmup {
        black_box(op(i));
    }
    (warmup..warmup + count)
        .map(|i| {
            let start = Instant::now();
            black_box(op(i));
            start.elapsed().as_nanos() as u64
        })
        .collect()
}

fn active(warmup: usize, count: usize) -> Value {
    let restored = restore(Some(STORED));
    assert!(restored.repair.is_none());
    let prefs = restored.prefs;
    assert_eq!(prefs.appearance.dark, DarkAltitude::Andromeda);
    assert_eq!(prefs.appearance.font_scale, FontScale::Cozy);
    let mut theme = prefs.clone();
    let mut size = prefs.clone();
    let mut repeated = prefs.clone();
    let mut ns = json!({});
    ns["restore"] = json!(sample(warmup, count, |_| restore(Some(black_box(STORED)))));
    ns["theme"] = json!(sample(warmup, count, |i| {
        let value = black_box(["pleiades", "andromeda"][i % 2]);
        assert!(set_appearance(&mut theme, "dark", value));
        theme_tokens(&theme.appearance, Backdrop::Blurred)
    }));
    ns["size"] = json!(sample(warmup, count, |i| {
        let value = black_box(["large", "cozy"][i % 2]);
        assert!(set_appearance(&mut size, "fontScale", value));
        size.appearance.font_scale.factor()
    }));
    // Like the Panel setter, serialize after any accepted edit, including a repeat.
    ns["noop"] = json!(sample(warmup, count, |_| {
        assert!(set_appearance(
            &mut repeated,
            "fontScale",
            black_box("cozy")
        ));
        repeated.to_json()
    }));
    assert_eq!(repeated, prefs);
    #[cfg(feature = "parser")]
    {
        use shared_ui_logic::prefs::config::{parse_config, ConfigCommand};
        const INPUT: &str = "/config font desktop size 16";
        assert!(matches!(
            parse_config(INPUT),
            Some(Ok(ConfigCommand::Edit { .. }))
        ));
        ns["parse_config"] = json!(sample(warmup, count, |_| parse_config(black_box(INPUT))));
    }
    #[cfg(feature = "watch")]
    {
        use shared_ui_logic::prefs::{
            config::{Edit, Surface, TextSize},
            store::{AppearanceStore, Change},
        };
        let store = AppearanceStore::local().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let _watch = store
            .watch(Surface::Desktop, move |target| {
                let _ = tx.send(target);
            })
            .unwrap();
        ns["persist_notify_read"] = json!(sample(warmup, count, |i| {
            let points = 16 + (i % 2) as u8;
            let expected = store
                .update(
                    Surface::Desktop,
                    Change::Edit(Edit::Size(TextSize::Points(points))),
                    || true,
                )
                .unwrap();
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(3)).unwrap(),
                Surface::Desktop
            );
            let observed = store.read(Surface::Desktop).unwrap();
            assert_eq!(observed.revision, expected.revision);
            assert_eq!(observed.points(), Some(points));
        }));
    }
    json!({"ns": ns})
}

fn usage() -> libc::rusage {
    let mut usage = std::mem::MaybeUninit::uninit();
    // SAFETY: getrusage initializes the entire output on success.
    unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        usage.assume_init()
    }
}

fn cpu_us() -> i64 {
    let u = usage();
    [u.ru_utime, u.ru_stime]
        .iter()
        .map(|t| t.tv_sec as i64 * 1_000_000 + t.tv_usec as i64)
        .sum()
}

#[cfg(target_os = "linux")]
fn peak_rss_bytes() -> u64 {
    // VmHWM starts at exec, avoiding the Python parent's pre-exec high water mark.
    std::fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap()
        * 1024
}

#[cfg(target_os = "macos")]
fn peak_rss_bytes() -> u64 {
    usage().ru_maxrss as u64
}

fn idle(seconds: u64) -> Value {
    #[cfg(feature = "watch")]
    let _subscription = {
        use shared_ui_logic::prefs::{config::Surface, store::AppearanceStore};
        let root = std::env::var_os("ALEPH_HOME").unwrap();
        AppearanceStore::new(root.into())
            .watch(Surface::Desktop, |_| {})
            .unwrap()
    };
    std::thread::sleep(Duration::from_millis(200));
    let start = Instant::now();
    let before = cpu_us();
    std::thread::sleep(Duration::from_secs(seconds));
    let cpu = cpu_us() - before;
    json!({"cpu_us": cpu, "wall_us": start.elapsed().as_micros(),
           "listener": if cfg!(feature = "watch") { "AppearanceStore Desktop" } else { "none" }})
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let mut report = match args[1].as_str() {
        "active" => active(args[2].parse().unwrap(), args[3].parse().unwrap()),
        "idle" => idle(args[2].parse().unwrap()),
        _ => panic!("expected active or idle"),
    };
    report["peak_rss_bytes"] = json!(peak_rss_bytes());
    println!("{report}");
}

mod sync_primitives {
    pub use std::sync::{Arc, Mutex};
}
#[path = "../../../src/builtin_tools/file_ops/read_cache.rs"]
mod cache;
use sha2::{Digest, Sha256};
use std::{
    hint::black_box,
    time::{Instant, SystemTime},
};
fn main() {
    for len in [1024usize, 131072, 1048576, 104857600] {
        let bytes = vec![55u8; len];
        let now = SystemTime::now();
        let count = (4194304 / len).clamp(1, 5000);
        let caches = [cache::ReadCache::default(), cache::ReadCache::default()];
        for i in 0..33 {
            for k in [i % 2, 1 - i % 2] {
                let t = Instant::now();
                for _ in 0..count {
                    let first: [u8; 32] = Sha256::digest(black_box(&bytes)).into();
                    black_box(first);
                    let digest = if k == 0 {
                        Sha256::digest(black_box(&bytes)).into()
                    } else {
                        first
                    };
                    black_box(caches[k].observe(
                        Some("session".into()),
                        "/fixture",
                        None,
                        None,
                        Some((now, digest)),
                    ));
                }
                if i >= 3 {
                    println!("{len} {i} {k} {}", t.elapsed().as_nanos() / count as u128);
                }
            }
        }
    }
}

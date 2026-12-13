use ring::digest::{Context, SHA256};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufRead, BufReader},
    time::Instant,
};
fn digest(path: &str, fast: bool) -> [u8; 32] {
    let mut bytes = BufReader::new(File::open(path).unwrap());
    let mut a = Sha256::new();
    let mut b = Context::new(&SHA256);
    loop {
        let chunk = bytes.fill_buf().unwrap();
        if chunk.is_empty() {
            break;
        }
        if fast {
            b.update(chunk)
        } else {
            a.update(chunk)
        }
        let n = chunk.len();
        bytes.consume(n);
    }
    if fast {
        b.finish().as_ref().try_into().unwrap()
    } else {
        a.finalize().into()
    }
}
fn main() {
    let p = std::env::args().nth(1).unwrap();
    let reference = digest(&p, false);
    for round in 0..35 {
        for fast in [round % 2 == 0, round % 2 == 1] {
            let start = Instant::now();
            let d = digest(&p, fast);
            let ns = start.elapsed().as_nanos();
            assert_eq!(d, reference);
            if round >= 5 {
                println!("{round},{fast},{ns}");
            }
        }
    }
}

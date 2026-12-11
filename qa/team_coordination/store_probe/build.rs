fn main() {
    let root = std::path::PathBuf::from(std::env::var_os("ALEPH_PROBE_SOURCE").unwrap());
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    println!("cargo:rerun-if-env-changed=ALEPH_PROBE_SOURCE");
    println!(
        "cargo:rerun-if-changed={}",
        root.join("src/tasks/coordination").display()
    );
    std::fs::write(
        output.join("sources.rs"),
        format!(
        "pub mod tasks {{ #[path = {:?}] pub mod coordination; }}\n#[path = {:?}] pub mod error;",
        root.join("src/tasks/coordination/mod.rs"),
        root.join("crates/aleph-slot-api/src/error.rs")
    ),
    )
    .unwrap();
}

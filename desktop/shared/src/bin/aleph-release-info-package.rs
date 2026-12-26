//! Standalone package reporting the release it was built with.
fn main() {
    let app: serde_json::Value = serde_json::from_str(include_str!("../../../nsh-shell/nsh.json"))
        .expect("packaged metadata");
    println!(
        "Aleph {} ({}/{})",
        app["version"].as_str().expect("release version"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
}

use std::process::{exit, Command};
fn main() {
    let mut argv = std::env::args_os().skip(1);
    let mut cmd = Command::new(argv.next().unwrap());
    let args: Vec<_> = argv.collect();
    cmd.args(&args);
    if args
        .windows(2)
        .any(|v| v[0] == "--crate-name" && v[1] == "alephcore")
        && args.iter().any(|v| v == "--test")
    {
        eprintln!("m3: limiting alephcore test compiler parallelism to one");
        cmd.env("RUSTC_BOOTSTRAP", "alephcore").args([
            "-Zunstable-options",
            "--jobs-frontend=1",
            "--jobs-backend=1",
            "-Zfewer-names=yes",
            "-Ccodegen-units=512",
        ]);
    }
    exit(cmd.status().unwrap().code().unwrap_or(1));
}

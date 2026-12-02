// Build script for Aleph Core
//
// When control-plane feature is enabled:
// - Watches dist/ so rust-embed re-embeds when WASM assets change
// - Falls back to trunk build if dist/ is missing (for `cargo run` without justfile)

// `clippy::panic` — which the security workflow raises to deny via `-D warnings`
// — exists to keep panics out of code that RUNS IN PRODUCTION. A build script is
// not that code: it never ships, it executes only on the machine doing the
// build, and `panic!` is the one way it can report failure to cargo with a
// source location attached (see the staging copy below, whose whole point is to
// fail here, named, instead of handing the linker a path to nothing). The allow
// is file-scoped on purpose: every target under `src/` keeps the lint.
#![allow(clippy::panic)]

fn write_official_skills_index() -> std::io::Result<()> {
    use aleph_skills_parser::manifest::parse_skill_content_from;
    use aleph_skills_provider_ipc::domain::SkillSource;
    use std::io::{ErrorKind, Write};
    use std::path::{Path, PathBuf};

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is set by cargo"));
    let mut index = std::fs::File::create(out_dir.join("official_skills_index.rs"))?;
    writeln!(index, "&[")?;
    let mut directories = match std::fs::read_dir(Path::new("skills")) {
        Ok(entries) => entries.collect::<std::io::Result<Vec<_>>>()?,
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    directories.sort_unstable_by_key(std::fs::DirEntry::file_name);
    for directory in directories {
        if !directory.file_type()?.is_dir() {
            continue;
        }
        let name = directory.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let path = directory.path().join("SKILL.md");
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) if error.kind() == ErrorKind::InvalidData => {
                println!("cargo:warning=Skipping non-UTF-8 bundled Skills manifest {name:?}");
                continue;
            }
            Err(error) => return Err(error),
        };
        match parse_skill_content_from(&content, SkillSource::Bundled, &path.display()) {
            Ok(manifest) => writeln!(
                index,
                "    ({name:?}, {:?}, {:?}, {:?}),",
                manifest.id().as_str(),
                manifest.name(),
                manifest.description(),
            )?,
            Err(error) => println!(
                "cargo:warning=Skipping invalid bundled Skills manifest {name:?}: {error:?}"
            ),
        }
    }
    writeln!(index, "]")
}

fn main() {
    // Read version from VERSION file (single source of truth)
    // This overrides CARGO_PKG_VERSION so all code uses the same version
    println!("cargo:rerun-if-changed=VERSION");
    // Re-embed bundled skills/plugins (include_dir!) when their submodule
    // checkouts change — without this, edits land only after a clean build.
    println!("cargo:rerun-if-changed=skills");
    write_official_skills_index().expect("write bundled Skills metadata index");
    println!("cargo:rerun-if-changed=plugins");
    // The Panel UI (interfaces/webchat/dist) is embedded UNCONDITIONALLY via
    // rust_embed (src/gateway/control_plane/assets.rs compiles regardless of the
    // `control-plane` feature). rust_embed emits no rerun-if-changed for its
    // folder, so without this an incremental `cargo build` after `just wasm`
    // reuses the cached embed and serves a STALE panel. This MUST stay outside
    // the `control-plane` cfg block below: production server builds (`just
    // build`) don't enable that feature, so a gated trigger never fires and the
    // panel never re-embeds.
    println!("cargo:rerun-if-changed=interfaces/webchat/dist");
    #[cfg(feature = "bundled-web-panel")]
    println!("cargo:rerun-if-changed=target/nsh-web-panel");
    // `#[derive(RustEmbed)]` is a hard compile-time error when its `folder`
    // does not exist, and `dist/` holds only generated artifacts — so a fresh
    // clone (or anyone who `rm -rf`s it) cannot build alephcore at all. That
    // requirement used to be carried by a tracked `dist/.gitkeep`, i.e. by a
    // file whose only purpose lived in a .gitignore comment; it was read as
    // vestigial and deleted, and main stopped compiling. Build scripts run
    // before the crate they belong to, so creating the directory here makes
    // the requirement self-satisfying instead of a convention someone has to
    // know about.
    let _ = std::fs::create_dir_all("interfaces/webchat/dist");
    if let Ok(entries) = std::fs::read_dir("interfaces/webchat/dist") {
        for entry in entries.flatten() {
            println!("cargo:rerun-if-changed={}", entry.path().display());
        }
    }
    if let Ok(version) = std::fs::read_to_string("VERSION") {
        let version = version.trim();
        println!("cargo:rustc-env=ALEPH_VERSION={version}");
    } else {
        // Fallback to Cargo.toml version
        println!(
            "cargo:rustc-env=ALEPH_VERSION={}",
            env!("CARGO_PKG_VERSION")
        );
    }

    // macOS: embed an Info.plist into the `aleph-server` binary so the detached
    // daemon gets a STABLE, grantable Local Network Privacy identity. The
    // desktop shell launches it with `--daemon` (double-fork + setsid), which
    // severs the shell's TCC "responsible process" chain — the daemon then
    // becomes its own Local Network subject. Without a CFBundleIdentifier it is
    // ad-hoc/linker-signed under a per-build-random id that never appears in
    // System Settings → Privacy & Security → Local Network, so its requests to
    // LAN hosts (self-hosted SearXNG / Firecrawl, …) are silently blocked.
    // Embedded at link time so the codesign step (Tauri/packaging) covers — and
    // adopts the identifier from — this section. See src/bin/aleph-server/Info.plist.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let manifest_dir =
            std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo");
        let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR is set by cargo");
        let source = std::path::Path::new(&manifest_dir).join("src/bin/aleph-server/Info.plist");
        // The link-arg is CACHED: cargo records this line in
        // `target/<profile>/build/alephcore-<hash>/output` and replays it on every
        // later build whose fingerprint is fresh — i.e. on every build where THIS
        // SCRIPT DOES NOT RUN. So the path we emit must not be allowed to outlive
        // what it names, and no `exists()` check written here can save it: the
        // failing case is by definition the one where none of this code executes.
        //
        // Emitting `{manifest_dir}/src/bin/...` did exactly that. The cache lives in
        // target/, the plist lived in the source tree, and those two lifetimes are
        // independent: delete the checkout (a `git worktree remove` sharing this
        // target dir, a moved or renamed clone) and the replayed link-arg keeps
        // naming a path that is gone. `aleph-server` then fails to LINK, with an ld
        // error that mentions no .rs file at all, on a tree the reader never touched.
        // (`cargo test --lib` links no bin and stays green, so it surfaces first on
        // `--test '*'`; `touch build.rs` "fixes" it only by forcing a rerun.)
        //
        // Staging a copy into OUT_DIR removes the possibility rather than checking
        // for it: OUT_DIR sits in the same unit directory as the cached `output`
        // file, so the named file and the cache naming it are created together,
        // invalidated together, and removed together by `cargo clean`. The bytes —
        // and therefore the __info_plist section and the identity codesign adopts
        // from it — are identical.
        let staged = std::path::Path::new(&out_dir).join("aleph-server-Info.plist");
        println!("cargo:rerun-if-changed=src/bin/aleph-server/Info.plist");
        // A genuinely missing/unreadable source plist is a DIFFERENT failure from the
        // one above, and one this script can still catch — because it only happens
        // when the script runs. Fail here, named and with a source location, instead
        // of handing the linker a path to nothing and reproducing the illegible error.
        if let Err(e) = std::fs::copy(&source, &staged) {
            panic!(
                "failed to stage {} into OUT_DIR as {}: {e}",
                source.display(),
                staged.display()
            );
        }
        println!(
            "cargo:rustc-link-arg-bin=aleph-server=-Wl,-sectcreate,__TEXT,__info_plist,{}",
            staged.display()
        );
        // Large Rust macOS server images can exceed ld's 16 MiB compact-
        // unwind offset limit. Keep DWARF unwind data and disable only the
        // compact-unwind emission for the production server binary. Test
        // harnesses retain compact unwind because they exercise catch_unwind.
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            println!("cargo:rustc-link-arg-bin=aleph-server=-Wl,-no_compact_unwind");
        }
    }

    #[cfg(feature = "control-plane")]
    {
        use std::path::Path;
        use std::process::Command;

        let control_plane_dir = Path::new("interfaces/webchat");
        let dist_dir = control_plane_dir.join("dist");

        // (dist/ rerun-if-changed is emitted unconditionally above — the embed
        // is not gated by `control-plane`, so its trigger must not be either.)

        // Watch source for fallback trunk build trigger
        println!("cargo:rerun-if-changed=interfaces/webchat/src");
        println!("cargo:rerun-if-changed=interfaces/webchat/Cargo.toml");
        println!("cargo:rerun-if-changed=interfaces/webchat/index.html");

        if !control_plane_dir.exists() {
            println!("cargo:warning=Panel directory not found, skipping UI build");
            return;
        }

        // If dist/ already has files (built by `just wasm`), skip trunk
        if dist_dir.exists()
            && dist_dir
                .read_dir()
                .map(|mut d| d.next().is_some())
                .unwrap_or(false)
        {
            println!("cargo:warning=Panel UI assets found in dist/, embedding into binary");
            return;
        }

        // Fallback: try trunk build for `cargo run --features control-plane` without justfile
        println!("cargo:warning=Building Panel UI via trunk...");

        match Command::new("trunk")
            .args(["build", "--release"])
            .current_dir(control_plane_dir)
            .status()
        {
            Ok(status) if status.success() => {
                println!("cargo:warning=Panel UI built successfully");
            }
            Ok(_) => {
                println!("cargo:warning=Panel build failed. Server will run without UI.");
                println!("cargo:warning=Run `just wasm` first, or fix trunk issues.");
            }
            Err(e) => {
                println!(
                    "cargo:warning=Failed to execute trunk: {}. Server will run without UI.",
                    e
                );
                println!("cargo:warning=Run `just wasm` first, or install trunk.");
            }
        }
    }
}

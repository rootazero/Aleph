//! lock-policy: none
//! Synchronous local operator entry. Never register this as a transport handler.
//! The community registry serializes changes with its own file lock, independently
//! of the server singleton.
use alephcore::sandbox::community::CommunityRegistry;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    str::FromStr,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    Register {
        manifest: PathBuf,
    },
    Inspect {
        id: String,
        workspace: PathBuf,
    },
    Select {
        id: String,
        workspace: PathBuf,
        digest: String,
        revision: u64,
    },
    Revoke {
        id: String,
    },
    Reset {
        workspace: PathBuf,
        revision: u64,
    },
    Status {},
    AckCleanup {
        id: String,
        revision: u64,
    },
}

impl FromStr for Request {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(value).map_err(|_| "invalid local sandbox management request")
    }
}

// The OS account and its writable private registry are the authority. The
// terminal prompt below confirms intent only. No identity comes from JSON.
fn check_owner(home: &Path) -> Result<()> {
    ensure!(home.is_absolute(), "expected absolute user state path");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: these calls take no pointers and cannot fail.
        let (real, effective) = unsafe { (libc::getuid(), libc::geteuid()) };
        ensure!(real == effective, "refusing elevated sandbox management");
        for path in [home.to_owned(), home.join("data")] {
            match path.symlink_metadata() {
                Ok(meta) => ensure!(
                    meta.is_dir() && meta.uid() == real && meta.mode() & 0o022 == 0,
                    "unsafe sandbox user state directory"
                ),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

// Keep the result valid JSON and make terminal control and directional
// overrides visible even when a package or workspace path contains them.
fn render(value: &impl Serialize) -> Result<String> {
    let mut out = String::new();
    for ch in serde_json::to_string_pretty(value)?.chars() {
        match ch {
            '\u{7f}'..='\u{9f}'
            | '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            _ => out.push(ch),
        }
    }
    Ok(out)
}

fn confirm(request: &Request) -> Result<()> {
    let input = io::stdin();
    ensure!(
        input.is_terminal() && io::stderr().is_terminal(),
        "local terminal confirmation required"
    );
    eprintln!("{}", render(request)?);
    if matches!(request, Request::AckCleanup { .. }) {
        eprintln!("Confirm only after checking that all residual third-party jobs have stopped.");
    }
    eprint!("Confirm this local sandbox change [yes/no]: ");
    io::stderr().flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    ensure!(answer.trim() == "yes", "sandbox change cancelled");
    Ok(())
}

pub fn run(request: Request) -> Result<()> {
    let home = aleph_protocol::paths::aleph_home().context("unknown user state directory")?;
    check_owner(&home)?;
    let registry = CommunityRegistry::open()?;
    #[cfg(windows)]
    registry
        .verify_user_state()
        .context("unsafe sandbox user state")?;
    let result = match &request {
        Request::Status {} => render(&registry.status()?)?,
        Request::Inspect { id, workspace } => render(&registry.inspect(id, workspace)?)?,
        Request::Register { manifest } => {
            confirm(&request)?;
            render(&json!({"id": registry.register(manifest)?}))?
        }
        Request::Select {
            id,
            workspace,
            digest,
            revision,
        } => {
            let review = registry.inspect(id, workspace)?;
            ensure!(
                review.digest == *digest && review.revision == *revision,
                "stale sandbox preview"
            );
            eprintln!("{}", render(&review)?);
            confirm(&request)?;
            registry.select(id, workspace, digest, *revision)?;
            render(&json!({"selected": id}))?
        }
        Request::Revoke { id } => {
            confirm(&request)?;
            registry.revoke(id)?;
            render(&json!({"revoked": id}))?
        }
        Request::Reset {
            workspace,
            revision,
        } => {
            confirm(&request)?;
            registry.reset(workspace, *revision)?;
            render(&json!({"reset": workspace}))?
        }
        Request::AckCleanup { id, revision } => {
            confirm(&request)?;
            registry.ack_cleanup(id, *revision)?;
            render(&json!({"acknowledged": id}))?
        }
    };
    writeln!(io::stdout().lock(), "{result}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_admin_terminal_output_is_lossless_json() {
        let name = "workspace\u{1b}[31m\n\u{009b}\u{202e}demo\u{2066}";
        let text = render(&name).unwrap();
        assert!(!text.contains(['\u{1b}', '\n', '\u{009b}', '\u{202e}', '\u{2066}']));
        assert_eq!(serde_json::from_str::<String>(&text).unwrap(), name);
    }

    #[cfg(unix)]
    #[test]
    fn sandbox_admin_rejects_shared_or_redirected_data() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        check_owner(dir.path()).unwrap();
        symlink(dir.path(), dir.path().join("data")).unwrap();
        assert!(check_owner(dir.path()).is_err());
        let shared = tempfile::tempdir().unwrap();
        std::fs::set_permissions(shared.path(), std::fs::Permissions::from_mode(0o770)).unwrap();
        assert!(check_owner(shared.path()).is_err());
    }
}

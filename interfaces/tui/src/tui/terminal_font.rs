//! Per-window font overrides for the standalone TUI. Planning never changes the terminal.

use std::env;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::{Command, Stdio};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontStatus {
    Inherited,
    Live,
    Reopen,
    Unsupported,
}

tokio::task_local! {
    /// Only the standalone CLI knows how to reproduce its connection and pairing mode.
    pub static LAUNCH: (String, Option<String>, bool);
}

pub(super) fn for_session(key: &str) -> Host {
    LAUNCH
        .try_with(|(server, path, paired)| Host::detect(server, key, path.as_deref(), *paired))
        .unwrap_or_else(|_| Host::detect("", key, None, false))
}

/// Snapshot the active connection and session at command time, including after a switch.
pub struct Host {
    local_foot: bool,
    executable: PathBuf,
    server_url: String,
    session_key: String,
    config_path: Option<String>,
    paired: bool,
}

impl Host {
    /// Use the resolved server URL and the original config path. After a successful
    /// `--pair` bootstrap, pass `paired = true` to reload the persisted credential.
    pub fn detect(
        server_url: &str,
        session_key: &str,
        config_path: Option<&str>,
        paired: bool,
    ) -> Self {
        Self {
            local_foot: cfg!(target_os = "linux")
                && io::stdin().is_terminal()
                && io::stdout().is_terminal()
                && local_foot(&env::var("TERM").unwrap_or_default(), |key| {
                    env::var_os(key).is_some()
                }),
            executable: env::current_exe().unwrap_or_default(),
            server_url: server_url.into(),
            session_key: session_key.into(),
            config_path: config_path.map(str::to_owned),
            paired,
        }
    }

    fn resumable(&self) -> bool {
        self.executable.is_absolute()
            && self
                .executable
                .file_name()
                .is_some_and(|name| name == "aleph-tui")
            && safe_server(&self.server_url)
            && valid_arg(&self.session_key)
            && self.config_path.as_deref().is_none_or(valid_arg)
    }
}

fn local_foot(term: &str, present: impl Fn(&str) -> bool) -> bool {
    matches!(term, "foot" | "foot-direct")
        && present("WAYLAND_DISPLAY")
        && ![
            "SSH_CLIENT",
            "SSH_CONNECTION",
            "SSH_TTY",
            "TMUX",
            "STY",
            "ZELLIJ",
            "ZELLIJ_SESSION_NAME",
        ]
        .into_iter()
        .any(present)
}

fn valid_arg(value: &str) -> bool {
    !value.trim().is_empty() && !value.starts_with('-') && !value.contains(char::is_control)
}

// Only replay ordinary Gateway endpoints. Userinfo, custom paths, query strings
// and fragments can all carry credentials and must never enter the new argv.
fn safe_server(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("ws://")
        .or_else(|| url.strip_prefix("wss://"))
    else {
        return false;
    };
    let authority = rest
        .strip_suffix("/ws")
        .or_else(|| rest.strip_suffix('/'))
        .unwrap_or(rest);
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !authority.ends_with(']') => {
            if !port.parse::<u16>().is_ok_and(|port| port > 0) {
                return false;
            }
            host
        }
        _ => authority,
    };
    if let Some(ip) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return ip.parse::<std::net::Ipv6Addr>().is_ok();
    }
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

pub struct FontPlan {
    pub family: FontStatus,
    pub size: FontStatus,
    pub reason: Option<&'static str>,
    command: Option<Command>,
}

impl FontPlan {
    pub fn can_reopen(&self) -> bool {
        self.command.is_some()
    }

    /// Call only on explicit user request. Success means foot spawned. The child
    /// owns its own window and connection, and rendering remains unverified.
    pub fn reopen(self) -> io::Result<()> {
        let mut command = self.command.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                self.reason.unwrap_or("No terminal font overrides"),
            )
        })?;
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

/// Evaluate the full saved pair. foot has no reliable query for the current face
/// or point size (including interactive zoom), so never guess a missing field.
pub fn plan_font(host: &Host, family: Option<&str>, size: Option<u8>) -> FontPlan {
    checked_plan(host, family, size, |pattern| {
        // Fontconfig normally succeeds even for a missing font by substituting one.
        Command::new("fc-match")
            .args(["--format=%{family}", "--", pattern])
            .output()
            .is_ok_and(|output| {
                output.status.success()
                    && family.is_some_and(|face| family_matches(face, &output.stdout))
            })
    })
}

fn family_matches(face: &str, output: &[u8]) -> bool {
    String::from_utf8_lossy(output)
        .split(',')
        .any(|name| name.eq_ignore_ascii_case(face))
}

fn checked_plan(
    host: &Host,
    family: Option<&str>,
    size: Option<u8>,
    installed: impl FnOnce(&str) -> bool,
) -> FontPlan {
    use FontStatus::*;
    let unavailable = |reason| FontPlan {
        family: if family.is_some() {
            Unsupported
        } else {
            Inherited
        },
        size: if size.is_some() {
            Unsupported
        } else {
            Inherited
        },
        reason,
        command: None,
    };
    if family.is_none() && size.is_none() {
        return unavailable(None);
    }
    if !host.local_foot {
        return unavailable(Some(
            "Requires a local Linux foot window outside SSH and multiplexers",
        ));
    }
    let (Some(face), Some(points)) = (family, size) else {
        return unavailable(Some(
            "foot cannot preserve an inherited field. Set both family and size to reopen",
        ));
    };
    if !host.resumable() {
        return unavailable(Some(
            "Cannot safely resume this aleph-tui connection and session",
        ));
    }
    if !(6..=72).contains(&points)
        || !valid_arg(face)
        || face.trim() != face
        || face.len() > 256
        || !face
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
    {
        return unavailable(Some("Invalid foot font family or size"));
    }
    // A dash in a Fontconfig pattern otherwise starts the size component.
    let pattern = face.replace('-', "\\-");
    if !installed(&pattern) {
        return unavailable(Some(
            "Requested font is missing or could not be verified locally",
        ));
    }
    let mut command = Command::new("foot");
    command
        .arg(format!("--font={pattern}:size={points}"))
        .arg("--")
        .arg(&host.executable)
        .arg("--server")
        .arg(&host.server_url)
        .arg("--session")
        .arg(&host.session_key);
    if let Some(path) = &host.config_path {
        command.arg("--config").arg(path);
    }
    if host.paired {
        command.arg("--paired");
    }
    FontPlan {
        family: Reopen,
        size: Reopen,
        reason: None,
        command: Some(command),
    }
}

#[cfg(test)]
mod tests {
    use super::{FontStatus::*, *};

    const FACE: &str = "Noto Sans Mono CJK SC";
    const EXECUTABLE: &str = if cfg!(windows) {
        "C:/Aleph Test/aleph-tui"
    } else {
        "/opt/Aleph Test/aleph-tui"
    };
    const SERVER: &str = "wss://[::1]:18790/ws";
    const KEY: &str = "agent:main:direct:abc-123";

    fn host() -> Host {
        Host {
            local_foot: true,
            executable: EXECUTABLE.into(),
            server_url: SERVER.into(),
            session_key: KEY.into(),
            config_path: Some("/tmp/config file.toml".into()),
            paired: true,
        }
    }

    #[test]
    fn terminal_detection_rejects_ssh_multiplexers_and_unknown_hosts() {
        for marker in [
            "SSH_CLIENT",
            "SSH_CONNECTION",
            "SSH_TTY",
            "STY",
            "TMUX",
            "ZELLIJ",
        ] {
            assert!(!local_foot("foot", |name| name == marker || name == "WAYLAND_DISPLAY"));
        }
        for term in ["xterm", "screen", "tmux-256color", "foot-fake", ""] {
            assert!(!local_foot(term, |name| name == "WAYLAND_DISPLAY"));
        }
        assert!(!local_foot("foot", |_| false));
        assert!(local_foot("foot-direct", |name| name == "WAYLAND_DISPLAY"));
        let mut remote = host();
        remote.local_foot = false;
        let plan = checked_plan(&remote, Some(FACE), Some(14), |_| unreachable!());
        assert_eq!((plan.family, plan.size), (Unsupported, Unsupported));
        assert!(plan.reopen().is_err());
    }

    #[test]
    fn system_and_one_field_edits_never_guess_a_companion_value() {
        for (face, pt, family, size) in [
            (None, None, Inherited, Inherited),
            (Some(FACE), None, Unsupported, Inherited),
            (None, Some(14), Inherited, Unsupported),
        ] {
            let plan = plan_font(&host(), face, pt);
            assert_eq!((plan.family, plan.size), (family, size));
            assert!(!plan.can_reopen());
            assert_eq!(plan.reason.is_some(), face.is_some() || pt.is_some());
        }
    }

    #[test]
    fn no_launch_without_a_resumable_connection_and_current_session() {
        for server in [
            "",
            "wss://user:password@box/ws",
            "ws://box/ws?token=secret",
            "ws://box/ws#secret",
            "ws://box/private/token",
            "ws://box:bad/ws",
            "ws://box\\@local/ws",
        ] {
            let mut h = host();
            h.server_url = server.into();
            assert!(!checked_plan(&h, Some(FACE), Some(12), |_| true).can_reopen());
        }
        for key in ["", "  ", "--continue", "abc\nxyz"] {
            let mut h = host();
            h.session_key = key.into();
            assert!(!checked_plan(&h, Some(FACE), Some(12), |_| true).can_reopen());
        }
        let mut h = host();
        h.executable = "/usr/bin/al".into();
        assert!(!checked_plan(&h, Some(FACE), Some(12), |_| true).can_reopen());
    }

    #[test]
    fn fontconfig_allows_a_case_variant_of_an_advertised_alias_only() {
        let names = b"JetBrainsMono Nerd Font,JetBrainsMono NF";
        assert!(family_matches("jetbrainsmono nf", names));
        assert!(!family_matches("JetBrainsMono", names));
        assert!(!family_matches("Other Mono", names));
    }

    #[test]
    fn hostile_patterns_and_fontconfig_substitutions_cannot_launch() {
        for family in [
            "",
            " foo",
            "A:size=4",
            "A,B",
            "-o",
            "a\\b",
            "font\n",
            "$(echo abc)",
            "a=1",
            "A\0B",
            "#bad",
        ] {
            assert!(
                !checked_plan(&host(), Some(family), Some(10), |_| unreachable!()).can_reopen()
            );
        }
        for size in [0, 5, 73, 255] {
            assert!(
                !checked_plan(&host(), Some(FACE), Some(size), |_| unreachable!()).can_reopen()
            );
        }
        let missing = checked_plan(&host(), Some(FACE), Some(12), |_| false);
        assert_eq!((missing.family, missing.size), (Unsupported, Unsupported));
        assert!(missing.reason.unwrap().contains("font"));
        assert!(!missing.can_reopen());
    }

    #[test]
    fn explicit_foot_reopen_retains_session_and_uses_keyring_switch_only() {
        let plan = checked_plan(&host(), Some(FACE), Some(14), |name| name == FACE);
        assert_eq!((plan.family, plan.size), (Reopen, Reopen));
        assert!(plan.can_reopen());
        let command = plan.command.unwrap();
        assert_eq!(command.get_program(), "foot");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                "--font=Noto Sans Mono CJK SC:size=14",
                "--",
                EXECUTABLE,
                "--server",
                SERVER,
                "--session",
                KEY,
                "--config",
                "/tmp/config file.toml",
                "--paired",
            ]
        );
        let mut h = host();
        h.paired = false;
        h.config_path = None;
        h.server_url = "ws://127.0.0.1:18790/ws".into();
        let cmd = checked_plan(&h, Some("Test-Mono"), Some(72), |_| true)
            .command
            .unwrap();
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            [
                "--font=Test\\-Mono:size=72",
                "--",
                EXECUTABLE,
                "--server",
                "ws://127.0.0.1:18790/ws",
                "--session",
                KEY,
            ]
        );
    }
}

//! Only the unreaped child pins the identity of a managed process group.
mod manager;
mod proxy;
use super::{git, Path, PathBuf, WorktreeError};
#[cfg(unix)]
use crate::gateway::provider_process::{signal_group, stop_preview_group, unix_leader_exited};
use aleph_protocol::worktrees::{CommandPort, PreviewCommand};
pub(crate) use manager::Previews;
use std::{io, net::TcpListener, path::Component, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    time::{sleep, timeout, Instant},
};

pub(crate) fn directory(root: &Path, command: &PreviewCommand) -> Result<PathBuf, WorktreeError> {
    let relative = Path::new(&command.relative_cwd);
    let path = &command.readiness_path;
    let valid_port = match &command.port {
        CommandPort::Fixed(port) => *port != 0,
        CommandPort::Argument(i) => command
            .argv
            .get(*i)
            .is_some_and(|arg| arg.matches("{port}").count() <= 1),
        CommandPort::Env(name) => {
            !name.is_empty()
                && name.bytes().enumerate().all(|(i, c)| {
                    c == b'_' || c.is_ascii_alphabetic() || i > 0 && c.is_ascii_digit()
                })
        }
    };
    if !valid_port
        || command.executable.trim().is_empty()
        || command.executable.chars().any(char::is_control)
        || command.argv.iter().any(|s| s.contains('\0'))
        || !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        || !path.starts_with('/')
        || path.starts_with("//")
        || path.len() > 2048
        || !path
            .bytes()
            .all(|c| c.is_ascii_graphic() && !matches!(c, b'\\' | b'#'))
    {
        return Err(WorktreeError::InvalidRequest);
    }
    git::canonical(&root.join(relative))
}

pub(crate) fn free_port() -> io::Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}

#[derive(Debug)]
pub(crate) struct Failure {
    pub attempts: usize,
    pub reason: &'static str,
}

#[derive(Debug)]
pub(crate) struct Process {
    child: Child,
    #[cfg(unix)]
    group: u32,
    pub attempts: usize,
    pub port: u16,
}

impl Drop for Process {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(group) = self.child.id() {
            let _ = signal_group(group, libc::SIGKILL);
        }
    }
}

impl Process {
    pub(crate) fn alive(&self) -> bool {
        #[cfg(unix)]
        return matches!(unix_leader_exited(&self.child), Ok(false));
        #[cfg(not(unix))]
        false
    }

    pub(crate) async fn stop(&mut self) -> bool {
        #[cfg(unix)]
        return stop_preview_group(
            &mut self.child,
            self.group,
            Instant::now() + Duration::from_secs(3),
        )
        .await
        .is_ok();
        #[cfg(not(unix))]
        false
    }

    pub(crate) async fn owns_listener(&self) -> bool {
        let Some(group) = self.child.id() else {
            return false;
        };
        // Demand positive evidence for the exact IPv4 loopback endpoint. A
        // wildcard or multiple owners cannot authorize a navigation.
        socket_owners(
            group,
            self.port,
            "LISTEN",
            &format!("127.0.0.1:{}", self.port),
        )
        .await
            && self.alive()
    }
}

async fn socket_owners(group: u32, port: u16, state: &str, expected: &str) -> bool {
    let Some(lsof) = ["/usr/sbin/lsof", "/usr/bin/lsof", "/bin/lsof"]
        .into_iter()
        .find(|p| Path::new(p).is_file())
    else {
        return false;
    };
    let output = Command::new(lsof)
        .args([
            // On macOS, unrelated network mounts can stall lsof's stat calls.
            #[cfg(target_os = "macos")]
            "-bw",
            "-nP",
            "-a",
            &format!("-iTCP:{}", port),
            &format!("-sTCP:{state}"),
            "-Fpgn",
        ])
        .kill_on_drop(true)
        .output();
    let Ok(Ok(output)) = timeout(Duration::from_secs(1), output).await else {
        return false;
    };
    let mut owned = false;
    let mut found = false;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if line.starts_with('p') {
            owned = false;
        } else if let Some(id) = line.strip_prefix('g') {
            owned = id.parse::<u32>() == Ok(group);
        } else if let Some(address) = line.strip_prefix('n') {
            if address == expected {
                if !owned {
                    return false;
                }
                found = true;
            } else if state == "LISTEN" {
                return false;
            }
        }
    }
    output.status.success() && found
}

async fn http_ready(port: u16, path: &str) -> io::Result<bool> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await?;
    let mut status = String::new();
    BufReader::new(stream.take(512))
        .read_line(&mut status)
        .await?;
    let mut fields = status.split_ascii_whitespace();
    Ok(matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1"))
        && matches!(
            fields.next().and_then(|s| s.parse::<u16>().ok()),
            Some(200..=299)
        ))
}

fn arguments(
    command: &PreviewCommand,
    port: u16,
) -> (Vec<String>, std::collections::BTreeMap<String, String>) {
    let mut argv = command.argv.clone();
    let mut env = std::collections::BTreeMap::from([("HOST".into(), "127.0.0.1".into())]);
    match &command.port {
        CommandPort::Env(key) => {
            env.insert(key.clone(), port.to_string());
        }
        CommandPort::Argument(i) => {
            let value = &mut argv[*i];
            *value = if value.contains("{port}") {
                value.replacen("{port}", &port.to_string(), 1)
            } else {
                port.to_string()
            };
        }
        CommandPort::Fixed(_) => (),
    }
    (argv, env)
}

pub(crate) async fn launch(
    root: &Path,
    command: &PreviewCommand,
    mut allocate: impl FnMut() -> io::Result<u16>,
) -> Result<(Process, proxy::Proxy), Failure> {
    let fixed = matches!(command.port, CommandPort::Fixed(_));
    let limit = if fixed { 1 } else { 3 };
    for attempts in 1..=limit {
        let fail = |reason| Failure { attempts, reason };
        let cwd = directory(root, command).map_err(|_| fail("invalid_directory"))?;
        let port = match command.port {
            CommandPort::Fixed(p) => p,
            _ => allocate().map_err(|_| fail("port_unavailable"))?,
        };
        if let Err(error) = TcpListener::bind(("127.0.0.1", port)) {
            if error.kind() != io::ErrorKind::AddrInUse {
                return Err(fail("port_unavailable"));
            }
            continue;
        }
        if !cfg!(unix) {
            return Err(fail("process_isolation_unavailable"));
        }
        let mut cmd = Command::new(&command.executable);
        cmd.current_dir(cwd)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for key in ["PATH", "HOME", "LANG", "TMPDIR"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let (argv, env) = arguments(command, port);
        cmd.envs(env);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.args(argv).spawn().map_err(|_| fail("spawn_failed"))?;
        let mut stderr = child.stderr.take().expect("piped stderr");
        let mut process = Process {
            #[cfg(unix)]
            group: child.id().ok_or_else(|| fail("spawn_failed"))?,
            child,
            attempts,
            port,
        };
        let errors = tokio::spawn(async move {
            let mut text = Vec::new();
            let _ = (&mut stderr).take(8192).read_to_end(&mut text).await;
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            String::from_utf8_lossy(&text).to_ascii_lowercase()
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut proxy = None;
        while process.alive() && Instant::now() < deadline {
            if process.owns_listener().await {
                // Probe the exact origin the page will use, including its Host port.
                let origin = match proxy.take() {
                    Some(origin) => origin,
                    None => proxy::Proxy::start(&process).map_err(|_| fail("proxy_unavailable"))?,
                };
                if matches!(
                    timeout(
                        Duration::from_millis(800),
                        http_ready(origin.port, &command.readiness_path)
                    )
                    .await,
                    Ok(Ok(true))
                ) && process.owns_listener().await
                {
                    return Ok((process, origin));
                }
                proxy = Some(origin);
            }
            sleep(Duration::from_millis(100)).await;
        }
        if let Some(mut proxy) = proxy {
            proxy.revoke().await;
        }
        let exited = !process.alive();
        if !process.stop().await {
            return Err(fail("stop_unconfirmed"));
        }
        let error = timeout(Duration::from_millis(500), errors)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        if !exited {
            return Err(fail("readiness_unconfirmed"));
        }
        if (error.contains("eaddrinuse") || error.contains("address already in use"))
            && TcpListener::bind(("127.0.0.1", port))
                .is_err_and(|e| e.kind() == io::ErrorKind::AddrInUse)
        {
            continue;
        }
        return Err(fail("exited"));
    }
    Err(Failure {
        attempts: limit,
        reason: "port_conflict",
    })
}

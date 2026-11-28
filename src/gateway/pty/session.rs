//! Temporary adapter from Core terminal metadata to native provider execution.

use std::sync::Arc;

use aleph_protocol::capability::PtySpawnParams;
use aleph_protocol::terminal_provider::TerminalSpawn;
use aleph_terminal_provider::session::{ExitSink, PtySession as NativeSession};

/// Options for spawning a new PTY session. All fields optional — an empty
/// request spawns the user's default login shell at 80x24.
#[derive(Debug, Clone, Default)]
pub struct SpawnOptions {
    /// Program to run. `None` → the platform default shell: the human's login
    /// shell on Unix (`$SHELL`, else `/bin/sh`), and on Windows whatever
    /// [`crate::utils::shell::resolve`] finds — `pwsh`, else Windows
    /// PowerShell 5.1, else `cmd.exe`. See `default_shell_command` below
    /// (named without an intra-doc link on purpose: it is private, and this
    /// field is not, so a link would be a rustdoc warning).
    pub command: Option<String>,
    /// Arguments passed to `command` (ignored when `command` is `None`).
    pub args: Vec<String>,
    /// Working directory for the child.
    pub cwd: Option<String>,
    /// Extra environment variables layered on top of the inherited env.
    pub env: Vec<(String, String)>,
    /// Initial terminal rows (default 24).
    pub rows: u16,
    /// Initial terminal columns (default 80).
    pub cols: u16,
    /// Scrollback ceiling for this session's ring, from
    /// `[policies.terminal] scrollback_lines`. `None` keeps the grid's
    /// built-in default.
    ///
    /// It lives here, and not in a `PtyManager::spawn_with_scrollback`
    /// wrapper that sets it after the fact, for two reasons. It closes a
    /// window: `spawn` starts the reader thread before any caller could
    /// reach back in, so a post-hoc setter races the child's first output.
    /// And it removes a second spawn path: the wrapper it replaces
    /// (`PtyManager::spawn_with_scrollback`) looked the session up AGAIN
    /// after `spawn` returned and propagated the lookup error, so a child
    /// already reaped by its own reader thread (`spawn_reader` calls
    /// `manager().remove` at EOF) would have been reported as a spawn
    /// FAILURE for a process that in fact ran.
    ///
    /// ⚠️ Honest about the strength of that second reason: it is real by
    /// construction and unreachable in practice. Restoring the wrapper's
    /// shape and spawning `sh -c "exit 0"` twenty times in a row did NOT
    /// reproduce it — thread start-up plus process teardown is orders of
    /// magnitude longer than the gap between the insert and the second
    /// lookup. A test asserting it stayed green under that mutation, so it
    /// was deleted rather than kept: a guard that cannot go red advertises
    /// coverage it does not have. What remains is the first reason and one
    /// path instead of two.
    pub scrollback_lines: Option<usize>,
    /// Who asked for this session, for `pty.list`'s accountability column.
    /// `None` = not attributable (a spawn that did not come through a
    /// caller-identified face). Carried here rather than through a
    /// `spawn_as` wrapper for the same reason `scrollback_lines` is — see
    /// that field's doc.
    ///
    /// Sourced from `visibility::ambient_actor()`, which on `pty.spawn`'s one
    /// production call site (a bare RPC, never a run under a `TurnContext`)
    /// degenerates to `ambient_owner()` — a person, always. That is currently
    /// moot, not a settled design: `ambient_actor()` has a third arm reading
    /// an AGENT id (`turn_context::current_agent_id()`), so if this face is
    /// ever reached from inside a run (a future spawn-a-terminal tool, say),
    /// this column starts holding two kinds of identity under a doc that
    /// says "who asked". Worth re-deciding at that point, not before.
    pub created_by: Option<String>,
}

impl SpawnOptions {
    pub fn shell_label(&self) -> String {
        aleph_terminal_provider::process::shell_label(self.command.as_deref())
    }
}

pub struct PtySession {
    native: Arc<NativeSession>,
    pub created_at: i64,
    pub created_by: Option<String>,
    pub cwd: String,
    #[cfg(test)]
    killer: std::sync::Mutex<Option<Box<dyn portable_pty::ChildKiller + Send + Sync>>>,
}

impl PtySession {
    pub(crate) fn spawn_with_sink(
        id: String,
        options: &SpawnOptions,
        sink: ExitSink,
    ) -> Result<Arc<Self>, String> {
        #[cfg(test)]
        let _home_guard = crate::runtimes::post_install::HomeEnvGuard::acquire();
        let native = NativeSession::spawn(
            &TerminalSpawn {
                session_id: id,
                params: PtySpawnParams {
                    command: options.command.clone(),
                    args: options.args.clone(),
                    cwd: options.cwd.clone(),
                    env: options.env.iter().cloned().collect(),
                    rows: options.rows,
                    cols: options.cols,
                },
                scrollback_lines: options
                    .scrollback_lines
                    .map(|lines| lines as u32)
                    .unwrap_or_else(|| {
                        crate::config::types::policies::terminal::TerminalConfig::default()
                            .scrollback_lines
                    }),
            },
            sink,
        )
        .map_err(|error| error.to_string())?;
        Ok(Arc::new(Self {
            native,
            created_at: chrono::Utc::now().timestamp(),
            created_by: options.created_by.clone(),
            cwd: options.cwd.clone().unwrap_or_default(),
            #[cfg(test)]
            killer: std::sync::Mutex::new(None),
        }))
    }

    pub fn kill(&self) {
        let _ = self.try_kill();
    }

    pub(crate) fn try_kill(&self) -> Result<(), String> {
        #[cfg(test)]
        if let Some(killer) = self.killer.lock().unwrap().as_mut() {
            return killer.kill().map_err(|error| error.to_string());
        }
        self.native
            .request_stop()
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    #[cfg(test)]
    pub(crate) fn replace_killer_for_test(
        &self,
        replacement: Box<dyn portable_pty::ChildKiller + Send + Sync>,
    ) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        self.killer
            .lock()
            .unwrap()
            .replace(replacement)
            .unwrap_or_else(|| Box::new(NativeKiller(Arc::downgrade(&self.native))))
    }
}

impl std::ops::Deref for PtySession {
    type Target = NativeSession;

    fn deref(&self) -> &Self::Target {
        &self.native
    }
}

#[cfg(test)]
#[derive(Clone, Debug)]
struct NativeKiller(std::sync::Weak<NativeSession>);

#[cfg(test)]
impl portable_pty::ChildKiller for NativeKiller {
    fn kill(&mut self) -> std::io::Result<()> {
        if let Some(session) = self.0.upgrade() {
            session.request_stop().map_err(std::io::Error::other)?;
        }
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn portable_pty::ChildKiller + Send + Sync> {
        Box::new(self.clone())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_spawn_waits_out_a_concurrent_missing_home_window() {
        use std::sync::mpsc;
        use std::time::Duration;

        const HOLD: Duration = Duration::from_millis(500);

        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("never-created-home");
        assert!(!missing.exists());

        let (held_tx, held_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<Result<(), String>>();

        let holder = std::thread::spawn(move || {
            let _home = crate::runtimes::post_install::HomeEnvGuard::acquire_and_set(&missing);
            held_tx.send(()).unwrap();
            // Inside the window: did the spawner finish (and how)?
            done_rx.recv_timeout(HOLD).ok()
        });

        held_rx.recv().unwrap();
        let spawner = std::thread::spawn(move || {
            let result = PtySession::spawn_with_sink(
                "t-home-window".into(),
                &SpawnOptions::default(),
                Arc::new(|_, _| {}),
            )
            .map(|session| session.kill());
            let _ = done_tx.send(result.clone());
            result
        });

        let inside_window = holder.join().unwrap();
        let outcome = spawner.join().unwrap();

        assert!(
            inside_window.is_none(),
            "the spawn completed while a sibling held $HOME at a missing path: {inside_window:?}"
        );
        assert_eq!(outcome, Ok(()), "the spawn after the window must succeed");
    }
}

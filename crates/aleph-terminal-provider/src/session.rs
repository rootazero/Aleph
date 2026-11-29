//! One terminal's native handles, reader, and VT state.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use aleph_protocol::pty::{PtyAttachResponse, PtyScreenFrame};
use aleph_protocol::terminal_provider::TerminalSpawn;
use tokio::sync::Notify;

use crate::process::{
    dimensions, ContainedTerminal, ExitEvidence, ManagedChild, Master, NativeError, Owner,
};
use crate::screen::{self, Screen};

const READ_CHUNK: usize = 8192;
const POLL: Duration = Duration::from_millis(10);

pub type ExitSink = Arc<dyn Fn(&PtySession, ExitEvidence) + Send + Sync>;

pub struct PtySession {
    pub id: String,
    pub shell: String,
    pid: u32,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    #[cfg(windows)]
    write_cancellation: crate::process::WriteCancellation,
    master: Mutex<Master>,
    child: Mutex<ManagedChild>,
    closed: AtomicBool,
    master_closed: AtomicBool,
    discard_output: AtomicBool,
    terminal: Mutex<(Screen, u64)>,
    settlement: Mutex<Option<Result<ExitEvidence, String>>>,
    settled: Notify,
}

impl PtySession {
    pub fn spawn(options: &TerminalSpawn, sink: ExitSink) -> Result<Arc<Self>, NativeError> {
        Self::spawn_with_owner(options, sink, &Owner::local())
    }

    pub(crate) fn spawn_with_owner(
        options: &TerminalSpawn,
        sink: ExitSink,
        owner: &Owner,
    ) -> Result<Arc<Self>, NativeError> {
        let ContainedTerminal {
            master,
            reader,
            writer,
            child,
            label,
        } = ContainedTerminal::spawn_with_owner(options, owner)?;
        let (rows, cols) = dimensions(options.params.rows, options.params.cols);
        let mut screen = Screen::new(rows, cols);
        screen.set_scrollback_limit(options.scrollback_lines as usize);
        let session = Arc::new(Self {
            id: options.session_id.clone(),
            shell: label,
            pid: child.pid(),
            writer: Mutex::new(Some(writer)),
            #[cfg(windows)]
            write_cancellation: Default::default(),
            master: Mutex::new(master),
            child: Mutex::new(child),
            closed: AtomicBool::new(false),
            master_closed: AtomicBool::new(false),
            discard_output: AtomicBool::new(false),
            terminal: Mutex::new((screen, 0)),
            settlement: Mutex::new(None),
            settled: Notify::new(),
        });
        let (started, reader_handle) = std::sync::mpsc::sync_channel(1);
        let watcher = Arc::clone(&session);
        let watcher = match thread::Builder::new()
            .name("terminal-exit".into())
            .spawn(move || {
                if let Ok(reader) = reader_handle.recv() {
                    watcher.watch(reader, sink);
                }
            }) {
            Ok(watcher) => watcher,
            Err(error) => {
                drop(reader);
                session.request_stop()?;
                return Err(NativeError::Launch(error));
            }
        };
        let reader_session = Arc::clone(&session);
        match thread::Builder::new()
            .name("terminal-reader".into())
            .spawn(move || reader_session.read(reader))
        {
            Ok(reader) => {
                if let Err(error) = started.send(reader) {
                    let cleanup = session.request_stop();
                    let _ = error.0.join();
                    let _ = watcher.join();
                    cleanup?;
                    return Err(NativeError::Launch(io::Error::other(
                        "terminal watcher stopped during launch",
                    )));
                }
            }
            Err(error) => {
                drop(started);
                let _ = watcher.join();
                session.request_stop()?;
                return Err(NativeError::Launch(error));
            }
        }
        Ok(session)
    }

    pub fn shell_pid(&self) -> Option<u32> {
        Some(self.pid)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn write_input(&self, mut data: &[u8]) -> Result<(), String> {
        let mut writer = self.writer.lock().unwrap();
        let writer = writer.as_mut().ok_or("session closed")?;
        #[cfg(windows)]
        let _registered = self
            .write_cancellation
            .register()
            .map_err(|error| format!("register terminal writer: {error}"))?;
        while !data.is_empty() {
            if self.is_closed() {
                return Err("session closed".into());
            }
            match writer.write(data) {
                Ok(0) => return Err("PTY write made no progress".into()),
                Ok(bytes) => data = &data[bytes..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                Err(error) => return Err(format!("PTY write: {error}")),
            }
        }
        writer
            .flush()
            .map_err(|error| format!("PTY flush: {error}"))
    }

    pub fn resize(&self, rows: u16, cols: u16) -> Result<(), String> {
        if self.is_closed() {
            return Err("session closed".into());
        }
        let (rows, cols) = (rows.max(1), cols.max(1));
        self.master
            .lock()
            .unwrap()
            .resize(rows, cols)
            .map_err(|error| error.to_string())?;
        self.terminal.lock().unwrap().0.resize(rows, cols);
        Ok(())
    }

    /// Revoke input and reap the managed processes. The watcher settles the
    /// reader and emits the exit after the last terminal bytes have arrived.
    pub fn request_stop(&self) -> Result<ExitEvidence, NativeError> {
        self.closed.store(true, Ordering::Release);
        #[cfg(windows)]
        let cancelled = self
            .write_cancellation
            .cancel()
            .map_err(NativeError::Cleanup);
        let result = self
            .child
            .lock()
            .unwrap()
            .stop()
            .map_err(NativeError::Cleanup);
        if result.is_err() {
            self.discard_output.store(true, Ordering::Release);
        }
        self.master.lock().unwrap().close();
        self.master_closed.store(true, Ordering::Release);
        #[cfg(windows)]
        cancelled?;
        result
    }

    pub(crate) async fn wait_for_exit(&self) -> Result<ExitEvidence, String> {
        loop {
            let changed = self.settled.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(outcome) = self.settlement.lock().unwrap().clone() {
                return outcome;
            }
            changed.await;
        }
    }

    fn read(&self, mut reader: Box<dyn Read + Send>) -> Result<(), String> {
        let mut bytes = [0; READ_CHUNK];
        while !self.discard_output.load(Ordering::Acquire) {
            match reader.read(&mut bytes) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    let replies = {
                        let mut terminal = self.terminal.lock().unwrap();
                        terminal.0.feed(&bytes[..n]);
                        terminal.0.take_replies()
                    };
                    if !replies.is_empty() && !self.is_closed() {
                        let _ = self.write_input(&replies);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if self.master_closed.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    thread::sleep(POLL);
                }
                // Linux PTYs signal EOF via EIO when the final slave closes.
                #[cfg(target_os = "linux")]
                Err(error) if error.raw_os_error() == Some(libc::EIO) => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
                Err(error) => return Err(format!("PTY reader: {error}")),
            }
        }
        Ok(())
    }

    fn watch(&self, reader: thread::JoinHandle<Result<(), String>>, sink: ExitSink) {
        let mut reader = Some(reader);
        let mut drained = Ok(());
        let observed = loop {
            let result = self.child.lock().unwrap().poll();
            match result {
                Ok(None) if !self.is_closed() => {
                    if reader.as_ref().is_some_and(thread::JoinHandle::is_finished) {
                        drained = join_reader(reader.take().unwrap());
                        if drained.is_err() {
                            break Ok(None);
                        }
                    }
                    thread::sleep(POLL);
                }
                result => break result,
            }
        };
        let cleanup = self.request_stop();
        // Closing the master wakes pending reads and writes. A writer in
        // progress releases this lock before settlement can be published.
        self.writer.lock().unwrap().take();
        if let Some(reader) = reader {
            drained = join_reader(reader);
        }
        let outcome = cleanup
            .map_err(|error| error.to_string())
            .and_then(|verified| {
                drained?;
                let observed = observed.map_err(|error| error.to_string())?;
                Ok(observed.unwrap_or(verified))
            });
        if let Ok(verified) = outcome {
            sink(self, verified);
        }
        *self.settlement.lock().unwrap() = Some(outcome);
        self.settled.notify_waiters();
    }

    pub fn feed_and_take_frame(&self) -> Option<PtyScreenFrame> {
        let mut terminal = self.terminal.lock().unwrap();
        let (screen, seq) = &mut *terminal;
        let patch = screen.take_patch()?;
        Some(self.screen_frame(screen, seq, patch))
    }

    pub(crate) fn final_screen(&self) -> PtyScreenFrame {
        let mut terminal = self.terminal.lock().unwrap();
        let (screen, seq) = &mut *terminal;
        self.screen_frame(screen, seq, screen.full_patch())
    }

    fn screen_frame(
        &self,
        screen: &Screen,
        seq: &mut u64,
        patch: screen::ScreenPatch,
    ) -> PtyScreenFrame {
        let (rows, cols) = screen.grid.dims();
        *seq += 1;
        PtyScreenFrame {
            session_id: self.id.clone(),
            seq: *seq,
            rows,
            cols,
            patch: screen::convert::patch(&patch),
        }
    }

    pub fn with_screen<R>(&self, read: impl FnOnce(&Screen) -> R) -> R {
        read(&self.terminal.lock().unwrap().0)
    }

    pub fn set_scrollback_limit(&self, lines: usize) {
        self.terminal.lock().unwrap().0.set_scrollback_limit(lines);
    }

    pub fn scrollback_limit(&self) -> usize {
        self.with_screen(Screen::scrollback_limit)
    }

    pub fn attach_snapshot(&self) -> PtyAttachResponse {
        let terminal = self.terminal.lock().unwrap();
        let (screen, seq) = &*terminal;
        let (rows, cols) = screen.grid.dims();
        PtyAttachResponse {
            seq: *seq,
            rows,
            cols,
            patch: screen::convert::patch(&screen.full_patch()),
            scrollback_len: screen.grid.scrollback_len(),
        }
    }
}

fn join_reader(reader: thread::JoinHandle<Result<(), String>>) -> Result<(), String> {
    reader
        .join()
        .map_err(|_| "PTY reader panicked".to_owned())?
}

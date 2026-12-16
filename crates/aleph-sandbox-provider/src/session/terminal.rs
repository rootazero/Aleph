//! Private terminal for the fixed sandbox consumer.
use super::invalid;
use aleph_sandbox_provider_ipc::{TerminalBinding, TerminalFrame, TerminalLine, TerminalState};
use std::io;

struct Gate {
    binding: TerminalBinding,
    line: TerminalLine,
    retired: bool,
}

impl Gate {
    fn new(consumer: u64, width: usize) -> io::Result<Self> {
        let object_id_hex_len = u8::try_from(width).map_err(|_| invalid("invalid object width"))?;
        Self::for_field(consumer, TerminalState::GitObjectType { object_id_hex_len })
    }

    fn for_field(consumer: u64, field: TerminalState) -> io::Result<Self> {
        if consumer == 0 {
            return Err(invalid("invalid terminal receiver"));
        }
        Ok(Self {
            binding: TerminalBinding {
                consumer,
                generation: 1,
                sequence: 1,
            },
            line: TerminalLine::new(field).ok_or_else(|| invalid("invalid terminal field"))?,
            retired: false,
        })
    }

    fn retire(&mut self) {
        self.retired = true;
        self.line.clear();
    }

    // Only complete answers reach the receiver, in one nonblocking write.
    fn deliver(
        &mut self,
        binding: TerminalBinding,
        frame: TerminalFrame,
        write: impl FnOnce(&[u8]) -> io::Result<usize>,
    ) -> io::Result<bool> {
        if self.retired || self.binding != binding {
            return Err(invalid("retired terminal question"));
        }
        let next = binding
            .sequence
            .checked_add(1)
            .ok_or_else(|| invalid("terminal sequence exhausted"))?;
        let line = self.line.push(&frame).map_err(invalid)?;
        self.binding.sequence = next;
        let Some(line) = line else {
            return Ok(false);
        };
        self.retired = true;
        if write(line)? != line.len() {
            return Err(invalid("uncertain terminal write"));
        }
        self.line.delivered().map_err(invalid)?;
        self.retired = false;
        Ok(true)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use unix::{open, Terminal};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix {
    use super::*;
    use crate::sandbox::shell_lifecycle::ShellLifecycle;
    use crate::session::{git::normalize_output, Output};
    use aleph_sandbox_provider_ipc::{
        OutputStream, SandboxEvent, SandboxRequest, StreamChunk, TerminalState,
    };
    use std::{
        fs::File,
        io::{Read, Write},
        os::fd::{AsRawFd, FromRawFd},
    };
    use tokio::{io::unix::AsyncFd, sync::mpsc};

    pub(crate) struct Terminal {
        master: AsyncFd<File>,
        input: mpsc::Receiver<SandboxRequest>,
    }

    fn checked(result: libc::c_int) -> io::Result<libc::c_int> {
        if result < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(result)
        }
    }

    pub(crate) fn open() -> io::Result<(File, File)> {
        let flags = libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC;
        // SAFETY: both FDs are newly opened with CLOEXEC, and installed in
        // File immediately. No descriptor is borrowed from a human session.
        unsafe {
            let fd = checked(libc::open(c"/dev/ptmx".as_ptr(), flags | libc::O_NONBLOCK))?;
            let master = File::from_raw_fd(fd);
            checked(libc::grantpt(fd))?;
            checked(libc::unlockpt(fd))?;
            #[cfg(target_os = "linux")]
            let slave = File::from_raw_fd(checked(libc::ioctl(fd, libc::TIOCGPTPEER, flags))?);
            #[cfg(target_os = "macos")]
            let slave = {
                let mut name = [0 as libc::c_char; 128];
                checked(libc::ioctl(
                    fd,
                    libc::c_ulong::from(libc::TIOCPTYGNAME),
                    name.as_mut_ptr(),
                ))?;
                File::from_raw_fd(checked(libc::open(name.as_ptr(), flags))?)
            };
            let mut attrs = std::mem::MaybeUninit::uninit();
            checked(libc::tcgetattr(slave.as_raw_fd(), attrs.as_mut_ptr()))?;
            let mut attrs = attrs.assume_init();
            libc::cfmakeraw(&mut attrs);
            checked(libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &attrs))?;
            Ok((master, slave))
        }
    }

    impl Terminal {
        pub(crate) fn new(input: mpsc::Receiver<SandboxRequest>) -> io::Result<(File, Self)> {
            let (master, slave) = open()?;
            // SAFETY: the File owns a stable nonblocking descriptor for the registration lifetime.
            let master = unsafe { AsyncFd::register(master) }?;
            Ok((slave, Self { master, input }))
        }

        fn write(&self, control: &ShellLifecycle, bytes: &[u8]) -> io::Result<usize> {
            control.terminal_write(|| self.master.get_ref().write(bytes))
        }

        async fn unexpected(master: &AsyncFd<File>) {
            let mut byte = [0];
            while let Ok(mut ready) = master.readable().await {
                if ready.try_io(|fd| fd.get_ref().read(&mut byte)).is_ok() {
                    break;
                }
            }
        }

        async fn record(&self, width: usize) -> io::Result<&'static [u8]> {
            let mut buf = [0; 64 + b" missing\r\n".len()];
            let mut used = 0;
            loop {
                let mut ready = self.master.readable().await?;
                let Ok(count) = ready.try_io(|fd| fd.get_ref().read(&mut buf[used..])) else {
                    continue;
                };
                let count = count?;
                if count == 0 {
                    return Err(invalid("incomplete Git terminal record"));
                }
                used += count;
                if buf[..used].contains(&b'\n') {
                    return normalize_output(&buf[..used], width);
                }
            }
        }

        pub(crate) async fn run(
            mut self,
            output: &Output,
            control: &ShellLifecycle,
            pid: u32,
            width: usize,
            mut remaining: usize,
        ) -> io::Result<()> {
            let mut gate = Gate::new(u64::from(pid), width)?;
            // The fixed null OID round trip verifies startup. No displayed
            // prompt or echo state can establish a question.
            let mut probe = [b'0'; 65];
            probe[width] = b'\n';
            if self.write(control, &probe[..=width])? != width + 1
                || self.record(width).await? != b"missing\n"
            {
                return Err(invalid("Git terminal probe refused"));
            }
            loop {
                output
                    .out
                    .data
                    .send(SandboxEvent::TerminalState {
                        id: output.id,
                        binding: gate.binding,
                        state: TerminalState::GitObjectType {
                            object_id_hex_len: width as u8,
                        },
                    })
                    .await
                    .map_err(io::Error::other)?;
                let request = tokio::select! {
                    biased;
                    _ = Self::unexpected(&self.master) => { gate.retire(); return Err(invalid("unexpected terminal transition")); },
                    input = self.input.recv() => input,
                };
                match request {
                    Some(SandboxRequest::TerminalWrite { id, binding, frame })
                        if id == output.id =>
                    {
                        if gate.deliver(binding, frame, |bytes| self.write(control, bytes))? {
                            let reply = self.record(width).await?;
                            remaining = remaining
                                .checked_sub(reply.len())
                                .ok_or_else(|| invalid("terminal output budget exhausted"))?;
                            output
                                .bytes(
                                    OutputStream::Stdout,
                                    StreamChunk::new(reply.to_vec())?,
                                    false,
                                )
                                .await?;
                        }
                    }
                    Some(SandboxRequest::TerminalInterrupt { id, binding })
                        if id == output.id && binding == gate.binding =>
                    {
                        gate.retire();
                        // The managed wait future is polled by this same task.
                        // A reaped child is rejected under the lifecycle fence.
                        control.terminal_write(|| {
                            // SAFETY: the active managed child owns this positive PID.
                            checked(unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) })?;
                            Ok(0)
                        })?;
                        return Ok(());
                    }
                    _ => return Err(invalid("stale terminal action")),
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_policy_terminal_protected_transition() {
        let mut gate = Gate::new(17, 40).unwrap();
        let issued = gate.binding;
        gate.retire();
        let mut written_after_transition = 0;
        let frame = TerminalFrame::parse(&format!("{}\n", "0".repeat(40))).unwrap();
        assert!(gate
            .deliver(issued, frame, |data| {
                written_after_transition += data.len();
                Ok(data.len())
            })
            .is_err());
        assert_eq!(written_after_transition, 0);
    }

    #[test]
    fn shell_policy_terminal_accumulates_only_the_current_field() {
        use aleph_sandbox_provider_ipc::TerminalState::*;
        for (state, first, invalid, last) in [
            (FixtureBoolean, "y", "no\n", "es\n"),
            (FixtureColour, "bl", "red\n", "ue\n"),
            (FixtureText, "雪", &"a".repeat(126)[..], "Blue\n"),
        ] {
            let mut gate = Gate::for_field(17, state).unwrap();
            let frame = |text| TerminalFrame::parse(text).unwrap();
            let old = gate.binding;
            assert!(!gate.deliver(old, frame(first), |_| panic!()).unwrap());
            assert!(gate.deliver(old, frame(last), |_| panic!()).is_err());
            assert!(gate
                .deliver(gate.binding, frame(invalid), |_| panic!())
                .is_err());
            assert!(gate
                .deliver(gate.binding, frame(last), |line| {
                    assert_eq!(line, format!("{first}{last}").as_bytes());
                    Ok(line.len())
                })
                .unwrap());
        }
        for state in [Unknown, Interpreter, Protected] {
            assert!(Gate::for_field(17, state).is_err());
        }
    }

    #[test]
    fn shell_policy_terminal_private_fields_reach_one_child() {
        use aleph_sandbox_provider_ipc::TerminalState::*;
        use std::io::Write;
        use std::process::{Command, Stdio};
        let fixture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../qa/sandbox/interaction_fixture.py"
        );
        let mut child = Command::new(if cfg!(windows) { "python" } else { "python3" })
            .args(["-I", fixture, "dialogue"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut gate = Gate::for_field(child.id().into(), FixtureBoolean).unwrap();
        for (first, last) in [("n", "o\n"), ("r", "ed\n"), ("雪", "Blue\n")] {
            let first = TerminalFrame::parse(first).unwrap();
            let last = TerminalFrame::parse(last).unwrap();
            assert!(!gate.deliver(gate.binding, first, |_| panic!()).unwrap());
            let old = gate.binding;
            assert!(gate.deliver(old, last, |line| input.write(line)).unwrap());

            assert!(gate
                .deliver(old, TerminalFrame::parse("no\n").unwrap(), |_| panic!())
                .is_err());
        }
        assert!(gate
            .deliver(
                gate.binding,
                TerminalFrame::parse("again\n").unwrap(),
                |line| input.write(line)
            )
            .unwrap());
        drop(input);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap(),
            "prompt boolean\nanswer boolean no\nprompt choice red blue\nanswer choice red\nprompt line\nanswer line 雪Blue\nprompt line\nanswer line again\nprompt line\neof line\n");
    }

    #[test]
    fn shell_policy_terminal_single_writer() {
        let mut gate = Gate::new(17, 40).unwrap();
        let issued = gate.binding;
        let mut deliveries_for_same_id = 0;
        for _ in 0..2 {
            let frame = TerminalFrame::parse(&format!("{}\n", "0".repeat(40))).unwrap();
            let _ = gate.deliver(issued, frame, |data| {
                deliveries_for_same_id += 1;
                Ok(data.len())
            });
        }
        assert_eq!(deliveries_for_same_id, 1);
    }

    #[test]
    fn shell_policy_terminal_prefix_and_uncertain_delivery() {
        let mut gate = Gate::new(17, 40).unwrap();
        let first = gate.binding;
        assert!(!gate
            .deliver(first, TerminalFrame::parse("abc").unwrap(), |_| panic!())
            .unwrap());
        let second = gate.binding;
        assert_ne!(first, second);
        for bad in ["\n".into(), "HEAD\n".into(), "a".repeat(38)] {
            assert!(gate
                .deliver(second, TerminalFrame::parse(&bad).unwrap(), |_| panic!())
                .is_err());
        }
        let part = || TerminalFrame::parse(&format!("{}\n", "0".repeat(37))).unwrap();
        assert!(gate
            .deliver(second, part(), |data| {
                assert_eq!(data.len(), 41);
                Ok(1)
            })
            .is_err());
        assert!(gate.deliver(second, part(), |_| panic!()).is_err());
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[test]
fn shell_policy_terminal_isolation() {
    use std::io::{IsTerminal, Read, Write};
    use std::os::fd::AsRawFd;
    let (mut unrelated, unrelated_slave) = open().unwrap();
    let (mut master, mut slave) = open().unwrap();
    assert!(slave.is_terminal() && unrelated_slave.is_terminal());
    assert_ne!(slave.as_raw_fd(), unrelated_slave.as_raw_fd());
    master.write_all(b"abc\n").unwrap();
    let mut buf = [0; 4];
    slave.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"abc\n");
    assert_eq!(
        master.read(&mut buf).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    drop((master, slave));
    assert_eq!(
        unrelated.read(&mut buf).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert!(unrelated_slave.is_terminal());
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[tokio::test]
async fn shell_policy_terminal_revoked_fence_writes_nothing() {
    use crate::sandbox::shell_lifecycle::ShellLifecycle;
    let control = ShellLifecycle::default();
    control.ready().await;
    control.request_cancel();
    let mut written_after_transition = 0;
    assert!(control
        .terminal_write(|| {
            written_after_transition += 1;
            Ok(1)
        })
        .is_err());
    assert_eq!(written_after_transition, 0);
}

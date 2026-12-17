//! Live tail of a still-running sandboxed child's output.
//!
//! `run_child_with_drain`
//! only materialises stdout/stderr when the child exits, so a backgrounded
//! 20-minute `cargo build` is a black box until it finishes. `LiveTail` is the
//! side channel that makes it observable: the drain loops tee every chunk they
//! read into a fixed-size ring, and `bash`'s `process_action: "poll"` / `"wait"`
//! render a snapshot of it.
//!
//! **Ring, not head.** A head-shaped live view would FREEZE at the first few
//! MiB — on exactly the long builds this exists for. The ring keeps the LAST
//! [`LIVE_TAIL_BYTES`] instead, so the view always tracks the frontier, and a
//! monotonic counter reports how much has flowed through in total.
//!
//! `drain_bounded` also retains a rolling tail window of its own, and that is
//! **not** a reason to delete this type: those fragments are assembled only
//! when the child exits, which is the moment this side channel stops being
//! needed. Mid-run, the ring is the only readable view of the frontier.
//!
//! **The bytes here are PRE-scrub.** They are the raw pipe bytes, before
//! [`crate::sandbox::scrub::scrub_and_gate_output`] has seen them. Every reader
//! must run the same scrub-and-gate floor the finished path runs before showing
//! a snapshot to a model or a human — see `bash_exec::partial_view`.

use crate::sync_primitives::Mutex;

/// Bytes retained per stream. Matches
/// `agents::background_persistence::PARTIAL_RESULT_TAIL_BYTES` — the byte gate
/// the codebase already uses for "a useful tail of a long-running thing".
pub const LIVE_TAIL_BYTES: usize = 8 * 1024;

/// Which stream a tee'd chunk belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveStream {
    Stdout,
    Stderr,
}

/// A point-in-time read of a [`LiveTail`].
///
/// `stdout` / `stderr` are the retained tail, trimmed to a UTF-8 codepoint
/// boundary at both ends by `trim_to_utf8_boundaries`. `*_total` counts **every**
/// byte the drain loop ever read for that stream, including bytes the ring has
/// since overwritten — so `total > tail.len()` is the honest signal that the
/// view is a window, not the whole output.
#[derive(Debug, Clone, Default)]
pub struct LiveSnapshot {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_total: u64,
    pub stderr_total: u64,
    /// A captured stream hit the block floor or exceeded its checkable context.
    pub(crate) withhold: bool,
}

impl LiveSnapshot {
    /// True when the child has not produced a single byte on either stream.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stdout_total == 0 && self.stderr_total == 0
    }
}

/// Fixed-capacity byte ring plus a monotonic total.
struct Ring {
    buf: std::collections::VecDeque<u8>,
    cap: usize,
    total: u64,
    withhold: bool,
}

impl Ring {
    fn new(cap: usize) -> Self {
        Self {
            buf: Default::default(),
            cap,
            total: 0,
            withhold: false,
        }
    }

    /// Append `bytes`, evicting the oldest bytes once the ring is full.
    /// `total` always counts the full input, evicted or not.
    fn push(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len() as u64);
        let keep = self.cap.saturating_sub(bytes.len());
        self.buf.drain(..self.buf.len().saturating_sub(keep));
        self.buf
            .extend(&bytes[bytes.len().saturating_sub(self.cap)..]);
    }

    fn retained(&self) -> Vec<u8> {
        let (front, back) = self.buf.as_slices();
        [front, back].concat()
    }

    // Only the final unterminated line can span the next chunk.
    fn unfinished_line(&self) -> std::borrow::Cow<'_, [u8]> {
        let (front, back) = self.buf.as_slices();
        if let Some(i) = back.iter().rposition(|&byte| byte == b'\n') {
            return std::borrow::Cow::Borrowed(&back[i + 1..]);
        }
        let start = front
            .iter()
            .rposition(|&byte| byte == b'\n')
            .map_or(0, |i| i + 1);
        if back.is_empty() {
            return std::borrow::Cow::Borrowed(&front[start..]);
        }
        std::borrow::Cow::Owned([&front[start..], back].concat())
    }

    /// Check the overlap before eviction, including lines that no caller ever
    /// reads. Overlong unbroken lines cannot be verified once their prefix is
    /// gone; conservatively latch non-disclosure instead of guessing.
    fn check_before_eviction(&mut self, bytes: &[u8]) {
        if self.withhold || bytes.is_empty() {
            return;
        }
        use crate::secrets::leak_detector::{default_patterns_bytes, is_block_class_secret};
        let trailing = self.unfinished_line();
        for (index, line) in bytes.split_inclusive(|&byte| byte == b'\n').enumerate() {
            let prefix = if index == 0 { trailing.as_ref() } else { &[] };
            let content_len = line.len() - usize::from(line.ends_with(b"\n"));
            if prefix.len().saturating_add(content_len) > self.cap {
                self.withhold = true;
                return;
            }
            let joined;
            let candidate = if prefix.is_empty() {
                line
            } else {
                joined = [prefix, line].concat();
                &joined
            };
            if default_patterns_bytes()
                .iter()
                .any(|(name, pattern)| is_block_class_secret(name) && pattern.is_match(candidate))
            {
                self.withhold = true;
                return;
            }
        }
    }
}

/// Drop a leading UTF-8 continuation run and a trailing incomplete sequence.
/// Genuinely invalid bytes in the middle are left alone — binary output stays
/// as it was, and the caller's lossy conversion decides how to render it.
fn trim_to_utf8_boundaries(mut bytes: Vec<u8>) -> Vec<u8> {
    let mut start = 0usize;
    while start < bytes.len()
        && bytes
            .get(start)
            .copied()
            .is_some_and(|b| (b & 0xC0) == 0x80)
    {
        start += 1;
    }
    if start > 0 {
        bytes.drain(..start);
    }
    // `Utf8Error::error_len() == None` means "unexpected end of input", i.e. a
    // multi-byte sequence cut short — exactly the frontier case. Any other
    // error is real corruption and is preserved.
    if let Err(e) = std::str::from_utf8(&bytes) {
        if e.error_len().is_none() {
            bytes.truncate(e.valid_up_to());
        }
    }
    bytes
}

/// The OS child behind a tail, and the one party waiting to hear about it.
///
/// A rendezvous rather than a channel: the driver reports the pid once
/// ([`LiveTail::set_child_pid`]) and the registry registers one hook once
/// ([`LiveTail::on_child_pid`]), in whichever order the two tasks happen to
/// run, and the hook fires exactly once with that pid. The pid stays readable
/// afterwards ([`LiveTail::child_pid`]).
struct ChildSlot {
    pid: Option<u32>,
    hook: Option<Box<dyn FnOnce(u32) + Send>>,
}

/// Per-stream live tails for one running child. Cheap to clone as an
/// `Arc<LiveTail>`: the drain loops hold one clone each, the registry holds one
/// for as long as the job is running, and the exec-context task-local
/// [`crate::sandbox::context::LIVE_TAIL`] carries it from the spawning tool down
/// to the platform driver.
///
/// The same handle also carries the child's pid back UP that path: the driver
/// is the only party that ever holds the `Child`, and the registry — which
/// owns the durable journal row — never sees it. The tail is the one object
/// both already share, so the pid rides it rather than a new channel.
pub struct LiveTail {
    stdout: Mutex<Ring>,
    stderr: Mutex<Ring>,
    child: Mutex<ChildSlot>,
    activity: Mutex<(u64, Option<std::time::Instant>)>,
    child_ready: tokio::sync::Notify,
    pub(crate) output_ready: tokio::sync::Notify,
    check_before_eviction: bool,
}

impl LiveTail {
    /// A tail retaining [`LIVE_TAIL_BYTES`] per stream.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(LIVE_TAIL_BYTES)
    }

    /// A shell tail that checks block-class output before ring eviction.
    pub(crate) fn for_shell() -> Self {
        Self {
            check_before_eviction: true,
            ..Self::new()
        }
    }

    /// A tail retaining `cap` bytes per stream. Exposed for tests that want to
    /// exercise ring wrap without pushing 8 KiB.
    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            stdout: Mutex::new(Ring::new(cap)),
            stderr: Mutex::new(Ring::new(cap)),
            check_before_eviction: false,
            activity: Mutex::new((0, None)),
            child_ready: tokio::sync::Notify::new(),
            output_ready: tokio::sync::Notify::new(),
            child: Mutex::new(ChildSlot {
                pid: None,
                hook: None,
            }),
        }
    }

    /// The driver's one report of the OS child. Fires the hook registered by
    /// [`Self::on_child_pid`] (now, or when one arrives); a second report is
    /// ignored — one child per tail, and the first pid is the one the drain
    /// loops are reading.
    pub fn set_child_pid(&self, pid: u32) {
        let hook = {
            let mut slot = self.child.lock().unwrap_or_else(|e| e.into_inner());
            if slot.pid.is_some() {
                return;
            }
            slot.pid = Some(pid);
            slot.hook.take()
        };
        self.child_ready.notify_one();
        // Outside the slot lock: the hook does a file write.
        if let Some(hook) = hook {
            hook(pid);
        }
    }

    /// Run `hook` once with the child's pid — immediately if the driver has
    /// already reported it, otherwise when it does. A hook registered while
    /// another is still waiting replaces it: there is one registrant
    /// (`ProcessRegistry::attach_live`), so a second registration is the same
    /// party re-attaching, not a second listener.
    pub fn on_child_pid(&self, hook: Box<dyn FnOnce(u32) + Send>) {
        let mut slot = self.child.lock().unwrap_or_else(|e| e.into_inner());
        match slot.pid {
            Some(pid) => {
                drop(slot);
                hook(pid);
            }
            None => slot.hook = Some(hook),
        }
    }

    /// The pid the driver reported, if it has.
    #[must_use]
    pub fn child_pid(&self) -> Option<u32> {
        self.child.lock().unwrap_or_else(|e| e.into_inner()).pid
    }

    /// Wait for the provider to report a child. The log supervisor has one waiter.
    pub(crate) async fn wait_for_child_pid(&self) {
        if self.child_pid().is_none() {
            self.child_ready.notified().await;
        }
    }

    /// Tee one freshly-read chunk into the ring for `stream`.
    pub fn push(&self, stream: LiveStream, bytes: &[u8]) {
        // P7: a panic while another thread held this leaf lock must not wedge
        // the drain loop — the tail is observability, never correctness.
        let mut ring = match stream {
            LiveStream::Stdout => self.stdout.lock().unwrap_or_else(|e| e.into_inner()),
            LiveStream::Stderr => self.stderr.lock().unwrap_or_else(|e| e.into_inner()),
        };
        if self.check_before_eviction {
            ring.check_before_eviction(bytes);
        }
        ring.push(bytes);
        if !bytes.is_empty() {
            let mut activity = self
                .activity
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            activity.0 = activity.0.saturating_add(1);
            activity.1 = Some(std::time::Instant::now());
            drop(activity);
            drop(ring);
            self.output_ready.notify_waiters();
        }
    }

    pub(crate) fn activity(&self) -> (u64, Option<std::time::Instant>) {
        *self
            .activity
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Read both rings. The two locks are taken one at a time, so a snapshot is
    /// not a consistent cut across streams — stdout may be a few bytes fresher
    /// than stderr. That is fine for a progress view and keeps the tee lock-free
    /// with respect to the other stream's drain loop.
    #[must_use]
    pub fn snapshot(&self) -> LiveSnapshot {
        let mut snapshot = self.source_snapshot();
        snapshot.stdout = trim_to_utf8_boundaries(snapshot.stdout);
        snapshot.stderr = trim_to_utf8_boundaries(snapshot.stderr);
        snapshot
    }

    /// Untrimmed bytes; the origin of each slice is `total - len`.
    pub(crate) fn source_snapshot(&self) -> LiveSnapshot {
        let (stdout, stdout_total, stdout_withheld) = {
            let ring = self.stdout.lock().unwrap_or_else(|e| e.into_inner());
            (ring.retained(), ring.total, ring.withhold)
        };
        let (stderr, stderr_total, stderr_withheld) = {
            let ring = self.stderr.lock().unwrap_or_else(|e| e.into_inner());
            (ring.retained(), ring.total, ring.withhold)
        };
        LiveSnapshot {
            stdout,
            stderr,
            stdout_total,
            stderr_total,
            withhold: stdout_withheld || stderr_withheld,
        }
    }
}

impl Default for LiveTail {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_matches_linear_tail_and_unfinished_line_across_wraps() {
        for cap in [0, 1, 2, 7, 31, 512, LIVE_TAIL_BYTES] {
            let mut ring = Ring::new(cap);
            let mut all = Vec::new();
            for size in [0, 1, cap, 3, cap + 1, 0, 2, cap / 2, cap + 5, 1, 11] {
                let block = (0..size).map(|i| (i % 251) as u8).collect::<Vec<_>>();
                ring.push(&block);
                all.extend(block);
                let expected = &all[all.len().saturating_sub(cap)..];
                assert_eq!(ring.total, all.len() as u64);
                assert_eq!(ring.retained(), expected);
                assert_eq!(
                    ring.unfinished_line().as_ref(),
                    expected.rsplit(|b| *b == b'\n').next().unwrap()
                );
            }
        }
    }

    #[test]
    fn split_block_marker_is_withheld_across_physical_wrap_and_eviction() {
        let mut tail = LiveTail::with_capacity(64);
        tail.check_before_eviction = true;
        tail.push(LiveStream::Stdout, &[b'\n'; 60]);
        tail.push(LiveStream::Stdout, b"-----BEGIN RSA ");
        assert!(!tail.snapshot().withhold);
        tail.push(LiveStream::Stdout, b"PRIVATE KEY-----\n");
        tail.push(LiveStream::Stdout, &[b'\n'; 65]);
        assert!(tail.snapshot().withhold);
    }

    #[test]
    fn short_writes_are_returned_whole() {
        let t = LiveTail::with_capacity(64);
        t.push(LiveStream::Stdout, b"hello ");
        t.push(LiveStream::Stdout, b"world");
        let s = t.snapshot();
        assert_eq!(s.stdout, b"hello world");
        assert_eq!(s.stdout_total, 11);
        assert!(s.stderr.is_empty());
        assert_eq!(s.stderr_total, 0);
    }

    #[test]
    fn streams_are_independent() {
        let t = LiveTail::with_capacity(64);
        t.push(LiveStream::Stdout, b"out");
        t.push(LiveStream::Stderr, b"errr");
        let s = t.snapshot();
        assert_eq!(s.stdout, b"out");
        assert_eq!(s.stderr, b"errr");
        assert_eq!(s.stdout_total, 3);
        assert_eq!(s.stderr_total, 4);
    }

    /// The whole point of a ring: past capacity we keep the NEWEST bytes.
    /// A head-shaped buffer would still be showing "aaaa" here — the freeze
    /// this type exists to avoid.
    #[test]
    fn ring_wraps_and_keeps_the_tail_not_the_head() {
        let t = LiveTail::with_capacity(8);
        t.push(LiveStream::Stdout, b"aaaaaaaa"); // fills exactly
        assert_eq!(t.snapshot().stdout, b"aaaaaaaa");
        t.push(LiveStream::Stdout, b"bcd");
        let s = t.snapshot();
        assert_eq!(s.stdout, b"aaaaabcd", "oldest three bytes evicted");
        assert_eq!(s.stdout_total, 11);
    }

    #[test]
    fn a_single_write_larger_than_capacity_keeps_its_own_tail() {
        let t = LiveTail::with_capacity(4);
        t.push(LiveStream::Stdout, b"0123456789");
        let s = t.snapshot();
        assert_eq!(s.stdout, b"6789");
        assert_eq!(s.stdout_total, 10);
    }

    /// The total must survive many wraps exactly — it is what tells the model
    /// "you are looking at 4 bytes of a 400-byte stream".
    #[test]
    fn total_is_exact_across_many_wraps() {
        let t = LiveTail::with_capacity(4);
        for _ in 0..100 {
            t.push(LiveStream::Stdout, b"xyzw");
        }
        let s = t.snapshot();
        assert_eq!(s.stdout_total, 400);
        assert_eq!(s.stdout.len(), 4, "ring stays bounded");
    }

    #[test]
    fn empty_tail_reports_empty() {
        let t = LiveTail::with_capacity(16);
        assert!(t.snapshot().is_empty());
        t.push(LiveStream::Stderr, b"x");
        assert!(!t.snapshot().is_empty());
    }

    /// The ring cuts at a byte offset, so the front of a wrapped view lands
    /// mid-codepoint. The read side must advance past the continuation bytes
    /// rather than hand back a fragment that renders as U+FFFD.
    #[test]
    fn wrapped_front_never_starts_mid_codepoint() {
        // 4 euro signs = 12 bytes; a 10-byte ring drops the first 2 bytes of
        // the leading euro sign, leaving one continuation byte at the front.
        let t = LiveTail::with_capacity(10);
        t.push(LiveStream::Stdout, "€€€€".as_bytes());
        let s = t.snapshot();
        assert_eq!(
            std::str::from_utf8(&s.stdout).expect("front trimmed to a boundary"),
            "€€€"
        );
        assert_eq!(s.stdout_total, 12);
    }

    /// The frontier case: the drain loop read the lead byte of a codepoint but
    /// not its continuation bytes yet. Drop the partial rather than corrupt it.
    #[test]
    fn trailing_partial_codepoint_is_dropped_until_it_arrives() {
        let t = LiveTail::with_capacity(64);
        let euro = "€".as_bytes();
        t.push(LiveStream::Stdout, b"ok");
        t.push(LiveStream::Stdout, &euro[..2]); // half a euro sign
        let s = t.snapshot();
        assert_eq!(std::str::from_utf8(&s.stdout).unwrap(), "ok");
        assert_eq!(s.stdout_total, 4, "total still counts the bytes read");
        // The rest arrives on the next read → the character appears whole.
        t.push(LiveStream::Stdout, &euro[2..]);
        assert_eq!(
            std::str::from_utf8(&t.snapshot().stdout).unwrap(),
            "ok€",
            "the codepoint materialises once complete"
        );
    }

    /// Genuinely invalid bytes in the middle are NOT silently eaten — only the
    /// two frontier cuts are trimmed. Binary output stays byte-visible.
    #[test]
    fn interior_invalid_bytes_are_preserved() {
        let t = LiveTail::with_capacity(64);
        t.push(LiveStream::Stdout, b"a\xffb");
        assert_eq!(t.snapshot().stdout, b"a\xffb");
    }

    #[test]
    fn zero_capacity_still_counts_bytes() {
        let t = LiveTail::with_capacity(0);
        t.push(LiveStream::Stdout, b"anything");
        let s = t.snapshot();
        assert!(s.stdout.is_empty());
        assert_eq!(s.stdout_total, 8, "the counter is independent of the ring");
    }

    /// The child slot is a rendezvous, not a mailbox: whichever of the two
    /// sides arrives first, the hook runs exactly once with the one pid the
    /// driver reported. A second report is ignored — one child per tail.
    #[test]
    fn the_child_pid_fires_the_hook_whichever_side_arrives_first() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (t, t2) = (LiveTail::new(), LiveTail::new());
        // Hook first, pid second.
        let s = seen.clone();
        t.on_child_pid(Box::new(move |p| s.lock().unwrap().push(p)));
        t.set_child_pid(41);
        // Pid first, hook second.
        t2.set_child_pid(42);
        let s = seen.clone();
        t2.on_child_pid(Box::new(move |p| s.lock().unwrap().push(p)));
        t2.set_child_pid(43); // one child per tail: ignored
        assert_eq!(
            (&*seen.lock().unwrap(), t.child_pid(), t2.child_pid()),
            (&vec![41, 42], Some(41), Some(42))
        );
    }
}

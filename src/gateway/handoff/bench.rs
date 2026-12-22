//! Test-only Core events consumed by `handoff_trace.measure_core`.

use crate::providers::message::{ContentBlock, UnifiedMessage};
use crate::session::{events::EventSeq, projection::row_id, SessionId};
use crate::thinker::nudges::user_interjection_note;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);

pub(crate) fn session_max_messages(value: Option<&str>, default: usize) -> usize {
    match value {
        Some("1002") => 1002,
        _ => default,
    }
}

/// Move one timer from RPC arrival to successful completion. Drop it on failure.
pub(crate) struct HandoffTimer {
    received: Duration,
    projection: Duration,
    storage: Duration,
    path: Option<PathBuf>,
}

#[must_use = "hold the guard for the measured operation"]
pub(crate) struct Phase {
    start: Instant,
    total: fn(&mut HandoffTimer) -> &mut Duration,
}

impl Drop for Phase {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        update(|sample| *(self.total)(&mut sample.timer) += elapsed);
    }
}

pub(crate) fn storage() -> Phase {
    Phase {
        start: Instant::now(),
        total: |timer| &mut timer.storage,
    }
}

pub(crate) fn projection() -> Phase {
    Phase {
        start: Instant::now(),
        total: |timer| &mut timer.projection,
    }
}

// Only the admitted worker can move the RPC clock into its first model assembly.
#[derive(Clone)]
pub(crate) struct SendTimer(Arc<Mutex<Option<HandoffTimer>>>);

impl std::fmt::Debug for SendTimer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SendTimer")
    }
}

impl SendTimer {
    pub(crate) fn new(timer: HandoffTimer) -> Option<Self> {
        timer
            .path
            .is_some()
            .then(|| Self(Arc::new(Mutex::new(Some(timer)))))
    }

    pub(crate) fn take(&self) -> Option<HandoffTimer> {
        self.0.lock().unwrap().take()
    }
}

struct Sample {
    timer: HandoffTimer,
    rows: Option<Vec<ProjectedRow>>,
}

tokio::task_local! {
    static SAMPLE: RefCell<Option<Sample>>;
}

pub(crate) async fn scope<F: Future>(
    timer: impl Into<Option<HandoffTimer>>,
    future: F,
) -> F::Output {
    let Some(timer) = timer.into().filter(|t| t.path.is_some()) else {
        return future.await;
    };
    let sample = Sample { timer, rows: None };
    SAMPLE.scope(RefCell::new(Some(sample)), future).await
}

fn update(f: impl FnOnce(&mut Sample)) {
    let _ = SAMPLE.try_with(|cell| {
        if let Some(sample) = cell.borrow_mut().as_mut() {
            f(sample);
        }
    });
}

fn take_sample() -> Option<Sample> {
    SAMPLE.try_with(RefCell::take).ok().flatten()
}

pub(crate) fn switched(request_id: &str) -> io::Result<()> {
    if let Some(sample) = take_sample() {
        sample.timer.switched(request_id)?;
    }
    Ok(())
}

struct ProjectedRow {
    seq: EventSeq,
    assistant: Option<String>,
    text: String,
}

pub(crate) fn start_prefix() {
    update(|sample| sample.rows = Some(Vec::new()));
}

pub(crate) fn discard_prefix() {
    update(|sample| sample.rows = None);
}

pub(crate) fn projected(seq: EventSeq, assistant: Option<&str>, text: &str) {
    update(|sample| {
        let Some(rows) = &mut sample.rows else {
            return;
        };
        rows.push(ProjectedRow {
            seq,
            assistant: assistant.map(str::to_owned),
            text: text.to_owned(),
        });
    });
}

// The collector accepts complete text histories only. A summary, a shorter
// window, or a different role invalidates the sample, never the model request.
pub(crate) fn ready(run: &str, session: &SessionId, messages: &[UnifiedMessage]) -> io::Result<()> {
    let end = ORIGIN.elapsed();
    let Some(Sample {
        timer,
        rows: Some(rows),
    }) = take_sample()
    else {
        return Ok(());
    };
    let Some((UnifiedMessage::User { .. }, history)) = messages.split_last() else {
        return Ok(());
    };
    if history.is_empty() || history.len() != rows.len() {
        return Ok(());
    }
    let mut after_assistant = false;
    for (row, message) in rows.iter().zip(history) {
        let user = row.assistant.is_none();
        let blocks = match (user, message) {
            (true, UnifiedMessage::User { content }) => content,
            (false, UnifiedMessage::Assistant { content }) => content,
            _ => return Ok(()),
        };
        let [ContentBlock::Text { text, .. }] = blocks.as_slice() else {
            return Ok(());
        };
        if user && after_assistant {
            if *text != user_interjection_note(&row.text) {
                return Ok(());
            }
        } else if text != &row.text {
            return Ok(());
        }
        after_assistant |= !user;
    }
    timer.finish(Completion::Ready(run, &session.to_key_string(), &rows), end)
}

enum Completion<'a> {
    Switched(&'a str),
    Ready(&'a str, &'a str, &'a [ProjectedRow]),
}

impl HandoffTimer {
    pub(crate) fn received() -> Self {
        Self {
            received: ORIGIN.elapsed(),
            projection: Duration::ZERO,
            storage: Duration::ZERO,
            path: std::env::var_os("ALEPH_HANDOFF_TRACE").map(PathBuf::from),
        }
    }

    /// Call only after the switch commits.
    fn switched(self, request_id: &str) -> io::Result<()> {
        self.finish(Completion::Switched(request_id), ORIGIN.elapsed())
    }

    fn finish(self, completion: Completion<'_>, end: Duration) -> io::Result<()> {
        let end = end.as_nanos();
        let Some(path) = self.path else { return Ok(()) };
        let mut event = json!({
            "v": 1,
            "pid": std::process::id(),
            "received_ns": self.received.as_nanos(),
            "projection_ns": self.projection.as_nanos(),
            "storage_ns": self.storage.as_nanos(),
        });
        match completion {
            Completion::Switched(request_id) => {
                event["kind"] = json!("switched");
                event["request_id"] = json!(request_id);
                event["committed_ns"] = json!(end);
            }
            Completion::Ready(run_id, key, rows) => {
                event["kind"] = json!("ready");
                event["run_id"] = json!(run_id);
                event["ready_ns"] = json!(end);
                event["rows"] = rows
                    .iter()
                    .map(|row| {
                        json!({
                            "id": row_id(key, row.seq),
                            "author": row.assistant.as_deref().unwrap_or("user"),
                            "sha256": hex::encode(Sha256::digest(row.text.as_bytes())),
                        })
                    })
                    .collect();
            }
        }
        let mut line = serde_json::to_vec(&event)?;
        line.push(b'\n');
        append(&path, &line)
    }
}

#[cfg(unix)]
fn append(path: &Path, line: &[u8]) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.mode() & 0o077 != 0
        || metadata.nlink() != 1
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    file.lock()?;
    let start = file.metadata()?.len();
    if let Err(error) = file.write_all(line) {
        // A short write missing only the newline would still parse as valid JSON.
        file.set_len(start)?;
        return Err(error);
    }
    Ok(())
}

#[cfg(not(unix))]
fn append(_path: &Path, _line: &[u8]) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[test]
fn session_max_messages_accepts_only_the_500_turn_window() {
    assert_eq!(session_max_messages(Some("1002"), 100), 1002);
    assert_eq!(session_max_messages(None, 100), 100);
    for value in ["", "1001", "1003", "01002", "+1002", "1002 ", " 1002", "x"] {
        assert_eq!(session_max_messages(Some(value), 100), 100, "{value:?}");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use std::fs;
    use std::os::unix::fs::{symlink, PermissionsExt};
    use std::path::Path;
    use tempfile::NamedTempFile;

    fn timer(path: &Path) -> HandoffTimer {
        HandoffTimer {
            path: Some(path.to_owned()),
            ..HandoffTimer::received()
        }
    }

    #[tokio::test]
    async fn handoff_timer_records_only_completed_work_across_tasks() {
        let file = NamedTempFile::new().unwrap();
        drop(timer(file.path()));
        let mut measured_storage = Duration::ZERO;
        scope(timer(file.path()), async {
            for _ in 0..2 {
                let _phase = storage();
                let start = Instant::now();
                tokio::time::sleep(Duration::from_millis(2)).await;
                measured_storage += start.elapsed();
            }
            switched("request").unwrap();
        })
        .await;
        let send = SendTimer::new(timer(file.path())).unwrap();
        let clone = send.clone();
        tokio::spawn(scope(send.take(), async {
            {
                let _phase = projection();
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            let text = "再试一次\nPRIVATE";
            start_prefix();
            projected(3, None, text);
            projected(7, Some("main"), text);
            ready(
                "run",
                &SessionId::main("main"),
                &[
                    UnifiedMessage::user(text),
                    UnifiedMessage::assistant(text),
                    UnifiedMessage::user("next"),
                ],
            )
            .unwrap();
        }))
        .await
        .unwrap();
        assert!(clone.take().is_none());

        let trace = fs::read_to_string(file.path()).unwrap();
        assert!(!trace.contains("PRIVATE"));
        let events: Vec<Value> = trace
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(events.len(), 2);
        let (switch, ready) = (&events[0], &events[1]);
        for event in &events {
            assert_eq!(event["pid"], std::process::id());
            assert_eq!(event["v"], 1);
        }
        assert_eq!(switch["kind"], "switched");
        assert_eq!(switch["request_id"], "request");
        assert!(switch["storage_ns"].as_u64().unwrap() >= measured_storage.as_nanos() as u64);
        assert_eq!(switch["projection_ns"], 0);
        let committed_ns = switch["committed_ns"].as_u64().unwrap();
        let received_ns = ready["received_ns"].as_u64().unwrap();
        assert!(
            committed_ns - switch["received_ns"].as_u64().unwrap()
                >= switch["storage_ns"].as_u64().unwrap()
        );
        assert!(received_ns >= committed_ns);
        assert!(
            ready["ready_ns"].as_u64().unwrap() - received_ns
                >= ready["projection_ns"].as_u64().unwrap()
        );
        assert_eq!(ready["kind"], "ready");
        assert_eq!(ready["run_id"], "run");
        assert!(ready["projection_ns"].as_u64().unwrap() >= 2_000_000);
        assert_eq!(ready["storage_ns"], 0);
        let digest = "97d6d19679d24f6d1a6ac5c65eda8691802cd6e12aa63106e710c2b74e6400f0";
        assert_eq!(
            ready["rows"],
            json!([
                {"id":"agent:main:main:3", "author":"user", "sha256":digest},
                {"id":"agent:main:main:7", "author":"main", "sha256":digest}
            ])
        );
    }

    #[tokio::test]
    async fn ready_rejects_history_seen_only_before_the_final_check() {
        let file = NamedTempFile::new().unwrap();
        let session = SessionId::main("main");
        let messages = [
            UnifiedMessage::assistant("same"),
            UnifiedMessage::user("next"),
        ];
        for run in ["unchecked", "discarded", "verified"] {
            scope(timer(file.path()), async {
                projected(1, Some("initial"), "same");
                if run != "unchecked" {
                    start_prefix();
                    projected(2, Some("stale"), "same");
                    discard_prefix();
                }
                if run == "verified" {
                    projected(3, Some("retry"), "same");
                    start_prefix();
                    projected(4, Some("final"), "same");
                }
                ready(run, &session, &messages).unwrap();
            })
            .await;
        }
        let trace = fs::read_to_string(file.path()).unwrap();
        let events: Vec<Value> = trace
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["run_id"], "verified");
        assert_eq!(events[0]["rows"][0]["author"], "final");
        assert_eq!(events[0]["rows"][0]["id"], "agent:main:main:4");
    }

    #[tokio::test]
    async fn ready_requires_the_ordered_fitted_request_and_excludes_the_current_input() {
        let file = NamedTempFile::new().unwrap();
        let session = SessionId::main("main");
        let rows = [
            (None, "PRIVATE"),
            (Some("main"), "PRIVATE"),
            (None, "PRIVATE"),
            (Some("explore"), "last"),
        ];
        let messages = [
            UnifiedMessage::user("PRIVATE"),
            UnifiedMessage::assistant("PRIVATE"),
            UnifiedMessage::user(user_interjection_note("PRIVATE")),
            UnifiedMessage::assistant("last"),
            UnifiedMessage::user("PRIVATE_CURRENT"),
        ];
        let mut reordered = messages.clone();
        reordered.swap(1, 3);
        let mut wrong_role = messages.clone();
        wrong_role[0] = UnifiedMessage::assistant("PRIVATE");
        let mut summary = messages.clone();
        summary[0] = UnifiedMessage::user("[Historical summary]");
        for fitted in [&messages[2..], &reordered, &wrong_role, &summary, &messages] {
            scope(timer(file.path()), async {
                start_prefix();
                for (i, (assistant, text)) in rows.into_iter().enumerate() {
                    projected(i as u64, assistant, text);
                }
                ready("run", &session, fitted).unwrap();
                ready("run", &session, &messages).unwrap();
            })
            .await;
        }
        let line = fs::read_to_string(file.path()).unwrap();
        assert!(!line.contains("PRIVATE"));
        let event: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(event["run_id"], "run");
        let observed = event["rows"].as_array().unwrap();
        assert_eq!(observed.len(), 4);
        for (i, author) in ["user", "main", "user", "explore"].iter().enumerate() {
            assert_eq!(observed[i]["id"], format!("agent:main:main:{i}"));
            assert_eq!(observed[i]["author"], *author);
            assert_eq!(
                observed[i]["sha256"],
                hex::encode(Sha256::digest(rows[i].1.as_bytes()))
            );
        }
    }

    #[test]
    fn handoff_timer_requires_an_existing_private_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace");
        assert!(timer(&path).switched("request").is_err());
        assert!(!path.exists());
        assert!(timer(dir.path()).switched("request").is_err());
        let file = NamedTempFile::new_in(dir.path()).unwrap();
        symlink(file.path(), &path).unwrap();
        assert!(timer(&path).switched("request").is_err());
        fs::set_permissions(file.path(), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(timer(file.path()).switched("request").is_err());
        assert_eq!(file.as_file().metadata().unwrap().len(), 0);
    }
}

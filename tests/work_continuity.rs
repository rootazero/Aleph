//! Subprocess drivers for qa/work_continuity/{probe,bench}.py.

use std::env;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Instant;

use alephcore::gateway::session_store::{
    file_backend::{FileSessionStore, FileSessionStoreConfig},
    types::MessageRecord,
    SessionStore,
};
use alephcore::routing::session_key::SessionKey;
use alephcore::session::events::{now_ms, Durability, MessageContent, SessionEvent, TurnTrigger};
use alephcore::session::store::{migrate_add_session_events, SqliteEventStore};
use alephcore::session::SessionEventStore;
use alephcore::tasks::coordination::{
    store::SqliteCoordTaskStore, CoordTaskStatus, CoordTaskStore, CoordTaskUpdate, NewCoordTask,
    Priority,
};
use alephcore::utils::sqlite_open::open_sqlite_safe;
use serde_json::json;

fn send(message: serde_json::Value) {
    // Start a fresh line even when libtest has printed a test name without a newline.
    println!("\nCONTINUITY {message}");
    io::stdout().flush().unwrap();
}

fn after_ack(id: String) -> ! {
    send(json!({"effect": id}));
    let mut reply = String::new();
    io::stdin().read_line(&mut reply).unwrap();
    assert_eq!(reply.trim(), "ok");
    send(json!({"ack": id}));
    // Keep the store alive until killed. EOF also releases an orphaned driver.
    io::stdin().read_line(&mut reply).unwrap();
    panic!("parent disconnected before kill");
}

#[tokio::test]
#[ignore = "started by qa/work_continuity/probe.py"]
async fn child_driver() {
    let root = PathBuf::from(env::var_os("CONTINUITY_ROOT").unwrap());
    let point = env::var("CONTINUITY_POINT").unwrap();
    assert!(matches!(
        point.as_str(),
        "before_write" | "after_commit" | "after_effect" | "after_ack"
    ));
    let write_id = match env::var("CONTINUITY_ROLE").unwrap().as_str() {
        "writer" => Some(env::var("CONTINUITY_SEED").unwrap()),
        "reader" => None,
        role => panic!("unknown role {role}"),
    };
    if point == "before_write" && write_id.is_some() {
        send(json!({"before_write":true}));
        io::stdin().read_line(&mut String::new()).unwrap();
        panic!("parent disconnected before kill");
    }
    let key = SessionKey::main("continuity");
    let visible: Vec<String> = match env::var("CONTINUITY_BACKEND").unwrap().as_str() {
        "sqlite" => {
            let conn = rusqlite::Connection::open(root.join("events.sqlite")).unwrap();
            migrate_add_session_events(&conn).unwrap();
            let store = SqliteEventStore::new(conn);
            if let Some(id) = write_id {
                let at = now_ms();
                let event = SessionEvent::TurnStarted {
                    turn_id: uuid::Uuid::from_u128(id.parse().unwrap()),
                    trigger: TurnTrigger::UserMessage,
                    at,
                };
                store.append(&key, 1, &event, at).await.unwrap();
                after_ack(id);
            }
            store
                .load_all_events(&key)
                .await
                .unwrap()
                .into_iter()
                .map(|row| match row.event {
                    SessionEvent::TurnStarted { turn_id, .. } => turn_id.as_u128().to_string(),
                    other => panic!("unexpected event {other:?}"),
                })
                .collect()
        }
        "file" => {
            let store = FileSessionStore::new(FileSessionStoreConfig {
                base_dir: root,
                max_messages: 100,
                compaction_keep: 50,
                session_expiry_secs: 86400,
            })
            .unwrap();
            if let Some(id) = write_id {
                store.get_or_create(&key).await.unwrap();
                store
                    .append_message(
                        &key,
                        MessageRecord {
                            id: id.clone(),
                            role: "user".into(),
                            content: "continuity".into(),
                            timestamp: now_ms(),
                            metadata: None,
                            input_tokens: 0,
                            output_tokens: 0,
                            tool_call_id: None,
                            tool_name: None,
                        },
                    )
                    .await
                    .unwrap();
                after_ack(id);
            }
            store
                .get_history(&key, None)
                .await
                .unwrap()
                .into_iter()
                .map(|row| row.id)
                .collect()
        }
        backend => panic!("unknown backend {backend}"),
    };
    send(json!({"visible": visible}));
}

async fn panel_tasks(path: &std::path::Path, write: bool) -> serde_json::Value {
    let tasks = SqliteCoordTaskStore::new(open_sqlite_safe(path).unwrap());
    tasks.migrate().await.unwrap();
    if write {
        let mut blocked_by = vec![];
        for number in 25..=27 {
            let task = tasks
                .create_task(NewCoordTask {
                    team_id: None,
                    subject: number.to_string(),
                    description: String::new(),
                    owner: None,
                    priority: Priority::Normal,
                    blocked_by,
                    metadata: if number == 26 {
                        json!({"revision":"v5", "platform_order":["desktop","web","ios"], "receipts":{"desktop":"v5","web":"v5","ios":"v4"}})
                    } else {
                        json!({})
                    },
                })
                .await
                .unwrap();
            if number < 27 {
                tasks
                    .update_task(
                        &task.id,
                        CoordTaskUpdate {
                            status: Some(if number == 25 {
                                CoordTaskStatus::Completed
                            } else {
                                CoordTaskStatus::InProgress
                            }),
                            result: (number == 25).then(|| "integration-v5".to_owned()),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
            }
            blocked_by = vec![task.id];
        }
    }
    let mut rows = tasks.list_tasks(Default::default()).await.unwrap();
    rows.sort_by(|a, b| a.subject.cmp(&b.subject));
    json!(rows)
}

// Count successful SQLite VFS calls, including checkpoints. These are not device flushes.
mod io_counts {
    use rusqlite::{ffi::*, Connection};
    use std::ffi::c_void;
    use std::sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        OnceLock,
    };

    pub static PAUSE_SYNC: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    static SYNCS: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);

    #[repr(C)]
    struct Counted {
        methods: sqlite3_io_methods,
        original: sqlite3_io_methods,
    }

    // SAFETY: Only installed on this driver's open files. The first field of
    // each static Counted is the methods table, and the original receives the
    // same file pointer, buffer, offset and flags that SQLite supplied.
    unsafe extern "C" fn sync(file: *mut sqlite3_file, flags: i32) -> i32 {
        let table = &*(*file).pMethods.cast::<Counted>();
        if PAUSE_SYNC.swap(false, Relaxed) {
            super::hold_barrier();
        }
        let rc = table.original.xSync.unwrap()(file, flags);
        if rc == SQLITE_OK {
            SYNCS.fetch_add(1, Relaxed);
        }
        rc
    }

    unsafe extern "C" fn write(
        file: *mut sqlite3_file,
        data: *const c_void,
        n: i32,
        offset: i64,
    ) -> i32 {
        let table = &*(*file).pMethods.cast::<Counted>();
        let rc = table.original.xWrite.unwrap()(file, data, n, offset);
        if rc == SQLITE_OK {
            BYTES.fetch_add(n as u64, Relaxed);
        }
        rc
    }

    pub fn install(conn: &mut Connection) {
        static DB: OnceLock<Counted> = OnceLock::new();
        static WAL: OnceLock<Counted> = OnceLock::new();
        for (op, table) in [
            (SQLITE_FCNTL_FILE_POINTER, &DB),
            (SQLITE_FCNTL_JOURNAL_POINTER, &WAL),
        ] {
            let mut file: *mut sqlite3_file = std::ptr::null_mut();
            // SAFETY: The migrated WAL connection is exclusively owned here.
            // Both file controls return live sqlite3_file pointers. Replace only
            // their per-file pointers, never the shared VFS or its method tables.
            unsafe {
                let rc = sqlite3_file_control(
                    conn.handle(),
                    c"main".as_ptr(),
                    op,
                    (&raw mut file).cast(),
                );
                assert_eq!(rc, SQLITE_OK);
                assert!(!file.is_null() && !(*file).pMethods.is_null());
                let original = *(*file).pMethods;
                assert!(original.xWrite.is_some() && original.xSync.is_some());
                let methods = sqlite3_io_methods {
                    xWrite: Some(write),
                    xSync: Some(sync),
                    ..original
                };
                assert!(table.set(Counted { methods, original }).is_ok());
                // Retain provenance for the whole Counted when callbacks cast back.
                (*file).pMethods = std::ptr::from_ref(table.get().unwrap()).cast();
            }
        }
    }

    pub fn totals() -> (u64, u64) {
        (SYNCS.load(Relaxed), BYTES.load(Relaxed))
    }
}

#[cfg(unix)]
fn peak_rss_bytes() -> i64 {
    // SAFETY: getrusage initializes the output on success. One subprocess per phase.
    let mut usage = std::mem::MaybeUninit::uninit();
    unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        usage.assume_init().ru_maxrss as i64 * if cfg!(target_os = "macos") { 1 } else { 1024 }
    }
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "started by qa/work_continuity/bench.py"]
async fn benchmark_driver() {
    let root = PathBuf::from(env::var_os("CONTINUITY_ROOT").unwrap());
    let number = |name| env::var(name).unwrap().parse::<u64>().unwrap();
    let seed = number("CONTINUITY_SEED");
    let sessions = number("CONTINUITY_SESSIONS");
    let events = number("CONTINUITY_EVENTS");
    let panel = events == 0;
    let write = match env::var("CONTINUITY_ROLE").unwrap().as_str() {
        "write" => true,
        "read" => false,
        #[cfg(unix)]
        "recovery" => {
            measure_recovery(&root, if panel { 8437 } else { events / sessions }).await;
            return;
        }
        role => panic!("unknown role {role}"),
    };
    let path = root.join("events.sqlite");
    assert_eq!(path.exists(), !write);
    assert!(sessions > 0 && events.is_multiple_of(sessions));
    let parent = SessionKey::main(format!("panel-{seed}"));
    let mut links = std::collections::HashSet::new();
    let mut messages = 0;
    let mut verified = 0;
    let mut first_read_ns = None;
    let mut ack_ns = vec![];
    let start = Instant::now();
    let mut conn = open_sqlite_safe(&path).unwrap();
    migrate_add_session_events(&conn).unwrap();
    let settings: (String, i64, i64, i64) = conn.query_row(
        "SELECT journal_mode, synchronous, fullfsync, checkpoint_fullfsync FROM pragma_journal_mode, pragma_synchronous, pragma_fullfsync, pragma_checkpoint_fullfsync", [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    ).unwrap();
    if write {
        io_counts::install(&mut conn);
    }
    let store = SqliteEventStore::new(conn);
    let mut children = 0;
    for i in 0..sessions {
        let key = if !panel {
            SessionKey::main(format!("bench-{seed}-{i}"))
        } else if i == 0 {
            parent.clone()
        } else {
            SessionKey::subagent(parent.clone(), i.to_string())
        };
        if write {
            let count = if !panel {
                events / sessions
            } else if i == 0 {
                8437 + 407
            } else {
                1
            };
            for begin in (0..count).step_by(100) {
                let mut batch = vec![];
                for j in begin..count.min(begin + 100) {
                    let at = 1_700_000_000_000 + j as i64;
                    let turn = if panel && j >= 8437 { j - 407 } else { j };
                    let turn_id = uuid::Uuid::from_u128(
                        (u128::from(seed) << 64) | ((i as u128) << 32) | turn as u128,
                    );
                    let event = if panel && i != 0 {
                        SessionEvent::TurnStarted {
                            turn_id,
                            trigger: TurnTrigger::SubagentRequest,
                            at,
                        }
                    } else if panel && j >= 8437 {
                        SessionEvent::SubagentSpawned {
                            attribution: None,
                            turn_id,
                            child_id: SessionKey::subagent(parent.clone(), (j - 8436).to_string()),
                            flow: "panel".into(),
                            at,
                        }
                    } else {
                        SessionEvent::UserMessage {
                            turn_id,
                            at,
                            synthetic: false,
                            author_user_id: None,
                            content: MessageContent {
                                text: format!("Panel {seed} {i} {j}"),
                                blocks: vec![],
                                thinking: None,
                                thinking_signature: None,
                            },
                        }
                    };
                    batch.push((event, at));
                }
                let before = Instant::now();
                store
                    .append_batch(&key, begin + 1, &batch, None, Durability::Barrier)
                    .await
                    .unwrap();
                ack_ns.push(before.elapsed().as_nanos());
            }
        } else {
            let rows = store.load_all_events(&key).await.unwrap();
            assert!(!rows.is_empty());
            if !panel {
                assert_eq!(rows.len() as u64, events / sessions);
            }
            if i == 0 {
                first_read_ns = Some(start.elapsed().as_nanos());
            }
            if panel && i != 0 && links.remove(&key) {
                children += 1;
            }
            verified += rows.len();
            for (index, row) in rows.into_iter().enumerate() {
                if !panel {
                    assert_eq!(row.seq, index as u64 + 1);
                }
                match row.event {
                    SessionEvent::UserMessage { content, .. } => {
                        assert_eq!(content.text, format!("Panel {seed} {i} {}", row.seq - 1));
                        messages += 1;
                    }
                    SessionEvent::SubagentSpawned { child_id, .. } if panel && i == 0 => {
                        assert!(links.insert(child_id));
                    }
                    SessionEvent::TurnStarted { .. } if panel && i != 0 => (),
                    other => panic!("unexpected event {other:?}"),
                }
            }
        }
    }
    drop(store);
    let (sync_calls, written_bytes) = io_counts::totals();
    let tasks = if panel {
        panel_tasks(&path, write).await
    } else {
        json!([])
    };
    let actual_sessions: u64 = alephcore::utils::sqlite_open::open_sqlite_readonly(&path)
        .unwrap()
        .query_row(
            "SELECT count(DISTINCT session_id) FROM session_events",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let elapsed = start.elapsed().as_nanos();
    send(
        json!({"messages":messages, "children":children, "sessions":actual_sessions, "tasks":tasks,
        "events":verified, "first_read_ns":first_read_ns, "verified_ns":(!write).then_some(elapsed), "write_ns":write.then_some(elapsed),
        "ack_ns":ack_ns, "peak_rss_bytes":peak_rss_bytes(), "sync_calls":sync_calls,
        "written_bytes":written_bytes, "journal_mode":settings.0, "synchronous":settings.1,
        "fullfsync":settings.2, "checkpoint_fullfsync":settings.3}),
    );
}

// Measure one authorized session separately from the frozen direct-store workload.
#[cfg(unix)]
async fn measure_recovery(directory: &std::path::Path, events: u64) {
    use alephcore::gateway::security::store::OWNER_USER_ID;
    use alephcore::session::continuity::{
        catchup::catch_up, inspect::*, replica::*, restore::*, revocation::register_local,
    };
    let home = directory.join("recovery-home");
    assert_eq!(PathBuf::from(env::var_os("ALEPH_HOME").unwrap()), home);
    let (path, root, key) = revocation_fixture::setup(&home);
    let id = owned_session(&path, "recovery-bench", OWNER_USER_ID).await;
    let store = event_store(&path);
    for start in (0..events).step_by(100) {
        let batch: Vec<_> = (start..events.min(start + 100))
            .map(|_| message())
            .collect();
        store
            .append_batch(&id, start + 1, &batch, None, Durability::Barrier)
            .await
            .unwrap();
    }
    let confirmed = Instant::now();
    let (_, scope, head) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    register_local(&mut open_sqlite_safe(&path).unwrap(), &scope).unwrap();
    catch_up(&store, &root, &scope).await.unwrap();
    let (manifest, records) = reopen(&root, &scope, Protection::Encrypted(&key)).unwrap();
    let replica_ns = confirmed.elapsed().as_nanos();
    assert_eq!(records.len() as u64, events);
    assert_eq!(manifest.covered, [head]);
    drop(store);
    // Preserve the file identity required by the independent authority.
    let saved = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"damaged primary").unwrap();
    let start = Instant::now();
    let export = query_local(&root, Action::Export, Filter::default()).unwrap();
    let rescue_ns = start.elapsed().as_nanos();
    assert_eq!(
        export["results"][0]["verified"].as_array().unwrap().len() as u64,
        events
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"damaged primary");
    std::fs::write(&path, saved).unwrap();
    open_sqlite_safe(&path)
        .unwrap()
        .execute("DELETE FROM session_events_fts", [])
        .unwrap();
    let start = Instant::now();
    let restored = restore_local(&root, &scope).unwrap();
    let repair_ns = start.elapsed().as_nanos();
    assert!(restored.history_complete && restored.authority_complete && restored.protocol_ready);
    let selected = selected_primary(&root).unwrap();
    assert_ne!(selected, path);
    let indexed: u64 = open_sqlite_safe(&selected)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM session_events_fts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(indexed, events);
    send(
        json!({"events":events,"replica_lag":head.commit-manifest.covered[0].commit,"replica_ns":replica_ns,"repair_ns":repair_ns,"rescue_ns":rescue_ns}),
    );
}

fn event_store(path: &std::path::Path) -> SqliteEventStore {
    let conn = open_sqlite_safe(path).unwrap();
    migrate_add_session_events(&conn).unwrap();
    SqliteEventStore::new(conn)
}

async fn owned_session(path: &std::path::Path, agent: &str, user: &str) -> SessionKey {
    scoped_session(
        path,
        SessionKey::main(agent),
        alephcore::scope::ScopeAttribution::personal(user),
    )
    .await
}

async fn scoped_session(
    path: &std::path::Path,
    key: SessionKey,
    attr: alephcore::scope::ScopeAttribution,
) -> SessionKey {
    use alephcore::gateway::{SessionManager, SessionManagerConfig};
    use alephcore::scope::with_scope;
    let manager = SessionManager::new(SessionManagerConfig {
        db_path: path.to_owned(),
        max_messages: 100,
        compaction_keep: 10,
        auto_reset_hour: None,
        session_expiry_secs: 0,
    })
    .unwrap();
    let meta = with_scope(Some(attr.clone()), manager.get_or_create(&key))
        .await
        .unwrap();
    assert_eq!(meta.owner_user_id, Some(attr.owner_user_id));
    assert_eq!(meta.scope_id, Some(attr.scope.render()));
    key
}

fn message() -> (SessionEvent, i64) {
    let at = now_ms();
    (
        SessionEvent::UserMessage {
            turn_id: uuid::Uuid::new_v4(),
            at,
            synthetic: false,
            author_user_id: None,
            content: MessageContent {
                text: "saved".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
        },
        at,
    )
}

#[tokio::test]
async fn incarnation_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let key = owned_session(&path, "first", "u-alice").await;
    let store = event_store(&path);
    store
        .append_batch(&key, 1, &[message(), message()], None, Durability::Barrier)
        .await
        .unwrap();
    let (cursor, first, pos) = store
        .continuity_page(None, 1)
        .await
        .unwrap()
        .pop()
        .expect("committed session without run markers");
    assert_eq!(first.session, key);
    assert_eq!(first.owner, "u-alice");
    assert_eq!(first.workspace, "personal:u-alice");
    assert_eq!(pos.source, alephcore::session::continuity::Source::Session);
    assert!(pos.commit > 0);
    drop(store);
    let store = event_store(&path);
    let (next, reopened, at) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    assert_eq!(reopened, first);
    assert_eq!((next, at), (cursor, pos));
    assert_eq!(store.retire_from(&key, 1).await.unwrap(), 2);
    assert!(store.continuity_page(None, 1).await.unwrap().is_empty());
    store
        .append_batch(&key, 3, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let (new_cursor, reused, current) =
        store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    assert_ne!(reused.incarnation, first.incarnation);
    assert_eq!(reused.instance, first.instance);
    assert!(new_cursor > cursor);
    assert!(current.commit > pos.commit);
    assert!(current.visibility > pos.visibility);
}

#[cfg(unix)]
#[tokio::test]
async fn benchmark_counts_extra_session() {
    let dir = tempfile::tempdir().unwrap();
    let run = |role: &str| {
        let output = std::process::Command::new(env::current_exe().unwrap())
            .args(["benchmark_driver", "--exact", "--ignored", "--nocapture"])
            .env("CONTINUITY_ROOT", dir.path())
            .env("CONTINUITY_ROLE", role)
            .env("CONTINUITY_SEED", "7")
            .env("CONTINUITY_SESSIONS", "1")
            .env("CONTINUITY_EVENTS", "2")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        let result = text
            .lines()
            .find_map(|line| line.strip_prefix("CONTINUITY "))
            .unwrap();
        serde_json::from_str::<serde_json::Value>(result).unwrap()["sessions"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(run("write"), 1);
    let store = event_store(&dir.path().join("events.sqlite"));
    store
        .append_batch(
            &SessionKey::main("extra"),
            1,
            &[message()],
            None,
            Durability::Barrier,
        )
        .await
        .unwrap();
    drop(store);
    assert_eq!(run("read"), 2);
}

#[tokio::test]
async fn continuity_position_tracks_whole_batches_and_retirements() {
    use alephcore::session::events::Retire;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let key = owned_session(&path, "batch", "u-alice").await;
    let store = event_store(&path);
    store
        .append_batch(
            &key,
            1,
            &[message(), message(), message()],
            None,
            Durability::Barrier,
        )
        .await
        .unwrap();
    let (cursor, scope, first) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    assert_eq!((first.commit, first.visibility), (1, 0));
    let retire = Some(Retire::Through {
        through: 1,
        live: 1,
    });
    let conn = open_sqlite_safe(&path).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER refuse_position BEFORE INSERT ON session_continuity_batches
         BEGIN SELECT RAISE(ABORT, 'refused batch'); END;",
    )
    .unwrap();
    let error = store
        .append_batch(&key, 4, &[message()], retire, Durability::Barrier)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("refused batch"));
    assert_eq!(store.load_all_events(&key).await.unwrap().len(), 3);
    assert_eq!(store.continuity_page(None, 1).await.unwrap()[0].2, first);
    conn.execute_batch("DROP TRIGGER refuse_position").unwrap();
    // The insert collides with an existing seq after the retirement.
    assert!(store
        .append_batch(&key, 3, &[message()], retire, Durability::Barrier)
        .await
        .is_err());
    assert_eq!(
        store.continuity_page(None, 1).await.unwrap(),
        [(cursor, scope.clone(), first)]
    );
    assert_eq!(store.load_all_events(&key).await.unwrap().len(), 3);
    store
        .append_batch(
            &key,
            4,
            &[message(), message()],
            retire,
            Durability::Barrier,
        )
        .await
        .unwrap();
    let (_, _, second) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    assert_eq!((second.commit, second.visibility), (2, 1));
    assert_eq!(store.retire_from(&key, 5).await.unwrap(), 1);
    assert!(store.retire_record(&key, 3).await.unwrap());
    assert!(!store.retire_record(&key, 3).await.unwrap());
    let (next, same, last) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    assert_eq!((next, same), (cursor, scope));
    assert_eq!((last.commit, last.visibility), (4, 3));
    let mut stmt = conn
        .prepare("SELECT first_seq,last_seq FROM session_continuity_batches ORDER BY commit_id")
        .unwrap();
    let ranges = stmt
        .query_map([], |row| {
            Ok((row.get::<_, Option<u64>>(0)?, row.get::<_, Option<u64>>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        ranges,
        [
            (Some(1), Some(3)),
            (Some(4), Some(5)),
            (None, None),
            (None, None)
        ]
    );
}

#[tokio::test]
async fn continuity_page_checks_current_attribution_and_skips_ambiguous_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let keys = [
        owned_session(&path, "a", "u-a").await,
        owned_session(&path, "b", "u-b").await,
        owned_session(&path, "c", "u-c").await,
        owned_session(&path, "d", "u-d").await,
        owned_session(&path, "e", "u-e").await,
        scoped_session(
            &path,
            SessionKey::project_room("f", "p-one"),
            alephcore::scope::ScopeAttribution {
                owner_user_id: "u-f".into(),
                scope: alephcore::scope::ScopeId::Project("p-one".into()),
            },
        )
        .await,
    ];
    let conn = open_sqlite_safe(&path).unwrap();
    conn.execute(
        "UPDATE sessions SET scope_id='personal:u-x' WHERE agent_id='a'",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE sessions SET agent_id='foreign' WHERE agent_id='c'",
        [],
    )
    .unwrap();
    conn.execute(
        "UPDATE sessions SET owner_user_id=NULL WHERE agent_id='d'",
        [],
    )
    .unwrap();
    let store = event_store(&path);
    for key in &keys {
        store
            .append_batch(key, 1, &[message()], None, Durability::Barrier)
            .await
            .unwrap();
    }
    conn.execute(
        "UPDATE sessions SET owner_user_id='u-x', scope_id='personal:u-x' WHERE agent_id='e'",
        [],
    )
    .unwrap();
    assert!(store.continuity_page(None, 0).await.unwrap().is_empty());
    let first = store.continuity_page(None, 1).await.unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].1.session, keys[1]);
    let next = store.continuity_page(Some(first[0].0), 1).await.unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].1.session, keys[5]);
    assert_eq!(next[0].1.workspace, "project:p-one");
    assert!(next[0].0 > first[0].0);
    assert!(store
        .continuity_page(Some(next[0].0), 1)
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .continuity_page(Some(u64::MAX), 1)
        .await
        .unwrap()
        .is_empty());
    conn.execute("DELETE FROM sessions WHERE agent_id='b'", [])
        .unwrap();
    owned_session(&path, "b", "u-b").await;
    assert_eq!(store.continuity_page(None, 10).await.unwrap(), next);
}

#[tokio::test]
async fn continuity_legacy_snapshot_needs_unique_current_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let key = owned_session(&path, "legacy", "u-alice").await;
    let conn = open_sqlite_safe(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE session_events (
        session_id TEXT NOT NULL, seq INTEGER NOT NULL, turn_id TEXT, event_type TEXT NOT NULL,
        payload_json TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(session_id, seq));",
    )
    .unwrap();
    for raw in [
        serde_json::to_string(&key).unwrap(),
        serde_json::to_string(&SessionKey::main("absent")).unwrap(),
        "broken".into(),
    ] {
        conn.execute(
            "INSERT INTO session_events VALUES (?1, 1, NULL, 'session_woken', ?2, 1)",
            [
                raw,
                serde_json::to_string(&SessionEvent::SessionWoken {
                    at: 1,
                    prior_head: 0,
                })
                .unwrap(),
            ],
        )
        .unwrap();
    }
    let page = event_store(&path).continuity_page(None, 5).await.unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].1.session, key);
    assert_eq!(
        event_store(&path).continuity_page(None, 5).await.unwrap(),
        page
    );
    let other = dir.path().join("separate.sqlite");
    let standalone = event_store(&other);
    standalone
        .append_batch(&key, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    assert_eq!(standalone.load_all_events(&key).await.unwrap().len(), 1);
    assert!(standalone
        .continuity_page(None, 5)
        .await
        .unwrap()
        .is_empty());
    owned_session(&other, "legacy", "u-other").await;
    assert!(standalone
        .continuity_page(None, 5)
        .await
        .unwrap()
        .is_empty());
    standalone.retire_from(&key, 1).await.unwrap();
    standalone
        .append_batch(&key, 2, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let other_page = standalone.continuity_page(None, 5).await.unwrap();
    assert_ne!(other_page[0].1.instance, page[0].1.instance);
    assert_eq!(other_page[0].1.owner, "u-other");
}

#[tokio::test]
async fn continuity_legacy_reset_does_not_rebind_a_retired_prefix() {
    check_legacy_reset(1.5, true).await;
    check_legacy_reset(1.5, false).await;
    check_legacy_reset(1.0, true).await;
}

async fn check_legacy_reset(retired_seq: f64, append_after_migration: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let key = owned_session(&path, "cleared", "u-new").await;
    let conn = open_sqlite_safe(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE session_events (
            session_id TEXT NOT NULL, seq INTEGER NOT NULL, turn_id TEXT, event_type TEXT NOT NULL,
            payload_json TEXT NOT NULL, created_at INTEGER NOT NULL, retired_at INTEGER,
            PRIMARY KEY(session_id, seq));
         CREATE TABLE session_raw_resets (session_id TEXT PRIMARY KEY NOT NULL, through_seq INTEGER NOT NULL);",
    ).unwrap();
    let raw = serde_json::to_string(&key).unwrap();
    conn.execute(
        "INSERT INTO session_events VALUES (?1, ?3, NULL, 'session_woken', ?2, 1, 2),
                                           (?1, 2, NULL, 'session_woken', ?2, 1, 2)",
        rusqlite::params![
            raw,
            serde_json::to_string(&SessionEvent::SessionWoken {
                at: 1,
                prior_head: 0,
            })
            .unwrap(),
            retired_seq,
        ],
    )
    .unwrap();
    conn.execute("INSERT INTO session_raw_resets VALUES (?1, 2)", [&raw])
        .unwrap();
    if append_after_migration {
        let store = event_store(&path);
        assert!(store.continuity_page(None, 5).await.unwrap().is_empty());
        store
            .append_batch(&key, 3, &[message()], None, Durability::Barrier)
            .await
            .unwrap();
    } else {
        conn.execute(
            "INSERT INTO session_events
             SELECT session_id, 3, turn_id, event_type, payload_json, 3, NULL
             FROM session_events WHERE session_id=?1 AND seq=2",
            [&raw],
        )
        .unwrap();
    }
    let page = event_store(&path).continuity_page(None, 5).await.unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].1.owner, "u-new");
    assert_eq!(page[0].2.commit, 1);
    let range: (u64, u64) = conn
        .query_row(
            "SELECT first_seq, last_seq FROM session_continuity_batches",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(range, (3, 3));
}

async fn legacy_pair(path: &std::path::Path) -> (rusqlite::Connection, SessionKey, SessionKey) {
    let good = owned_session(path, "good", "u-alice").await;
    let bad = owned_session(path, "bad", "u-bob").await;
    let conn = open_sqlite_safe(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE session_events (
            session_id TEXT NOT NULL, seq INTEGER NOT NULL, turn_id TEXT, event_type TEXT NOT NULL,
            payload_json TEXT NOT NULL, created_at INTEGER NOT NULL, PRIMARY KEY(session_id, seq));",
    ).unwrap();
    for key in [&bad, &good] {
        let raw = serde_json::to_string(key).unwrap();
        let payload = serde_json::to_string(&SessionEvent::SessionWoken {
            at: 1,
            prior_head: 0,
        })
        .unwrap();
        conn.execute(
            "INSERT INTO session_events VALUES (?1, 1, NULL, 'session_woken', ?2, 1),
                                              (?1, 3, NULL, 'session_woken', ?2, 1)",
            [raw, payload],
        )
        .unwrap();
    }
    (conn, good, bad)
}

#[tokio::test]
async fn continuity_legacy_invalid_utf8_isolated_from_healthy_sessions() {
    for corruption in [
        "UPDATE sessions SET owner_user_id=CAST(X'FF' AS TEXT) WHERE agent_id='bad'",
        "UPDATE sessions SET scope_id=CAST(X'FF' AS TEXT) WHERE agent_id='bad'",
        "UPDATE session_events SET session_id=CAST(X'FF' AS TEXT) WHERE session_id LIKE '%bad%'",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.sqlite");
        let (conn, good, _) = legacy_pair(&path).await;
        assert!(conn.execute(corruption, []).unwrap() > 0);
        let page = event_store(&path).continuity_page(None, 8).await.unwrap();
        assert_eq!(page.len(), 1, "{corruption}");
        assert_eq!(page[0].1.session, good);
        assert_eq!(
            event_store(&path).continuity_page(None, 8).await.unwrap(),
            page
        );
    }
}

#[tokio::test]
async fn continuity_legacy_invalid_seq_quarantines_whole_session() {
    // A fractional value can fall between two valid integer extrema.
    for seq in ["bad", "2.5", "-1", "0"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.sqlite");
        let (conn, good, bad) = legacy_pair(&path).await;
        let raw = serde_json::to_string(&bad).unwrap();
        conn.execute(
            "INSERT INTO session_events SELECT session_id, ?2, turn_id, event_type, payload_json, created_at
             FROM session_events WHERE session_id=?1 AND seq=1", [&raw, seq],
        ).unwrap();
        let store = event_store(&path);
        let page = store.continuity_page(None, 8).await.unwrap();
        assert_eq!(page.len(), 1, "{seq}");
        assert_eq!(page[0].1.session, good);
        store
            .append_batch(&bad, 4, &[message()], None, Durability::Barrier)
            .await
            .unwrap();
        assert_eq!(
            event_store(&path).continuity_page(None, 8).await.unwrap(),
            page
        );
    }
}

#[tokio::test]
async fn continuity_legacy_binding_query_error_rolls_back_migration() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let (conn, _, _) = legacy_pair(&path).await;
    // Fail inside SQLite while evaluating the owner, before column decoding.
    conn.execute_batch(
        "ALTER TABLE sessions RENAME TO stored_sessions;
         CREATE VIEW sessions AS
         SELECT id, key, agent_id, scope_id, abs(-9223372036854775808) AS owner_user_id
         FROM stored_sessions;",
    )
    .unwrap();
    let error = migrate_add_session_events(&conn).unwrap_err();
    assert!(error.to_string().contains("integer overflow"), "{error}");
    conn.execute_batch("DROP VIEW sessions; ALTER TABLE stored_sessions RENAME TO sessions")
        .unwrap();
    assert_eq!(
        event_store(&path)
            .continuity_page(None, 8)
            .await
            .unwrap()
            .len(),
        2
    );
}

// Only the writer subprocess installs these gates. Its test thread observes real
// receivers while the actor or queue worker is stopped in the synchronous call.
static AT_BARRIER: tokio::sync::Notify = tokio::sync::Notify::const_new();
static BLOCKED: std::sync::Mutex<Option<std::thread::Thread>> = std::sync::Mutex::new(None);

fn hold_barrier() {
    *BLOCKED.lock().unwrap() = Some(std::thread::current());
    AT_BARRIER.notify_one();
    let started = Instant::now();
    while BLOCKED.lock().unwrap().is_some() {
        std::thread::park_timeout(std::time::Duration::from_secs(1));
        if started.elapsed().as_secs() > 25 {
            std::process::exit(2);
        }
    }
}

async fn wait_for_barrier<T>(task: &tokio::task::JoinHandle<T>) {
    tokio::time::timeout(std::time::Duration::from_secs(15), AT_BARRIER.notified())
        .await
        .expect("storage barrier not reached");
    assert!(
        !task.is_finished(),
        "entry point returned before the storage barrier"
    );
}

fn release_barrier() {
    pause_receipt();
    BLOCKED.lock().unwrap().take().unwrap().unpark();
}

fn watch_publications(conn: &rusqlite::Connection, key: &SessionKey) {
    conn.execute_batch(
        "CREATE TEMP TABLE watched_session(id TEXT);
        CREATE TEMP TABLE watched_writes(kind TEXT);
        CREATE TEMP TRIGGER watch_receipt AFTER INSERT ON session_events
        WHEN NEW.session_id IN (SELECT id FROM watched_session)
        AND NEW.event_type IN ('assistant_message','run_finished','subagent_returned')
        BEGIN INSERT INTO watched_writes VALUES(NEW.event_type); END;",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO watched_session VALUES (?1)",
        [serde_json::to_string(key).unwrap()],
    )
    .unwrap();
    unsafe extern "C" fn arm(
        _: *mut std::ffi::c_void,
        _: i32,
        _: *const std::ffi::c_char,
        table: *const std::ffi::c_char,
        _: i64,
    ) {
        if std::ffi::CStr::from_ptr(table) == c"watched_writes" {
            io_counts::PAUSE_SYNC.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    // SAFETY: SQLite supplies the current table name during the callback. The
    // callback uses only static data and never calls back into the connection.
    unsafe {
        rusqlite::ffi::sqlite3_update_hook(conn.handle(), Some(arm), std::ptr::null_mut());
    }
}

fn pause_receipt() {
    send(json!({"blocked": true}));
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() || line.trim() != "commit" {
        std::process::exit(2);
    }
}

fn confirmation_events() -> Vec<SessionEvent> {
    use alephcore::session::events::RunOutcome;
    let turn_id = uuid::Uuid::from_u128(42);
    let at = 123;
    vec![
        SessionEvent::AssistantMessage {
            turn_id,
            content: MessageContent {
                text: "complete".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at,
            model: None,
            model_provider: None,
            model_generation: None,
        },
        SessionEvent::CompactionPerformed {
            from_seq: 1,
            to_seq: 1,
            summary_ref: "summary-id".into(),
            at,
        },
        SessionEvent::SubagentReturned {
            turn_id,
            child_id: SessionKey::main("child"),
            summary: "result".into(),
            at,
        },
        SessionEvent::RunFinished {
            run_id: "run-id".into(),
            outcome: RunOutcome::Completed,
            at,
        },
    ]
}

fn queue_payload(run_id: &str) -> alephcore::gateway::busy_queue::QueuedRunPayload {
    serde_json::from_value(json!({
        "run_id": run_id, "lane_key": "agent:continuity:main", "addressed_session_key": "agent:continuity:main",
        "input": "whole input", "metadata": {"user_id":"owner"}, "attachments":[], "enqueued_at_ms":1
    })).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "subprocess of confirmed_batch_survives_kill"]
async fn receipt_writer() {
    use alephcore::gateway::busy_queue::durable;
    use alephcore::session::{InProcessActorSessionService, SessionService};
    let root = PathBuf::from(env::var_os("CONTINUITY_ROOT").unwrap());
    let path = root.join("events.sqlite");
    let key = owned_session(&path, "continuity", "owner").await;
    let live = owned_session(&path, "live", "owner").await;
    let mut conn = open_sqlite_safe(&path).unwrap();
    migrate_add_session_events(&conn).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    let level: i64 = conn
        .query_row("PRAGMA synchronous", [], |r| r.get(0))
        .unwrap();
    assert_eq!((mode.as_str(), level), ("wal", 1));
    // Sample the writer inside each INSERT, before the store restores NORMAL.
    conn.execute_batch(
        "CREATE TABLE receipt_pragmas(mode, level, flush);
        CREATE TEMP TRIGGER sample_receipt AFTER INSERT ON session_events WHEN (SELECT COUNT(*) FROM receipt_pragmas)<4 BEGIN
            INSERT INTO receipt_pragmas SELECT journal_mode, synchronous, fullfsync
            FROM pragma_journal_mode, pragma_synchronous, pragma_fullfsync;
        END;",
    )
    .unwrap();
    watch_publications(&conn, &live);
    io_counts::install(&mut conn);
    let service = std::sync::Arc::new(InProcessActorSessionService::new(std::sync::Arc::new(
        SqliteEventStore::new(conn),
    )));
    let mut broadcast = service.subscribe(&key).await.unwrap();
    for event in confirmation_events() {
        io_counts::PAUSE_SYNC.store(true, std::sync::atomic::Ordering::Relaxed);
        let writer = service.clone();
        let target = key.clone();
        let emit = tokio::spawn(async move { writer.emit_event(&target, event).await });
        wait_for_barrier(&emit).await;
        assert!(matches!(
            broadcast.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        release_barrier();
        let row = broadcast.recv().await.unwrap();
        assert_eq!(row.seq, emit.await.unwrap().unwrap());
        send(json!(row));
    }
    receipt_paths::observe_publications(service, live).await;
    durable::init(root.join("journal"));
    assert!(durable::record_enqueued(queue_payload("admitted")));
    let lane = "agent:continuity:main";
    let _ticket =
        alephcore::gateway::busy_queue::register_run_in_lane(lane, 2, "admitted").unwrap();
    fn sync_probe(path: &std::path::Path) -> io::Result<()> {
        if path.ends_with("run-admitted/state.json") {
            hold_barrier();
        }
        if path.ends_with("run-sync-failed/state.json")
            || path.ends_with("run-marker-failed/replay")
        {
            assert!(path.is_file());
            return Err(io::Error::other(
                "injected post-rename directory sync failure",
            ));
        }
        Ok(())
    }
    let admission = tokio::task::spawn_blocking(move || {
        durable::with_before_directory_sync(sync_probe, || {
            alephcore::gateway::busy_queue::mark_admitted(lane, "admitted")
        })
    });
    wait_for_barrier(&admission).await;
    release_barrier();
    send(json!({"admission":admission.await.unwrap().map_err(|e| e.to_string())}));
    let _front = alephcore::gateway::busy_queue::register(lane, 8, "front").unwrap();
    let probe = |id| durable::with_before_directory_sync(sync_probe, || enqueue(&root, id));
    assert!(probe("sync-failed").is_err());
    assert!(alephcore::gateway::busy_queue::session_of_queued_run("sync-failed").is_none());
    assert!(probe("marker-failed").is_ok());
    let ticket = tokio::task::spawn_blocking(move || {
        durable::with_before_queue_publish(hold_barrier, || enqueue(&root, "queued"))
    });
    wait_for_barrier(&ticket).await;
    release_barrier();
    send(json!({"queue_result":ticket.await.unwrap()}));
    let mut line = String::new();
    io::stdin().read_line(&mut line).unwrap();
}

// Each reader gets a fresh runtime and the same on-disk installation.
fn verify_two_restarts(path: &std::path::Path, cut: &str, ack: &[u64]) -> [serde_json::Value; 2] {
    std::array::from_fn(|index| {
        let boot = index + 1;
        let mut command = std::process::Command::new(env::current_exe().unwrap());
        if path.ends_with("sessions.db") {
            let home = path.parent().unwrap().parent().unwrap();
            command.env("HOME", home).env("ALEPH_HOME", home);
        }
        let result = command
            .args([
                "--ignored",
                "--exact",
                "read_after_interruption",
                "--nocapture",
            ])
            .env("CONTINUITY_ROOT", path)
            .env("CONTINUITY_ROLE", cut)
            .env("CONTINUITY_BOOT", boot.to_string())
            .output()
            .unwrap();
        let out = String::from_utf8(result.stdout).unwrap();
        assert!(
            result.status.success() && out.contains("1 passed; 0 failed"),
            "{cut}: {out} {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut rows = out
            .lines()
            .filter_map(|line| line.strip_prefix("CONTINUITY "));
        let mut row: serde_json::Value = serde_json::from_str(rows.next().unwrap()).unwrap();
        assert!(rows.next().is_none());
        assert_eq!(row["boot"], boot);
        row["ack"] = json!(ack);
        assert!(ack
            .iter()
            .all(|id| row["visible"].as_array().unwrap().contains(&json!(id))));
        send(row.clone());
        row
    })
}

#[tokio::test]
#[ignore = "fresh reader for each post-interruption check"]
async fn read_after_interruption() {
    let path = PathBuf::from(env::var_os("CONTINUITY_ROOT").unwrap());
    let cut = env::var("CONTINUITY_ROLE").unwrap();
    let boot = env::var("CONTINUITY_BOOT").unwrap().parse::<u32>().unwrap();
    if matches!(cut.as_str(), "tool" | "model") {
        let scenario = if cut == "tool" {
            MailRecovery::Concurrent
        } else {
            MailRecovery::MissingCatalog
        };
        Box::pin(recover_mail(scenario, &path, boot)).await;
        return;
    }
    let db = event_store(&path);
    let effects = 0;
    let mut diagnostic = "verified";
    let visible = match cut.as_str() {
        "input" => {
            let rows = db
                .load_all_events(&SessionKey::main("continuity"))
                .await
                .unwrap();
            let seq = rows.iter().map(|r| r.seq).collect::<Vec<_>>();
            assert_eq!(
                json!(rows.into_iter().map(|r| r.event).collect::<Vec<_>>()),
                json!(confirmation_events())
            );
            json!(seq)
        }
        #[cfg(unix)]
        "mid-segment" | "before-manifest" | "before-readback" => {
            use alephcore::session::continuity::{replica::*, Position, RecoverySource, Source};
            let (_, scope, head) = db.continuity_page(None, 1).await.unwrap().pop().unwrap();
            let root = path.with_file_name("replica");
            let (current, actual) = reopen(&root, &scope, Protection::Native).unwrap();
            assert_eq!(
                actual.len(),
                if boot == 1 && cut != "before-readback" {
                    2
                } else {
                    4
                }
            );
            let expected = db
                .read_page(
                    &scope,
                    Position {
                        source: Source::Session,
                        commit: 0,
                        visibility: 0,
                    },
                    2,
                )
                .await
                .unwrap();
            let next = publish(&root, Some(&current), &expected).unwrap();
            let (manifest, rows) = reopen(&root, &scope, Protection::Native).unwrap();
            assert_eq!(rows, expected);
            assert_eq!(rows.len(), 4);
            assert_eq!(manifest, next);
            assert_eq!(manifest.covered, [head]);
            json!(rows
                .iter()
                .map(|r| r.native_id.parse::<u64>().unwrap())
                .collect::<Vec<_>>())
        }
        #[cfg(unix)]
        "projection"
        | "register-before-commit"
        | "register-after-commit"
        | "owner"
        | "denied"
        | "intent"
        | "commit"
        | "clean"
        | "rebuilt"
        | "released" => {
            use alephcore::session::continuity::{catchup::*, inspect::*, revocation::*};
            let root = path.with_file_name("recovery");
            let scopes = db.continuity_page(None, 100).await.unwrap();
            if cut == "owner" {
                let remote = &scopes
                    .iter()
                    .find(|(_, s, _)| s.owner == "alice")
                    .unwrap()
                    .1;
                assert!(register_local(&mut open_sqlite_safe(&path).unwrap(), remote).is_err());
                diagnostic = "foreign_owner_denied";
            } else {
                let (_, scope, head) = &scopes[0];
                match cut.as_str() {
                    "projection" => {
                        let complete = catch_up(&db, &root, scope).await.unwrap();
                        assert_eq!(complete.covered, [*head]);
                    }
                    "register-before-commit" | "register-after-commit" => {
                        let report = backfill(&db, &root, true, None).await.unwrap();
                        assert_eq!(report.failed, 0);
                        if boot == 1 {
                            assert_eq!(report.writes, 1);
                        }
                    }
                    _ => reconcile(&mut open_sqlite_safe(&path).unwrap(), scope).unwrap(),
                }
            }
            let result = query_local(&root, Action::Export, Filter::default()).unwrap();
            let items = result["results"].as_array().unwrap();
            assert_eq!(items.len(), 1, "{cut}: {result}");
            let records = items[0]["verified"].as_array().unwrap();
            if cut == "owner" {
                assert_eq!(items[0]["id"], SessionKey::main("personal").to_key_string());
            }
            if cut == "projection" {
                assert_eq!(records.len(), 259);
            }
            if matches!(
                cut.as_str(),
                "denied" | "intent" | "commit" | "clean" | "rebuilt" | "released"
            ) {
                assert_eq!(
                    records
                        .iter()
                        .any(|r| r["payload"].to_string().contains("stale")),
                    matches!(cut.as_str(), "intent" | "denied")
                );
                diagnostic = if matches!(cut.as_str(), "intent" | "denied") {
                    "before_retirement"
                } else {
                    "retired"
                };
            }
            json!(records
                .iter()
                .map(|r| r["at"]["commit"].as_u64().unwrap())
                .collect::<Vec<_>>())
        }
        invalid => panic!("unknown reader {invalid}"),
    };
    send(
        json!({"cut":cut,"boot":boot,"visible":visible,"effects":effects,"diagnostic":diagnostic}),
    );
}

#[tokio::test]
async fn confirmed_batch_survives_kill() {
    use alephcore::gateway::busy_queue::durable;
    use std::collections::BTreeSet;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let root = tempfile::tempdir().unwrap();
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--ignored", "--exact", "receipt_writer", "--nocapture"])
        .env("CONTINUITY_ROOT", root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut frames = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .filter_map(|line| {
            let line = line.unwrap();
            line.strip_prefix("CONTINUITY ")
                .map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap())
        });
    let mut acknowledged = BTreeSet::new();
    for seq in 1..=4 {
        let blocked = frames.next().unwrap();
        assert_eq!(
            blocked,
            json!({"blocked":true}),
            "receipt {seq} arrived before SQLite xSync"
        );
        writeln!(child.stdin.as_mut().unwrap(), "commit").unwrap();
        let frame = frames.next().unwrap();
        assert_eq!(frame["seq"], seq);
        acknowledged.insert(frame["seq"].as_u64().unwrap());
    }
    let mut publications = Vec::new();
    for barriers in [2, 1, 1] {
        for _ in 0..barriers {
            assert_eq!(frames.next().unwrap(), json!({"blocked":true}));
            writeln!(child.stdin.as_mut().unwrap(), "commit").unwrap();
        }
        publications.push(frames.next().unwrap());
    }
    assert_eq!(frames.next().unwrap(), json!({"blocked":true}));
    writeln!(child.stdin.as_mut().unwrap(), "commit").unwrap();
    assert_eq!(frames.next().unwrap(), json!({"admission":{"Ok":null}}));
    assert_eq!(frames.next().unwrap(), json!({"blocked":true}));
    assert!(!root.path().join("journal/run-queued/state.json").exists());
    writeln!(child.stdin.as_mut().unwrap(), "commit").unwrap();
    assert_eq!(frames.next().unwrap(), json!({"queue_result":{"Ok":null}}));
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    let path = root.path().join("events.sqlite");
    let rows = event_store(&path)
        .load_all_events(&SessionKey::main("continuity"))
        .await
        .unwrap();
    let live = event_store(&path)
        .load_all_events(&SessionKey::main("live"))
        .await
        .unwrap();
    assert!(live.iter().any(|row| matches!(
        &row.event,
        SessionEvent::AssistantMessage { content, .. } if content.text == publications[0]["final_text"]
    )));
    let saved = json!(live);
    for run in &publications[..2] {
        for receipt in run["terminal"].as_array().unwrap() {
            assert!(saved.as_array().unwrap().contains(receipt));
        }
    }
    assert!(saved.as_array().unwrap().contains(&publications[2]));
    verify_two_restarts(
        &path,
        "input",
        &acknowledged.iter().copied().collect::<Vec<_>>(),
    );
    let recovered: BTreeSet<_> = rows.iter().map(|r| r.seq).collect();
    assert!(acknowledged.is_subset(&recovered));
    send(json!({"ack":acknowledged,"visible":recovered}));
    assert_eq!(
        serde_json::to_value(rows.into_iter().map(|r| r.event).collect::<Vec<_>>()).unwrap(),
        serde_json::to_value(confirmation_events()).unwrap()
    );
    let conn = open_sqlite_safe(&path).unwrap();
    let settings: (String, i64, i64, i64) = conn
        .query_row(
            "SELECT mode, level, flush, COUNT(*) FROM receipt_pragmas GROUP BY mode, level, flush",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    eprintln!(
        "platform={} journal_mode={} synchronous={} fullfsync={} rows={}",
        std::env::consts::OS,
        settings.0,
        settings.1,
        settings.2,
        settings.3
    );
    assert_eq!((settings.0.as_str(), settings.1, settings.3), ("wal", 2, 4));
    #[cfg(target_os = "macos")]
    assert_eq!(settings.2, 1);
    drop(conn);
    durable::init(root.path().join("journal"));
    let retained: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.path().join("journal/run-admitted/state.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(retained["phase"], "admitted");
    assert_eq!(retained["payload"], json!(queue_payload("admitted")));
    assert!(!durable::record_enqueued(queue_payload("admitted")));
    assert!(!durable::record_enqueued(queue_payload("queued")));
    let survivors = durable::survivors();
    assert!(
        !survivors.iter().any(|p| p.run_id == "sync-failed"),
        "rejected input replayed after directory sync failure"
    );
    for id in ["queued", "marker-failed"] {
        let item = survivors.iter().find(|p| p.run_id == id).unwrap();
        assert_eq!(item.input, "whole input");
        assert_eq!(item.metadata, queue_payload(id).metadata);
        assert_eq!(item.lane_key, queue_payload(id).lane_key);
        assert_eq!(
            item.addressed_session_key,
            queue_payload(id).addressed_session_key
        );
    }
    assert_eq!(survivors.len(), 2);
    let journal = root.path().join("journal");
    let rejected = journal.join("run-sync-failed");
    assert!(!rejected.join("replay").exists());
    let stored: serde_json::Value =
        serde_json::from_slice(&std::fs::read(rejected.join("state.json")).unwrap()).unwrap();
    assert_eq!(stored["payload"]["run_id"], "sync-failed");
    assert_eq!(stored["payload"]["input"], "whole input");
    assert!(!durable::record_enqueued(queue_payload("sync-failed")));
    // A lost replay marker and another reservation's marker both fail closed.
    let marker = journal.join("run-marker-failed/replay");
    std::fs::rename(&marker, rejected.join("replay")).unwrap();
    let remaining = durable::survivors();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].run_id, "queued");
    assert!(journal.join("run-marker-failed/state.json").is_file());
    let queued = journal.join("run-queued/state.json");
    let mut altered: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&queued).unwrap()).unwrap();
    altered["payload"]["metadata"]["user_id"] = json!("different-owner");
    std::fs::write(queued, serde_json::to_vec_pretty(&altered).unwrap()).unwrap();
    assert!(durable::survivors().is_empty());
    let unknown_commit_was_retried = lost_commit_reply(&path).await;
    assert!(!unknown_commit_was_retried);
    queue_write_failure_cannot_acknowledge();
}

fn lose_reply(conn: &rusqlite::Connection) {
    use rusqlite::ffi;
    unsafe extern "C" fn lost(
        _: *mut std::ffi::c_void,
        _: *mut ffi::sqlite3,
        _: *const std::ffi::c_char,
        _: i32,
    ) -> i32 {
        ffi::SQLITE_IOERR
    }
    // SAFETY: Only this connection calls the stateless hook after writing the WAL.
    unsafe {
        ffi::sqlite3_wal_hook(conn.handle(), Some(lost), std::ptr::null_mut());
    }
}

async fn lost_commit_reply(path: &std::path::Path) -> bool {
    use alephcore::session::{InProcessActorSessionService, SessionError, SessionService};
    let key = owned_session(path, "unconfirmed", "owner").await;
    let conn = open_sqlite_safe(path).unwrap();
    lose_reply(&conn);
    let service =
        InProcessActorSessionService::new(std::sync::Arc::new(SqliteEventStore::new(conn)));
    let result = service.emit_batch(&key, confirmation_events(), None).await;
    assert!(
        matches!(result, Err(SessionError::AppendOutcomeUnknown(_))),
        "{result:?}"
    );
    let rows = event_store(path).load_all_events(&key).await.unwrap();
    assert!(!rows.is_empty());
    rows.len() != 4
}

fn queue_write_failure_cannot_acknowledge() {
    use alephcore::gateway::busy_queue::durable;
    let root = tempfile::tempdir().unwrap();
    durable::init(root.path().to_owned());
    std::fs::write(root.path().join("run-rejected"), b"not a directory").unwrap();
    assert!(!durable::record_enqueued(queue_payload("rejected")));
    use alephcore::gateway::busy_queue::{
        mark_admitted, register_run_in_lane, session_of_queued_run,
    };
    let lane = "agent:continuity:main";
    let _ticket = register_run_in_lane(lane, 2, "rejected").unwrap();
    assert!(mark_admitted(lane, "rejected").is_err());
    assert_eq!(session_of_queued_run("rejected").as_deref(), Some(lane));
    assert_eq!(mark_admitted(lane, "not-queued").unwrap(), None);
}

#[tokio::test]
async fn failed_receipts_are_never_broadcast_or_partially_retired() {
    use alephcore::session::events::{requires_receipt, Retire};
    use alephcore::session::{InProcessActorSessionService, SessionService};
    for fault in ["readonly", "full"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let key = owned_session(&path, fault, "owner").await;
        let store = event_store(&path);
        let (seed, at) = message();
        store.append(&key, 1, &seed, at).await.unwrap();
        let conn = open_sqlite_safe(&path).unwrap();
        if fault == "readonly" {
            conn.execute_batch("PRAGMA query_only=ON").unwrap();
        } else {
            let pages: u64 = conn
                .query_row("PRAGMA page_count", [], |r| r.get(0))
                .unwrap();
            conn.pragma_update(None, "max_page_count", pages).unwrap();
        }
        let service =
            InProcessActorSessionService::new(std::sync::Arc::new(SqliteEventStore::new(conn)));
        let mut notices = service.subscribe(&key).await.unwrap();
        let mut batch = confirmation_events();
        assert!(batch.iter().all(requires_receipt));
        if let SessionEvent::AssistantMessage { content, .. } = &mut batch[0] {
            content.text = "x".repeat(256 * 1024);
        }
        let error = service
            .emit_batch(&key, batch, Some(Retire::From(1)))
            .await
            .unwrap_err();
        assert!(error.to_string().contains(fault), "{error}");
        assert!(matches!(
            notices.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(store.load_head_seq(&key).await.unwrap(), 1);
        assert!(!store.is_retired(&key, 1).await.unwrap());
    }
}

#[tokio::test]
async fn a_task_placeholder_and_stream_preview_do_not_make_a_saved_response() {
    use alephcore::gateway::event_emitter::{CollectingEventEmitter, EventEmitter, StreamEvent};
    use alephcore::session::events::requires_receipt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.db");
    let key = owned_session(&path, "partial", "owner").await;
    let tasks = panel_tasks(&dir.path().join("tasks.db"), true).await;
    assert_eq!(tasks.as_array().unwrap().len(), 3);
    let store = event_store(&path);
    assert_eq!(store.load_head_seq(&key).await.unwrap(), 0);
    let start = SessionEvent::TurnStarted {
        turn_id: uuid::Uuid::new_v4(),
        trigger: TurnTrigger::UserMessage,
        at: 1,
    };
    assert!(!requires_receipt(&start));
    store.append(&key, 1, &start, 1).await.unwrap();
    let emitter = CollectingEventEmitter::new();
    emitter
        .emit_response_chunk("pending", "partial", "partial", 0, false, false)
        .await;
    assert!(matches!(
        emitter.events().await.as_slice(),
        [StreamEvent::ResponseChunk {
            is_final: false,
            ..
        }]
    ));
    let rows = event_store(&path).load_all_events(&key).await.unwrap();
    assert!(rows.iter().all(|row| !requires_receipt(&row.event)));
}

mod receipt_paths {
    use super::*;
    use alephcore::agents::{AgentDef, AgentMode, AgentRegistry};
    use alephcore::guardrails::{GuardrailDecision, GuardrailRegistry, InputGuardrail};
    use alephcore::orchestrator::{
        dispatch::{FlowStreamEvent, HarnessRunner},
        flow_spec::{FlowInput, FlowSpec},
        harness_bridge::AgentHarnessRunner,
    };
    use alephcore::session::{InProcessActorSessionService, SessionError, SessionService};
    use std::sync::Arc;
    use tokio::sync::broadcast;
    use tokio_util::sync::CancellationToken;

    struct Refuse;
    #[async_trait::async_trait]
    impl InputGuardrail for Refuse {
        fn name(&self) -> &str {
            "refuse"
        }
        async fn evaluate_input(&self, _: &str) -> GuardrailDecision {
            GuardrailDecision::Block {
                reason: "blocked by receipt test".into(),
                class: alephcore::error::ErrorClass::Fixable,
            }
        }
    }

    async fn run_turn(
        service: Arc<dyn SessionService>,
        key: SessionKey,
        tx: broadcast::Sender<FlowStreamEvent>,
        guarded: bool,
    ) -> Result<alephcore::orchestrator::dispatch::FlowOutcome, alephcore::orchestrator::FlowError>
    {
        let agent_id = key.agent_id();
        let agents = Arc::new(AgentRegistry::new());
        agents.register(AgentDef::new(agent_id, AgentMode::Primary));
        let runner = AgentHarnessRunner {
            agent_registry: agents,
            session_service: service,
            tool_service: Arc::new(alephcore::tools::NullToolService::new()),
            tool_descriptor_lookup: None,
            default_provider: Arc::new(alephcore::providers::default_handle::StaticDefault::new(
                alephcore::providers::create_mock_provider(),
            )),
            named_providers: Default::default(),
            verifier_chain: None,
            context_budget_config: None,
            context_budget_refiner: None,
            skill_system: None,
            guardrails: guarded.then(|| {
                Arc::new(
                    GuardrailRegistry::builder()
                        .with_input(Arc::new(Refuse))
                        .build(),
                )
            }),
            stall_config: None,
            consecutive_failure_cap: None,
            turn_timeout: None,
            turn_budget: None,
            result_store: None,
            default_max_iterations: 2,
            default_prompt_mode: alephcore::thinker::prompt_mode::PromptMode::Minimal,
            power: None,
            memory_context_provider: None,
            raw_memory_store: None,
            memory_project_scoped: false,
            tool_catalog: None,
            session_epoch_registrar: None,
            cheap_provider: None,
            mcp_handle: None,
            prompt_extra_files: None,
            parallel_tool_concurrency: None,
            primary_context_window: None,
            estimate_overhead_cache: Default::default(),
            response_language: None,
        };
        let spec = Arc::new(FlowSpec {
            id: "guarded".into(),
            description: String::new(),
            agent: agent_id.into(),
            brain: alephcore::orchestrator::flow_spec::BrainRef::Default,
            session_strategy: alephcore::orchestrator::flow_spec::SessionStrategy::Reuse,
            overrides: Default::default(),
        });
        runner
            .run(
                key.to_key_string(),
                spec,
                FlowInput::Prompt("screen this".into()),
                Arc::new(alephcore::sandbox::NoopSandbox),
                tx,
                CancellationToken::new(),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                alephcore::thinker::TurnEnvelope::default(),
                None,
                if guarded { "guarded-run" } else { "normal-run" }.into(),
                None,
            )
            .await
    }

    #[tokio::test]
    async fn guardrail_refusal_cannot_leave_an_orphan_run_finish() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("guard.db");
        let key = owned_session(&path, "guarded", "owner").await;
        let conn = open_sqlite_safe(&path).unwrap();
        migrate_add_session_events(&conn).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_reason BEFORE INSERT ON session_events
             WHEN NEW.event_type='error' BEGIN SELECT RAISE(ABORT,'no guardrail receipt'); END;",
        )
        .unwrap();
        let service = Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(conn),
        )));
        let (tx, mut rx) = broadcast::channel(256);
        let result = run_turn(service, key.clone(), tx, true).await;
        assert!(
            matches!(
                result,
                Err(alephcore::orchestrator::FlowError::ReceiptUnavailable)
            ),
            "{result:?}"
        );
        assert!(!std::iter::from_fn(|| rx.try_recv().ok())
            .any(|e| matches!(e, FlowStreamEvent::Complete(_))));
        let saved = event_store(&path).load_all_events(&key).await.unwrap();
        assert!(saved
            .iter()
            .any(|r| matches!(r.event, SessionEvent::RunStarted { .. })));
        assert!(
            !saved
                .iter()
                .any(|r| matches!(r.event, SessionEvent::RunFinished { .. })),
            "orphan finish after refused guardrail receipt"
        );
    }

    async fn spawn_child(
        service: Arc<dyn SessionService>,
        parent: SessionKey,
    ) -> Result<(), String> {
        use alephcore::agents::subagent_spawner::{spawn, SpawnRequest, SpawnerBase};
        let base = SpawnerBase {
            sandbox_factory: None,
            session: service,
            parent_tools: Arc::new(alephcore::tools::NullToolService::new()),
            provider: alephcore::providers::create_mock_provider(),
            chain: alephcore::harness::chain_context::ChainContext::new(),
            raw_memory_writer: None,
            capture_registry: None,
            memory_runtime: None,
            parent_agent_id: Some(parent.agent_id().to_owned()),
            parent_session_id: Some(parent.to_key_string()),
            guardrails: None,
            stall_config: None,
            consecutive_failure_cap: None,
            turn_timeout: None,
            trace_sink: None,
            accounting_sink: None,
            plugin_registry: None,
            subagent_semaphore: None,
            default_max_iterations: Some(2),
            parallel_tool_concurrency: None,
            context_budget_config: None,
            context_budget_refiner: None,
            primary_context_window: None,
            cheap_summary_provider: None,
            verifier_chain: None,
        };
        let agent = AgentDef::new("receipt-child", AgentMode::SubAgent);
        spawn(
            &base,
            SpawnRequest {
                agent_def: &agent,
                task: "return the result",
                context_summary: None,
                model: None,
                timeout_secs: 10,
                cancel: CancellationToken::new(),
                spawn_context: None,
                fork_source: None,
                isolation: None,
                strategy: None,
                session_mode: None,
                request_id: None,
            },
        )
        .await
        .map(|_| ())
    }

    #[tokio::test]
    async fn refused_parent_receipt_cannot_report_child_success() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_parent BEFORE INSERT ON session_events
             WHEN NEW.event_type='subagent_returned' BEGIN SELECT RAISE(ABORT, 'parent refused'); END;",
        ).unwrap();
        let service = Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(conn),
        )));
        let parent = SessionKey::main("parent");
        let mut notices = service.subscribe(&parent).await.unwrap();
        let err = spawn_child(service.clone(), parent).await.unwrap_err();
        assert!(
            err.contains("parent receipt could not be committed"),
            "{err}"
        );
        assert!(!std::iter::from_fn(|| notices.try_recv().ok())
            .any(|r| matches!(r.event, SessionEvent::SubagentReturned { .. })));
    }

    pub(super) async fn observe_publications(service: Arc<dyn SessionService>, key: SessionKey) {
        let mut notices = service.subscribe(&key).await.unwrap();
        for guarded in [false, true] {
            let (tx, mut rx) = broadcast::channel(256);
            let run = tokio::spawn(run_turn(service.clone(), key.clone(), tx, guarded));
            // A normal reply crosses two barriers. A refusal commits the reason and finish together.
            let mut assistant_messages = 0;
            for step in 0..if guarded { 1 } else { 2 } {
                wait_for_barrier(&run).await;
                while let Ok(frame) = rx.try_recv() {
                    assert!(
                        !matches!(frame, FlowStreamEvent::Complete(_)),
                        "early completion"
                    );
                }
                while let Ok(row) = notices.try_recv() {
                    if matches!(row.event, SessionEvent::AssistantMessage { .. }) {
                        assistant_messages += 1;
                    }
                    assert!(
                        !matches!(
                            row.event,
                            SessionEvent::Error { .. } | SessionEvent::RunFinished { .. }
                        ),
                        "early terminal notice"
                    );
                }
                assert_eq!(
                    assistant_messages, step,
                    "assistant notification crossed the wrong barrier"
                );
                release_barrier();
            }
            let result = run.await.unwrap().unwrap();
            let mut completions =
                std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|frame| match frame {
                    FlowStreamEvent::Complete(outcome) => Some(outcome),
                    _ => None,
                });
            let done = completions.next().unwrap();
            assert!(completions.next().is_none());
            assert_eq!(done.final_text, result.final_text);
            assert_eq!(done.final_text.is_empty(), guarded);
            let terminal: Vec<_> = std::iter::from_fn(|| notices.try_recv().ok())
                .filter(|row| {
                    matches!(
                        row.event,
                        SessionEvent::Error { .. } | SessionEvent::RunFinished { .. }
                    )
                })
                .collect();
            assert_eq!(terminal.len(), if guarded { 2 } else { 1 });
            assert!(matches!(
                terminal.last().unwrap().event,
                SessionEvent::RunFinished { .. }
            ));
            if guarded {
                assert!(matches!(
                    &terminal[0].event,
                    SessionEvent::Error { message, .. } if message.contains("blocked by receipt test")
                ));
            }
            send(json!({"final_text":done.final_text,"terminal":terminal}));
        }
        let child = tokio::spawn(spawn_child(service, key));
        wait_for_barrier(&child).await;
        while let Ok(row) = notices.try_recv() {
            assert!(
                !matches!(row.event, SessionEvent::SubagentReturned { .. }),
                "early parent notification"
            );
        }
        release_barrier();
        child.await.unwrap().unwrap();
        let parent_notice = notices.recv().await.unwrap();
        assert!(matches!(
            parent_notice.event,
            SessionEvent::SubagentReturned { .. }
        ));
        send(json!(parent_notice));
    }

    #[tokio::test]
    async fn retirement_unknown_rechecks_the_committed_generation() {
        use alephcore::session::events::Retire;
        for standalone in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("retire.db");
            let key = owned_session(&path, "retiring", "owner").await;
            let (seed, at) = message();
            event_store(&path).append(&key, 1, &seed, at).await.unwrap();
            let conn = open_sqlite_safe(&path).unwrap();
            lose_reply(&conn);
            let store = Arc::new(SqliteEventStore::new(conn));
            let err = if standalone {
                store.retire_from(&key, 1).await.unwrap_err()
            } else {
                InProcessActorSessionService::new(store)
                    .emit_batch(&key, vec![], Some(Retire::From(1)))
                    .await
                    .unwrap_err()
            };
            assert!(event_store(&path).is_retired(&key, 1).await.unwrap());
            assert!(
                matches!(&err, SessionError::AppendOutcomeUnknown(reason) if reason.contains("retirement generation 1 visible")),
                "{err}"
            );
        }
    }

    #[tokio::test]
    async fn fold_unknown_rechecks_the_original_request() {
        use alephcore::context::compact::{
            compactor::ContextCompactor,
            manual::{compact_session_with_fabric, ManualCompactOptions},
        };
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fold.db");
        let key = owned_session(&path, "folding", "owner").await;
        let mut events = vec![];
        for n in 0..40 {
            let (mut seed, at) = message();
            if let SessionEvent::UserMessage { content, .. } = &mut seed {
                content.text = format!("question {n} {}", "q".repeat(400));
            }
            events.push((seed, at));
            let mut reply = confirmation_events().remove(0);
            if let SessionEvent::AssistantMessage {
                content, turn_id, ..
            } = &mut reply
            {
                content.text = format!("answer {n} {}", "x".repeat(500));
                *turn_id = uuid::Uuid::new_v4();
            }
            events.push((reply, at));
        }
        event_store(&path)
            .append_batch(&key, 1, &events, None, Durability::Barrier)
            .await
            .unwrap();
        let conn = open_sqlite_safe(&path).unwrap();
        lose_reply(&conn);
        let store = Arc::new(SqliteEventStore::new(conn));
        let service = InProcessActorSessionService::new(store.clone());
        let mut notices = service.subscribe(&key).await.unwrap();
        let fabric = alephcore::context::fabric::ContextFabric::builder(Arc::new(
            tokio::sync::RwLock::new(alephcore::extension::registry::PluginRegistry::new()),
        ))
        .policy_store(store)
        .build();
        let summarizer = ContextCompactor::new(
            alephcore::providers::create_mock_provider(),
            Default::default(),
        );
        let result = compact_session_with_fabric(
            &service,
            Some(&summarizer),
            Some(&fabric),
            &key,
            &ManualCompactOptions {
                instructions: None,
                keep_tokens: Some(2000),
            },
        )
        .await;
        let err = result.unwrap_err();
        let rows = event_store(&path).load_all_events(&key).await.unwrap();
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r.event, SessionEvent::ViewFoldsCommitted { .. }))
                .count(),
            1,
            "{err}"
        );
        assert!(matches!(
            notices.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
        assert!(
            matches!(
                err.downcast_ref::<SessionError>(),
                Some(SessionError::AppendOutcomeUnknown(reason)) if reason.contains("fold request visible")
            ),
            "{err}"
        );
    }
}

struct NoTools;
impl alephcore::executor::ToolRegistry for NoTools {
    fn get_tool(&self, _: &str) -> Option<&alephcore::tool_metadata::UnifiedTool> {
        None
    }
    fn execute_tool(
        &self,
        _: &str,
        _: serde_json::Value,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = alephcore::error::Result<serde_json::Value>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async { panic!("queue probe must never run a tool") })
    }
}

fn enqueue(root: &std::path::Path, id: &str) -> Result<(), &'static str> {
    use alephcore::gateway::{
        agent_instance::{AgentInstance, AgentInstanceConfig},
        busy_queue::{spawn_queued_run, BusyQueueConfig},
        event_emitter::CollectingEventEmitter,
        execution_engine::{ExecutionEngine, RunRequest},
        i18n::Locale,
    };
    use std::sync::Arc;
    let engine = Arc::new(ExecutionEngine::new(
        Default::default(),
        Arc::new(alephcore::thinker::SingleProviderRegistry::new(
            alephcore::providers::create_mock_provider(),
        )),
        Arc::new(NoTools),
    ));
    let store = FileSessionStore::new(FileSessionStoreConfig {
        base_dir: root.join("sessions"),
        ..Default::default()
    })
    .unwrap();
    let agent = Arc::new(
        AgentInstance::new(
            AgentInstanceConfig {
                agent_id: "continuity".into(),
                agent_dir: root.join("agent"),
                workspace: root.join("workspace"),
                ..Default::default()
            },
            Arc::new(store),
        )
        .unwrap(),
    );
    let request = RunRequest {
        run_id: id.into(),
        input: "whole input".into(),
        session_key: SessionKey::main("continuity"),
        timeout_secs: None,
        metadata: queue_payload(id).metadata,
        attachments: vec![],
        pending_media: Default::default(),
        workspace_override: None,
        max_iterations_override: None,
        model_override: None,
        telecom_public: None,
        telecom_authority: None,
    };
    spawn_queued_run(
        engine,
        request,
        agent,
        Arc::new(CollectingEventEmitter::new()),
        BusyQueueConfig::default(),
        Locale::En,
        "queue probe",
    )
}

#[tokio::test]
async fn source_commit_and_export_are_atomic() {
    use alephcore::session::continuity::{Position, RecoverySource, Source};
    use alephcore::session::{ToolExecutionAttempt, ToolExecutionInputEvidence, ToolExecutionKey};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let key = owned_session(&path, "agent", "alice").await;
    let store = event_store(&path);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER refuse AFTER INSERT ON session_continuity_batches BEGIN SELECT RAISE(ABORT,'rollback'); END;").unwrap();
    assert!(store
        .append_batch(&key, 1, &[message()], None, Durability::Barrier)
        .await
        .is_err());
    db.execute_batch("DROP TRIGGER refuse").unwrap();
    assert!(store.continuity_page(None, 1).await.unwrap().is_empty());
    let secret_canary = "credential-not-for-recovery";
    let turn_id = uuid::Uuid::new_v4();
    let at = now_ms();
    let batch = [
        (
            SessionEvent::UserMessage {
                turn_id,
                at,
                synthetic: false,
                author_user_id: None,
                content: MessageContent {
                    text: "public message".into(),
                    blocks: vec![],
                    thinking: Some(secret_canary.into()),
                    thinking_signature: None,
                },
            },
            at,
        ),
        (
            SessionEvent::ToolCallRequested {
                turn_id,
                at,
                call_id: "op".into(),
                name: "test".into(),
                input: json!({"credential":secret_canary}),
                identity: None,
            },
            at,
        ),
        (
            SessionEvent::ToolExecutionTracked {
                key: ToolExecutionKey {
                    turn_id,
                    call_id: "op".into(),
                },
                parent: None,
                operation_owner_user_id: Some("alice".into()),
                at,
            },
            at,
        ),
    ];
    store
        .append_batch(&key, 1, &batch, None, Durability::Barrier)
        .await
        .unwrap();
    let (_, scope, first) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    store
        .append_tool_execution(
            &key,
            &SessionEvent::ToolExecutionAdmitted {
                key: ToolExecutionKey {
                    turn_id,
                    call_id: "op".into(),
                },
                attempt: ToolExecutionAttempt {
                    attempt_id: uuid::Uuid::new_v4(),
                    target: alephcore::capability::descriptor::CapabilityId {
                        namespace: "aleph/tools".into(),
                        name: "test".into(),
                    },
                    input: ToolExecutionInputEvidence::Withheld,
                    owner_generation: None,
                    replay: None,
                },
                at,
            },
            at,
        )
        .await
        .unwrap();
    store
        .append_batch(
            &key,
            5,
            &[(
                SessionEvent::ToolCallEffectiveInput {
                    turn_id,
                    at,
                    call_id: "op".into(),
                    input: json!({"token":secret_canary}),
                },
                at,
            )],
            None,
            Durability::Barrier,
        )
        .await
        .unwrap();
    drop(store);
    let reopened = event_store(&path);
    let source: &dyn RecoverySource = &reopened;
    let start = Position {
        source: Source::Session,
        commit: 0,
        visibility: 0,
    };
    let mut page = source.read_page(&scope, start, 1).await.unwrap();
    let committed_ids = vec!["1", "2", "3"];
    let page_ids: Vec<_> = page.iter().map(|r| r.native_id.as_str()).collect();
    assert_eq!(page_ids, committed_ids);
    assert!(page
        .iter()
        .all(|r| r.at == first && r.scope == scope && r.version == 1));
    let rest = source.read_page(&scope, first, 2).await.unwrap();
    assert_eq!(rest.len(), 2);
    assert_eq!(rest[0].native_id, "4");
    assert_eq!(rest[1].native_id, "5");
    assert!(source
        .read_page(&scope, rest[1].at, 1)
        .await
        .unwrap()
        .is_empty());
    page.extend(rest);
    let encoded = serde_json::to_string(&page).unwrap();
    assert!(!encoded.contains(secret_canary));
    assert!(encoded.contains("public message") && encoded.contains("op"));
    assert!(!encoded.to_lowercase().contains("withheld"));
    let mut foreign = scope.clone();
    foreign.incarnation = uuid::Uuid::new_v4();
    assert!(source.read_page(&foreign, start, 1).await.is_err());
    assert!(source
        .read_page(
            &scope,
            Position {
                source: Source::Task,
                ..start
            },
            1
        )
        .await
        .is_err());
    assert!(source
        .read_page(
            &scope,
            Position {
                visibility: 1,
                ..first
            },
            1
        )
        .await
        .is_err());
    db.execute("DELETE FROM session_events WHERE seq=2", [])
        .unwrap();
    assert!(source.read_page(&scope, start, 1).await.is_err());
}

#[tokio::test]
async fn task_source_commits_changes_in_transaction_batches() {
    use alephcore::session::continuity::{Position, RecoverySource, Source};
    use alephcore::tasks::coordination::TaskScope;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let key = owned_session(&path, "continuity", "owner").await;
    let store = event_store(&path);
    store
        .append_batch(&key, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let (_, scope, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    let start = Position {
        source: Source::Task,
        commit: 0,
        visibility: 0,
    };
    let path = dir.path().join("tasks.sqlite");
    let tasks = SqliteCoordTaskStore::new(open_sqlite_safe(&path).unwrap());
    tasks.migrate().await.unwrap();
    let task_scope = TaskScope::Session {
        root: key.to_key_string(),
    };
    let input = || NewCoordTask {
        team_id: None,
        subject: "visible".into(),
        description: "secret-canary".into(),
        owner: None,
        priority: Priority::Normal,
        blocked_by: vec![],
        metadata: json!({"token":"secret-canary"}),
    };
    let legacy = tasks.create_scoped(&task_scope, input()).await.unwrap();
    let task = store
        .with_recovery_scope(&scope, tasks.create_scoped(&task_scope, input()))
        .await
        .unwrap()
        .unwrap();
    let page = tasks.read_page(&scope, start, 1).await.unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].native_id, task.id);
    assert_eq!(page[0].at.commit, 1);
    let second = SqliteCoordTaskStore::new(open_sqlite_safe(&path).unwrap());
    let handle = second.connection_handle();
    {
        let conn = handle.lock().await;
        conn.execute(
            "INSERT INTO coord_task_dependencies(task_id,depends_on) VALUES(?1,?2)",
            [&task.id, &legacy.id],
        )
        .unwrap();
        conn.execute("DELETE FROM coord_tasks WHERE id=?1", [&legacy.id])
            .unwrap();
    }
    let unproven = tasks.read_page(&scope, page[0].at, 1).await.unwrap();
    assert!(
        unproven.is_empty(),
        "cascade disclosed an unbound dependency: {unproven:?}"
    );
    {
        let mut conn = handle.lock().await;
        let tx = conn.transaction().unwrap();
        tx.execute(
            "UPDATE coord_tasks SET status='cancelled' WHERE id=?1",
            [&task.id],
        )
        .unwrap();
        tx.rollback().unwrap();
        let tx = conn.transaction().unwrap();
        for status in ["in_progress", "completed"] {
            tx.execute(
                "UPDATE coord_tasks SET status=?2,completed_at=1000 WHERE id=?1",
                [task.id.as_str(), status],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        conn.execute("INSERT INTO coord_task_journals(task_id,agent_id,summary,artifacts_ref,created_at) VALUES (?1,'a','secret-canary','[\"artifact-v1\"]',1000)",[&task.id]).unwrap();
        conn.execute("DELETE FROM coord_tasks WHERE id=?1", [&task.id])
            .unwrap();
    }
    drop(handle);
    drop(second);
    drop(tasks);
    let tasks = SqliteCoordTaskStore::new(open_sqlite_safe(&path).unwrap());
    tasks.migrate().await.unwrap();
    let next = tasks.read_page(&scope, page[0].at, 1).await.unwrap();
    assert_eq!(next.len(), 2);
    assert_eq!(next[0].at, next[1].at);
    assert_eq!(next[0].at.commit, 2);
    let rest = tasks.read_page(&scope, next[1].at, 10).await.unwrap();
    assert_eq!(rest.last().unwrap().at.commit, 4);
    let encoded = serde_json::to_string(&(page, next, rest)).unwrap();
    assert!(
        encoded.contains("in_progress")
            && encoded.contains("completed")
            && encoded.contains("unavailable:0")
            && encoded.contains("deleted\":true")
    );
    assert!(!encoded.contains("cancelled") && !encoded.contains("secret-canary"));
    let parent = store
        .with_recovery_scope(&scope, tasks.create_scoped(&task_scope, input()))
        .await
        .unwrap()
        .unwrap();
    let mut dependent = input();
    dependent.blocked_by.push(parent.id.clone());
    let child = store
        .with_recovery_scope(&scope, tasks.create_scoped(&task_scope, dependent))
        .await
        .unwrap()
        .unwrap();
    tasks
        .connection_handle()
        .lock()
        .await
        .execute("DELETE FROM coord_tasks WHERE id=?1", [&parent.id])
        .unwrap();
    let changes = tasks
        .read_page(&scope, Position { commit: 4, ..start }, 3)
        .await
        .unwrap();
    let edges: Vec<_> = changes
        .iter()
        .filter_map(|r| match &r.payload {
            alephcore::session::continuity::PublicFact::Dependency {
                parent: id,
                deleted,
                ..
            } => {
                assert_eq!(r.native_id, child.id);
                assert_eq!(*id, parent.id);
                Some((r.at.commit, *deleted))
            }
            _ => None,
        })
        .collect();
    assert_eq!(edges, [(6, false), (7, true)]);
    let mut other = scope.clone();
    other.incarnation = uuid::Uuid::new_v4();
    assert!(tasks.read_page(&other, start, 1).await.unwrap().is_empty());
    assert!(store
        .with_recovery_scope(&other, async { panic!("unverified scope") })
        .await
        .is_err());
}

#[test]
fn file_sources_keep_committed_order_and_isolate_unbound_rows() {
    // Queue and process roots are process-wide. Do not race the receipt tests.
    assert!(std::process::Command::new(env::current_exe().unwrap())
        .args(["--ignored", "--exact", "recovery_file_writer"])
        .status()
        .unwrap()
        .success());
}

#[tokio::test]
#[ignore = "isolated process for file_sources_keep_committed_order_and_isolate_unbound_rows"]
async fn recovery_file_writer() {
    use alephcore::gateway::busy_queue::durable;
    use alephcore::session::continuity::{FileRecoverySource, Position, RecoverySource, Source};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let key = owned_session(&path, "continuity", "owner").await;
    let store = event_store(&path);
    store
        .append_batch(&key, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let (_, scope, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    let queue = dir.path().join("queue");
    let child = dir.path().join("child");
    let process = dir.path().join("process");
    durable::init(queue.clone());
    assert!(durable::record_enqueued(queue_payload("legacy")));
    store
        .with_recovery_scope(&scope, async {
            let interrupted = std::panic::catch_unwind(|| {
                durable::with_before_queue_publish(
                    || panic!("before rename"),
                    || durable::record_enqueued(queue_payload("interrupted")),
                )
            });
            assert!(interrupted.is_err());
            assert!(!queue.join("run-interrupted/state.json").exists());
            let mut payload = queue_payload("run");
            payload
                .metadata
                .insert("token".into(), "secret-canary".into());
            assert!(durable::record_enqueued(payload));
            assert!(!durable::record_enqueued(queue_payload("run")));
            assert!(durable::survivors().iter().any(|item| item.run_id == "run"));
            durable::record_settled("legacy", durable::SettleReason::Purged);
            alephcore::agents::background_persistence::write_recovery_fixture(
                child.clone(),
                &key.to_key_string(),
            );
            alephcore::builtin_tools::process_journal::write_recovery_fixture(
                process.clone(),
                &key,
            );
        })
        .await
        .unwrap();
    durable::record_settled("run", durable::SettleReason::Cancelled);
    for (root, source, id) in [
        (queue.clone(), Source::Queue, "run"),
        (child, Source::Child, "child"),
        (process, Source::Process, "bash:42"),
    ] {
        let start = Position {
            source,
            commit: 0,
            visibility: 0,
        };
        let reader = FileRecoverySource::new(root.clone(), source).unwrap();
        let page = reader.read_page(&scope, start, 1).await.unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(page[0].native_id, id);
        assert_eq!(page[0].at.commit, 1);
        let reopened = FileRecoverySource::new(root, source).unwrap();
        let rest = reopened.read_page(&scope, page[0].at, 10).await.unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].at.commit, 2);
        assert_eq!(rest[0].native_id, id);
        assert_ne!(page[0].payload, rest[0].payload);
        let encoded = serde_json::to_string(&(page, rest)).unwrap();
        assert!(!encoded.contains("secret-canary"));
        let mut other = scope.clone();
        other.owner = "mallory".into();
        assert!(reopened
            .read_page(&other, start, 1)
            .await
            .unwrap()
            .is_empty());
    }
    // Sweep a settled entry, then immediately reuse the same directory without
    // a binding. No read may intervene and implicitly resolve the deletion.
    let entry = queue.join("run-run");
    std::fs::File::open(&entry)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1))
        .unwrap();
    let _ = durable::survivors();
    assert!(!entry.exists());
    assert!(durable::record_enqueued(queue_payload("run")));
    let reader = FileRecoverySource::new(queue, Source::Queue).unwrap();
    let after = Position {
        source: Source::Queue,
        commit: 2,
        visibility: 0,
    };
    let deleted = reader.read_page(&scope, after, 1).await.unwrap();
    assert_eq!(deleted.len(), 1);
    assert!(matches!(
        deleted[0].payload,
        alephcore::session::continuity::PublicFact::Removed
    ));
    store
        .with_recovery_scope(&scope, async {
            assert!(durable::record_enqueued(queue_payload("next")));
        })
        .await
        .unwrap();
    let next = reader.read_page(&scope, deleted[0].at, 10).await.unwrap();
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].native_id, "next");
}

#[tokio::test]
async fn export_rejects_retired_content_and_foreign_batch_positions() {
    use alephcore::session::continuity::{Position, RecoverySource, Source};
    use alephcore::session::events::Retire;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("events.sqlite");
    let key = owned_session(&path, "source", "owner").await;
    let other = owned_session(&path, "other", "owner").await;
    let store = event_store(&path);
    store
        .append_batch(&key, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    store
        .append_batch(&other, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let scopes = store.continuity_page(None, 2).await.unwrap();
    let (_, scope, first) = &scopes[0];
    let start = Position {
        source: Source::Session,
        commit: 0,
        visibility: 0,
    };
    assert!(store.read_page(scope, scopes[1].2, 1).await.is_err());
    let at = now_ms();
    let events = [
        (
            SessionEvent::SessionForked {
                parent_session_id: other.to_key_string(),
                at,
            },
            at,
        ),
        (
            SessionEvent::CompactionPerformed {
                from_seq: 1,
                to_seq: 1,
                summary_ref: "summary-1".into(),
                at,
            },
            at,
        ),
    ];
    store
        .append_batch(
            &key,
            2,
            &events,
            Some(Retire::Through {
                through: 1,
                live: 1,
            }),
            Durability::Barrier,
        )
        .await
        .unwrap();
    let page = store.read_page(scope, start, 10).await.unwrap();
    let encoded = serde_json::to_string(&page).unwrap();
    assert!(!encoded.contains("saved"));
    assert!(encoded.contains("summary-1") && encoded.contains(&other.to_key_string()));
    assert_eq!(page.last().unwrap().at.visibility, 1);
    assert_eq!(store.read_page(scope, *first, 1).await.unwrap().len(), 2);
    let conn = open_sqlite_safe(&path).unwrap();
    conn.execute(
        "UPDATE sessions SET owner_user_id='new-owner' WHERE key=?1",
        [key.to_key_string()],
    )
    .unwrap();
    assert!(store.read_page(scope, start, 10).await.is_err());
}

async fn recovery_task_fixture(
    root: &std::path::Path,
) -> (
    SqliteCoordTaskStore,
    alephcore::session::continuity::ScopeKey,
    String,
    String,
) {
    use alephcore::tasks::coordination::TaskScope;
    let path = root.join("events.sqlite");
    let key = owned_session(&path, "continuity", "owner").await;
    let store = event_store(&path);
    store
        .append_batch(&key, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let (_, scope, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    let tasks = SqliteCoordTaskStore::new(open_sqlite_safe(&root.join("tasks.sqlite")).unwrap());
    tasks.migrate().await.unwrap();
    let task_scope = TaskScope::Session {
        root: key.to_key_string(),
    };
    let input = |blocked_by| NewCoordTask {
        team_id: None,
        subject: "visible".into(),
        description: String::new(),
        owner: None,
        priority: Priority::Normal,
        blocked_by,
        metadata: json!({}),
    };
    let (parent, child) = store
        .with_recovery_scope(&scope, async {
            let parent = tasks
                .create_scoped(&task_scope, input(vec![]))
                .await
                .unwrap();
            let child = tasks
                .create_scoped(&task_scope, input(vec![parent.id.clone()]))
                .await
                .unwrap();
            (parent.id, child.id)
        })
        .await
        .unwrap();
    (tasks, scope, parent, child)
}

#[tokio::test]
async fn recovery_task_cascade_exports_each_owned_deletion_once() {
    use alephcore::session::continuity::{Position, PublicFact, RecoverySource, Source};
    let root = tempfile::tempdir().unwrap();
    let (tasks, scope, parent, child) = recovery_task_fixture(root.path()).await;
    let start = Position {
        source: Source::Task,
        commit: 0,
        visibility: 0,
    };
    let handle = tasks.connection_handle();
    {
        let conn = handle.lock().await;
        conn.execute("INSERT INTO coord_task_runs(id,task_id,agent_id,started_at,status) VALUES('attempt',?1,'agent',1,'completed')",[&child]).unwrap();
        conn.execute("INSERT INTO coord_task_comments(id,task_id,author,body,created_at) VALUES('comment',?1,'actor','private-body',1)",[&child]).unwrap();
        conn.execute("INSERT INTO coord_task_journals(task_id,agent_id,summary,artifacts_ref,created_at) VALUES(?1,'agent','private-summary','[\"artifact-v1\"]',1)",[&child]).unwrap();
    }
    let after = tasks
        .read_page(&scope, start, 10)
        .await
        .unwrap()
        .last()
        .unwrap()
        .at;
    {
        let mut conn = handle.lock().await;
        let tx = conn.transaction().unwrap();
        tx.execute("DELETE FROM coord_tasks WHERE id=?1", [&child])
            .unwrap();
        tx.rollback().unwrap();
    }
    assert!(tasks.read_page(&scope, after, 1).await.unwrap().is_empty());
    handle
        .lock()
        .await
        .execute("DELETE FROM coord_tasks WHERE id=?1", [&child])
        .unwrap();
    let page = tasks.read_page(&scope, after, 1).await.unwrap();
    let mut removed = Vec::new();
    for record in &page {
        assert_eq!(record.at.commit, after.commit + 1);
        assert_eq!(record.native_id, child);
        removed.push(match &record.payload {
            PublicFact::Task { deleted: true, .. } => "task",
            PublicFact::Dependency {
                parent: id,
                deleted: true,
                ..
            } if id == &parent => "dependency",
            PublicFact::TaskRun {
                run, deleted: true, ..
            } if run == "attempt" => "run",
            PublicFact::Comment {
                comment,
                deleted: true,
                ..
            } if comment == "comment" => "comment",
            PublicFact::Artifacts {
                references,
                deleted: true,
                ..
            } if references == &["unavailable:0"] => "journal",
            _ => panic!("unexpected cascade record"),
        });
    }
    removed.sort_unstable();
    assert_eq!(removed, ["comment", "dependency", "journal", "run", "task"]);
    assert!(tasks
        .read_page(&scope, page.last().unwrap().at, 1)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn recovery_artifact_locations_never_enter_changes_or_block_paging() {
    use alephcore::session::continuity::{Position, PublicFact, RecoverySource, Source};
    use alephcore::tasks::coordination::NewTaskExitJournal;
    let root = tempfile::tempdir().unwrap();
    let (tasks, scope, _, child) = recovery_task_fixture(root.path()).await;
    let start = Position {
        source: Source::Task,
        commit: 0,
        visibility: 0,
    };
    let after = tasks
        .read_page(&scope, start, 10)
        .await
        .unwrap()
        .last()
        .unwrap()
        .at;
    let location = format!("{}{}{}", "https", "://", "private.invalid/report");
    let refs = vec![
        "artifact-v1".into(),
        location.clone(),
        format!("{location}?signature=private-canary"),
    ];
    for _ in 0..2 {
        tasks
            .upsert_task_journal(NewTaskExitJournal {
                task_id: child.clone(),
                agent_id: "agent".into(),
                summary: "private-summary".into(),
                decisions: vec![],
                artifacts_ref: refs.clone(),
                next_steps: vec![],
                confidence: None,
            })
            .await
            .unwrap();
    }
    let handle = tasks.connection_handle();
    {
        let conn = handle.lock().await;
        conn.execute("DELETE FROM coord_tasks WHERE id=?1", [&child])
            .unwrap();
        let leaked: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM coord_recovery_changes
             WHERE payload LIKE '%private%' OR payload LIKE '%://%')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!leaked, "private location copied into the change journal");
    }
    // Simulate the previous trigger's stored payload, then exercise upgrade
    // and a second migration without changing the original commit boundaries.
    {
        let conn = handle.lock().await;
        conn.execute_batch("DROP TRIGGER coord_recovery_owned_rows_v2")
            .unwrap();
        conn.execute(
            "UPDATE coord_recovery_changes SET payload=json_set(payload,'$.artifacts',?1)
             WHERE json_extract(payload,'$.kind')='task_journals'",
            [serde_json::to_string(&refs).unwrap()],
        )
        .unwrap();
    }
    tasks.migrate().await.unwrap();
    tasks.migrate().await.unwrap();
    let mut cursor = after;
    let mut stable = None;
    for deleting in [false, false, true] {
        let page = tasks.read_page(&scope, cursor, 1).await.unwrap();
        let record = page
            .iter()
            .find(|r| matches!(r.payload, PublicFact::Artifacts { .. }))
            .unwrap();
        let PublicFact::Artifacts {
            references,
            deleted,
            ..
        } = &record.payload
        else {
            unreachable!()
        };
        assert_eq!(references.len(), 3);
        assert_eq!(
            references,
            &["unavailable:0", "unavailable:1", "unavailable:2"]
        );
        assert_eq!(*deleted, deleting);
        let encoded = serde_json::to_string(&page).unwrap();
        assert!(
            !encoded.contains("private")
                && !encoded.contains("://")
                && !encoded.contains("signature")
        );
        assert_eq!(stable.get_or_insert_with(|| references.clone()), references);
        cursor = record.at;
    }
}

#[tokio::test]
async fn recovery_attachment_only_messages_keep_content_addresses() {
    use alephcore::session::continuity::{Position, RecoverySource, Source};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("events.sqlite");
    let key = owned_session(&path, "continuity", "owner").await;
    let store = event_store(&path);
    let data = STANDARD.encode(b"private-bytes");
    let digest = hex::encode(Sha256::digest(b"private-bytes"));
    let image = json!({"Image":{"mime_type":"image/png","data":data}});
    let marker = json!({"Json":{"value":{"aleph_attachment":{"mime_type":"image/png","name":"private-name","data":data,"token":"private-canary"}}}});
    let private =
        json!({"Thinking":{"thinking":"private-reasoning","signature":"private-signature"}});
    let at = now_ms();
    let preview = json!({"Image":{"mime_type":"image/png","data":STANDARD.encode(b"preview")}});
    let messages = [vec![preview, marker.clone(), marker, private], vec![image]].map(|blocks| {
        (
            SessionEvent::UserMessage {
                turn_id: uuid::Uuid::new_v4(),
                at,
                synthetic: false,
                author_user_id: None,
                content: MessageContent {
                    text: String::new(),
                    blocks,
                    thinking: None,
                    thinking_signature: None,
                },
            },
            at,
        )
    });
    store
        .append_batch(&key, 1, &messages, None, Durability::Barrier)
        .await
        .unwrap();
    let (_, scope, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    let start = Position {
        source: Source::Session,
        commit: 0,
        visibility: 0,
    };
    let page = store.read_page(&scope, start, 1).await.unwrap();
    assert_eq!(page.len(), 2);
    for record in page {
        assert_eq!(record.dependencies, [digest.clone()]);
        let encoded = serde_json::to_string(&record.payload).unwrap();
        assert_eq!(encoded.matches(&digest).count(), 1);
        assert!(
            !encoded.contains("private")
                && !encoded.contains(&data)
                && !encoded.contains("image/png")
        );
    }
}

#[tokio::test]
async fn unverified_journal_slots_never_export_as_native_identities() {
    use alephcore::session::continuity::{Position, PublicFact, RecoverySource, Source};
    use alephcore::tasks::coordination::NewTaskExitJournal;
    let root = tempfile::tempdir().unwrap();
    let (tasks, scope, _, child) = recovery_task_fixture(root.path()).await;
    let start = Position {
        source: Source::Task,
        commit: 0,
        visibility: 0,
    };
    let after = tasks
        .read_page(&scope, start, 10)
        .await
        .unwrap()
        .last()
        .unwrap()
        .at;
    let canary = format!("sk-{}", "a".repeat(44));
    let opaque = uuid::Uuid::new_v4().to_string();
    let refs = vec![
        format!("https{}private.invalid/report", "://"),
        canary.clone(),
        opaque.clone(),
    ];
    let input = || NewTaskExitJournal {
        task_id: child.clone(),
        agent_id: "agent".into(),
        summary: "private-summary".into(),
        decisions: vec![],
        artifacts_ref: refs.clone(),
        next_steps: vec![],
        confidence: None,
    };
    tasks.upsert_task_journal(input()).await.unwrap();
    let handle = tasks.connection_handle();
    let assert_safe = |conn: &rusqlite::Connection| {
        let leaked: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM coord_recovery_changes
             WHERE instr(payload,?1)>0 OR instr(payload,?2)>0 OR instr(payload,'private.invalid')>0)",
            [&canary, &opaque], |r| r.get(0),
        ).unwrap();
        assert!(
            !leaked,
            "free-form journal text escaped into the recovery log"
        );
    };
    {
        let conn = handle.lock().await;
        assert_safe(&conn);
        // Simulate the last migration, which trusted identifier-shaped strings.
        conn.execute_batch(
            "DROP TRIGGER coord_recovery_owned_rows_v2;
             CREATE TRIGGER coord_recovery_owned_rows BEFORE DELETE ON coord_tasks
             BEGIN SELECT 1; END;",
        )
        .unwrap();
        conn.execute(
            "UPDATE coord_recovery_changes SET payload=json_set(payload,'$.artifacts',?1)
             WHERE json_extract(payload,'$.kind')='task_journals'",
            [serde_json::to_string(&refs).unwrap()],
        )
        .unwrap();
    }
    let legacy = tasks.read_page(&scope, after, 1).await.unwrap();
    assert_eq!(legacy.len(), 1);
    assert!(legacy[0].dependencies.is_empty());
    let before = serde_json::to_string(&legacy).unwrap();
    assert!(
        !before.contains(&canary)
            && !before.contains(&opaque)
            && !before.contains("private.invalid")
    );
    tasks.migrate().await.unwrap();
    tasks.migrate().await.unwrap();
    assert!(tasks.read_page(&scope, after, 1).await.unwrap() == legacy);
    tasks.upsert_task_journal(input()).await.unwrap();
    assert!(
        tasks
            .get_task_journal(&child)
            .await
            .unwrap()
            .unwrap()
            .artifacts_ref
            == refs
    );
    {
        let conn = handle.lock().await;
        conn.execute("DELETE FROM coord_tasks WHERE id=?1", [&child])
            .unwrap();
        assert_safe(&conn);
    }
    let page = tasks.read_page(&scope, after, 3).await.unwrap();
    let encoded = serde_json::to_string(&page).unwrap();
    assert!(
        !encoded.contains(&canary)
            && !encoded.contains(&opaque)
            && !encoded.contains("private.invalid")
    );
    let mut revisions = Vec::new();
    for record in page {
        if let PublicFact::Artifacts {
            revision,
            references,
            deleted,
        } = record.payload
        {
            assert_eq!(record.native_id, child);
            assert!(record.dependencies.is_empty());
            assert_eq!(
                references,
                ["unavailable:0", "unavailable:1", "unavailable:2"]
            );
            assert_eq!(deleted, revisions.len() == 2);
            revisions.push(revision);
        }
    }
    assert_eq!(revisions.len(), 3);
    assert!(revisions.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn unbound_cancellation_survives_an_unrelated_broken_intent() {
    let root = tempfile::tempdir().unwrap();
    for phase in ["cancel", "restart"] {
        assert!(std::process::Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "cancel_with_broken_intent_worker"])
            .env("CONTINUITY_ROOT", root.path())
            .env("CONTINUITY_ROLE", phase)
            .status()
            .unwrap()
            .success());
    }
}

#[tokio::test]
#[ignore = "subprocess of unbound_cancellation_survives_an_unrelated_broken_intent"]
async fn cancel_with_broken_intent_worker() {
    use alephcore::gateway::busy_queue::{cancel_queued_run, durable, register_run_in_lane};
    use alephcore::session::continuity::{FileRecoverySource, Position, RecoverySource, Source};
    let root = PathBuf::from(env::var_os("CONTINUITY_ROOT").unwrap());
    let queue = root.join("queue");
    durable::init(queue.clone());
    if env::var("CONTINUITY_ROLE").unwrap() == "restart" {
        assert!(
            !durable::survivors().iter().any(|p| p.run_id == "unbound"),
            "cancelled item returned to replay after restart"
        );
        return;
    }
    let path = root.join("events.sqlite");
    let key = owned_session(&path, "continuity", "owner").await;
    let store = event_store(&path);
    store
        .append_batch(&key, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let (_, scope, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    assert!(durable::record_enqueued(queue_payload("unbound")));
    let _ticket = register_run_in_lane(&key.to_key_string(), 2, "unbound").unwrap();
    store
        .with_recovery_scope(&scope, async {
            assert!(durable::record_enqueued(queue_payload("broken")));
        })
        .await
        .unwrap();
    std::fs::write(queue.join("run-broken/state.json"), b"{").unwrap();
    let reader = FileRecoverySource::new(queue, Source::Queue).unwrap();
    let start = Position {
        source: Source::Queue,
        commit: 0,
        visibility: 0,
    };
    assert!(reader.read_page(&scope, start, 1).await.is_err());
    assert!(durable::survivors().iter().any(|p| p.run_id == "unbound"));
    assert!(cancel_queued_run("unbound"));
    assert!(reader.read_page(&scope, start, 1).await.is_err());
}

#[cfg(unix)]
mod replica_fixture {
    use super::*;
    use alephcore::session::continuity::{Position, RecoveryRecord, RecoverySource, Source};

    pub fn generation(root: &std::path::Path) -> PathBuf {
        let mut entries = std::fs::read_dir(root).unwrap();
        let generation = entries.next().unwrap().unwrap().path();
        assert!(entries.next().is_none());
        generation
    }

    pub fn kill_writer(root: &std::path::Path, records: &[RecoveryRecord], cut: &str) {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let mut child = Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "replica_writer", "--nocapture"])
            .env("CONTINUITY_ROOT", root)
            .env("REPLICA_CUT", cut)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(records).unwrap())
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(output.any(|line| line.unwrap() == format!("CONTINUITY {}", json!({"cut":cut}))));
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
    }

    pub async fn batches(root: &std::path::Path) -> Vec<RecoveryRecord> {
        let path = root.join("events.sqlite");
        let key = owned_session(&path, "agent", "replica-owner").await;
        let store = event_store(&path);
        for start in [1, 3] {
            store
                .append_batch(
                    &key,
                    start,
                    &[message(), message()],
                    None,
                    Durability::Barrier,
                )
                .await
                .unwrap();
        }
        let (_, scope, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
        let start = Position {
            source: Source::Session,
            commit: 0,
            visibility: 0,
        };
        let records = store.read_page(&scope, start, 2).await.unwrap();
        assert_eq!(records.len(), 4);
        records
    }
}

#[cfg(unix)]
#[tokio::test]
async fn manifest_is_only_publish_point() {
    use alephcore::session::continuity::replica::{publish, reopen, Protection};
    for cut in ["mid-segment", "before-manifest", "before-readback"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap().join("replica");
        let verified_next = replica_fixture::batches(dir.path()).await;
        let scope = &verified_next[0].scope;
        let previous = verified_next[..2].to_vec();
        let first =
            publish(&root, None, &previous).expect("initial committed batch must be publishable");
        assert_eq!(
            reopen(&root, scope, Protection::Native).unwrap(),
            (first.clone(), previous.clone())
        );
        replica_fixture::kill_writer(&root, &verified_next, cut);
        let (_, actual) = reopen(&root, scope, Protection::Native).unwrap();
        assert!(actual == previous || actual == verified_next);
        assert_eq!(
            &actual,
            if cut == "before-readback" {
                &verified_next
            } else {
                &previous
            }
        );
        verify_two_restarts(
            &root.with_file_name("events.sqlite"),
            cut,
            &verified_next
                .iter()
                .map(|r| r.native_id.parse().unwrap())
                .collect::<Vec<_>>(),
        );
        let (current, _) = reopen(&root, scope, Protection::Native).unwrap();
        let next = publish(&root, Some(&current), &verified_next).unwrap();
        assert_eq!(publish(&root, Some(&next), &verified_next).unwrap(), next);
        let (_, replayed) = reopen(&root, scope, Protection::Native).unwrap();
        let duplicates = replayed.len()
            - replayed
                .iter()
                .map(|r| &r.native_id)
                .collect::<std::collections::HashSet<_>>()
                .len();
        assert_eq!(duplicates, 0);
        assert_eq!(replayed, verified_next);
        assert_eq!(next.segments.len(), 2);
        assert_eq!(next.segments[0], first.segments[0]);
        assert_eq!(next.covered, vec![verified_next[3].at]);
        assert!(publish(&root, Some(&first), &previous).is_err());
    }
}

#[cfg(unix)]
#[test]
#[ignore]
fn replica_writer() {
    use alephcore::session::continuity::{
        replica::{publish_until, reopen, Protection},
        RecoveryRecord,
    };
    let root = PathBuf::from(env::var_os("CONTINUITY_ROOT").unwrap());
    let cut = env::var("REPLICA_CUT").unwrap();
    let records: Vec<RecoveryRecord> = serde_json::from_reader(io::stdin()).unwrap();
    let prior = (cut != "mid-policy").then(|| {
        reopen(&root, &records[0].scope, Protection::Native)
            .unwrap()
            .0
    });
    let batch = if prior.is_some() {
        &records[2..]
    } else {
        &records[..]
    };
    publish_until(&root, prior.as_ref(), batch, |stage| {
        if stage == cut {
            send(json!({"cut":stage}));
            loop {
                std::thread::park();
            }
        }
        Ok(())
    })
    .unwrap();
    panic!("missed crash point");
}

#[cfg(unix)]
#[tokio::test]
async fn replica_requires_matching_storage_protection() {
    use alephcore::secrets::crypto::SecretsCrypto;
    use alephcore::session::continuity::replica::{
        publish, publish_with_protection, reopen, Protection,
    };
    use std::{
        fs,
        os::unix::fs::{symlink, MetadataExt, PermissionsExt},
    };
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let root = parent.join("secret-root");
    let records = replica_fixture::batches(&parent).await;
    let scope = &records[0].scope;
    let key = SecretsCrypto::new("isolated-test-key");
    let sealed = Protection::Encrypted(&key);
    let empty = SecretsCrypto::new("");
    let wrong = SecretsCrypto::new("unrelated");
    assert!(publish_with_protection(&root, None, &records, Protection::Encrypted(&empty)).is_err());
    assert!(!root.exists());
    let first = publish_with_protection(&root, None, &records[..2], sealed).unwrap();
    let generation = replica_fixture::generation(&root);
    assert_eq!(fs::metadata(&root).unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&generation).unwrap().mode() & 0o777, 0o700);
    for entry in fs::read_dir(&generation).unwrap() {
        let path = entry.unwrap().path();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        let bytes = fs::read(path).unwrap();
        let data = String::from_utf8_lossy(&bytes);
        assert!(!data.contains("saved") && !data.contains("replica-owner"));
    }
    for denied in [
        Protection::Native,
        Protection::Encrypted(&wrong),
        Protection::Encrypted(&empty),
    ] {
        let err = reopen(&root, scope, denied).unwrap_err().to_string();
        assert!(!err.contains("secret-root") && !err.contains("replica-owner"));
        assert!(publish_with_protection(&root, Some(&first), &records, denied).is_err());
    }
    let next = publish_with_protection(&root, Some(&first), &records, sealed).unwrap();
    assert_eq!(
        reopen(&root, scope, sealed).unwrap(),
        (next.clone(), records.clone())
    );
    let policy = generation.join("protection.json");
    let hidden = parent.join("missing-policy");
    fs::rename(&policy, &hidden).unwrap();
    let partial = generation.join(".protection.tmp");
    fs::write(&partial, b"incomplete").unwrap();
    assert!(publish(&root, None, &records).is_err());
    assert!(!policy.exists());
    assert!(partial.exists());
    fs::remove_file(partial).unwrap();
    fs::rename(hidden, &policy).unwrap();
    let manifest = generation.join("manifest.json");
    fs::rename(&manifest, generation.join("lost")).unwrap();
    assert!(publish(&root, None, &records).is_err());
    fs::rename(generation.join("lost"), &manifest).unwrap();
    let file = generation.join(&next.segments[0].file);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(reopen(&root, scope, sealed).is_err());
    assert!(publish_with_protection(&root, Some(&next), &[], sealed).is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    let moved = parent.join("external");
    fs::rename(&file, &moved).unwrap();
    symlink(&moved, &file).unwrap();
    assert!(reopen(&root, scope, sealed).is_err());
    fs::remove_file(&file).unwrap();
    fs::hard_link(&moved, &file).unwrap();
    assert!(reopen(&root, scope, sealed).is_err());
    let link = parent.join("link");
    symlink(&root, &link).unwrap();
    assert!(publish(&link.join("outside"), None, &records).is_err());
    assert!(!root.join("outside").exists());
    assert!(publish(&root.join("../escaped"), None, &records).is_err());
    assert!(!parent.join("escaped").exists());
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(publish(&root, None, &records).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn replica_snapshot_verifies_before_reclaiming_segments() {
    use alephcore::session::continuity::replica::{compact, publish, reopen, Protection};
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("replica");
    let records = replica_fixture::batches(dir.path()).await;
    let scope = &records[0].scope;
    let first = publish(&root, None, &records[..2]).unwrap();
    let next = publish(&root, Some(&first), &records[2..]).unwrap();
    let generation = replica_fixture::generation(&root);
    let manifest = generation.join("manifest.json");
    let mut invalid = next.clone();
    invalid.segments[0].file = "../escape".into();
    fs::write(&manifest, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert!(reopen(&root, scope, Protection::Native).is_err());
    assert!(compact(&root, &invalid, Protection::Native).is_err());
    fs::write(&manifest, serde_json::to_vec(&next).unwrap()).unwrap();
    let old = generation.join(&next.segments[1].file);
    let mut damaged = fs::read(&old).unwrap();
    damaged[4] ^= 1;
    fs::write(&old, &damaged).unwrap();
    assert!(compact(&root, &next, Protection::Native).is_err());
    assert!(next
        .segments
        .iter()
        .all(|s| generation.join(&s.file).exists()));
    damaged[4] ^= 1;
    fs::write(&old, &damaged).unwrap();
    let snapshot = compact(&root, &next, Protection::Native).unwrap();
    assert!(snapshot.segments.is_empty());
    assert_eq!(snapshot.covered, next.covered);
    assert!(generation
        .join(&snapshot.snapshot.as_ref().unwrap().file)
        .is_file());
    assert!(next
        .segments
        .iter()
        .all(|s| !generation.join(&s.file).exists()));
    assert_eq!(
        reopen(&root, scope, Protection::Native).unwrap(),
        (snapshot.clone(), records.clone())
    );
    assert_eq!(publish(&root, Some(&snapshot), &records).unwrap(), snapshot);
    let mut conflict = records[0].clone();
    conflict.payload = alephcore::session::continuity::PublicFact::Retired;
    assert!(publish(&root, Some(&snapshot), &[conflict]).is_err());
    let mut gap = records[3].clone();
    gap.native_id = "6".into();
    gap.at.commit += 1;
    assert!(publish(&root, Some(&snapshot), &[gap]).is_err());
    let mut foreign = records.clone();
    foreign[0].scope.incarnation = uuid::Uuid::new_v4();
    assert!(publish(&root, Some(&snapshot), &foreign).is_err());
    assert_eq!(reopen(&root, scope, Protection::Native).unwrap().1, records);
}

#[cfg(unix)]
#[tokio::test]
async fn replica_preserves_task_revisions_and_source_cuts() {
    use alephcore::session::continuity::{
        replica::{compact, publish, reopen, Protection},
        Position, RecoverySource, Source,
    };
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let root = parent.join("replica");
    let (tasks, scope, _, _) = recovery_task_fixture(&parent).await;
    let start = |source| Position {
        source,
        commit: 0,
        visibility: 0,
    };
    let mut page = event_store(&parent.join("events.sqlite"))
        .read_page(&scope, start(Source::Session), 1)
        .await
        .unwrap();
    let task_page = tasks
        .read_page(&scope, start(Source::Task), 10)
        .await
        .unwrap();
    assert!(task_page
        .windows(2)
        .any(|w| w[0].native_id == w[1].native_id && w[0].at == w[1].at));
    page.extend(task_page);
    let mut repeated = page.clone();
    repeated.extend_from_slice(&page);
    let first = publish(&root, None, &repeated).unwrap();
    assert_eq!(
        first.covered,
        vec![page.first().unwrap().at, page.last().unwrap().at]
    );
    let next = compact(&root, &first, Protection::Native).unwrap();
    assert_eq!(next.snapshot.as_ref().unwrap().ranges.len(), 2);
    assert_eq!(reopen(&root, &scope, Protection::Native).unwrap().1, page);
    let mut gap = page.last().unwrap().clone();
    gap.at.commit += 2;
    assert!(publish(&root, Some(&next), &[gap]).is_err());
    assert_eq!(publish(&root, Some(&next), &page).unwrap(), next);
}

#[cfg(unix)]
#[tokio::test]
async fn replica_corrupt_snapshot_readback_keeps_previous_files() {
    use alephcore::session::continuity::replica::{
        compact_until, publish, reopen, Manifest, Protection,
    };
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("replica");
    let records = replica_fixture::batches(dir.path()).await;
    let first = publish(&root, None, &records).unwrap();
    let generation = replica_fixture::generation(&root);
    let segment = generation.join(&first.segments[0].file);
    let contents = fs::read(&segment).unwrap();
    let result = compact_until(&root, &first, |stage| {
        if stage == "before-readback" {
            let manifest: Manifest =
                serde_json::from_slice(&fs::read(generation.join("manifest.json")).unwrap())
                    .unwrap();
            let snapshot = manifest.snapshot.unwrap();
            assert_ne!(snapshot.file, first.segments[0].file);
            fs::write(generation.join(snapshot.file), b"truncated").unwrap();
        }
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&segment).unwrap(), contents);
    assert!(reopen(&root, &records[0].scope, Protection::Native).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn replica_serializes_publishers_and_isolates_generations() {
    use alephcore::session::continuity::replica::{publish, reopen, Protection};
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let root = parent.join("replica");
    let records = replica_fixture::batches(&parent).await;
    let first = publish(&root, None, &records[..2]).unwrap();
    let ready = std::sync::Barrier::new(2);
    let competing = || {
        ready.wait();
        publish(&root, Some(&first), &records[2..])
    };
    std::thread::scope(|threads| {
        let other = threads.spawn(competing);
        assert_ne!(competing().is_ok(), other.join().unwrap().is_ok());
    });
    let mut fork = records.clone();
    let incarnation = uuid::Uuid::new_v4();
    for record in &mut fork {
        record.scope.incarnation = incarnation;
    }
    publish(&root, None, &fork[..2]).unwrap();
    assert_eq!(
        reopen(&root, &fork[0].scope, Protection::Native).unwrap().1,
        fork[..2]
    );
    assert_eq!(
        reopen(&root, &first.scope, Protection::Native).unwrap().1,
        records
    );
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn replica_retry_rejects_equal_length_corruption_before_advancing() {
    use alephcore::session::continuity::replica::{compact, publish, Protection};
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let records = replica_fixture::batches(&parent).await;
    for snapshot in [false, true] {
        let root = parent.join(format!("replica-{snapshot}"));
        let first = publish(&root, None, &records[..2]).unwrap();
        let previous = if snapshot {
            compact(&root, &first, Protection::Native).unwrap()
        } else {
            first
        };
        let generation = replica_fixture::generation(&root);
        let segment = previous
            .snapshot
            .as_ref()
            .or_else(|| previous.segments.first())
            .unwrap();
        let manifest = generation.join("manifest.json");
        let original = fs::read(&manifest).unwrap();
        let path = generation.join(&segment.file);
        let mut bytes = fs::read(&path).unwrap();
        bytes[4] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert!(
            publish(&root, Some(&previous), &records[2..]).is_err(),
            "corrupt history advanced coverage"
        );
        assert_eq!(fs::read(&manifest).unwrap(), original);
        assert!(publish(&root, Some(&previous), &[]).is_err());
        bytes[4] ^= 1;
        fs::write(&path, bytes).unwrap();
        assert_eq!(
            publish(&root, Some(&previous), &records[2..])
                .unwrap()
                .covered,
            vec![records[3].at]
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn replica_retry_reads_each_32k_segment_once() {
    use alephcore::session::continuity::{
        replica::{publish, publish_until},
        PublicFact,
    };
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let mut records = replica_fixture::batches(&parent).await;
    for record in &mut records {
        let PublicFact::Message { text, .. } = &mut record.payload else {
            panic!("expected message")
        };
        *text = "x".repeat(16 * 1024);
    }
    let root = parent.join("replica");
    let first = publish(&root, None, &records[..2]).unwrap();
    let manifest = publish(&root, Some(&first), &records[2..]).unwrap();
    let bytes: u64 = manifest.segments.iter().map(|s| s.bytes).sum();
    assert!(bytes >= 64 * 1024);
    let reads = std::cell::Cell::new(0);
    let start = Instant::now();
    let retry = publish_until(&root, Some(&manifest), &records[2..], |stage| {
        if stage == "read-segment" {
            reads.set(reads.get() + 1);
        }
        Ok(())
    })
    .unwrap();
    send(json!({"bytes":bytes,"reads":reads.get(),"retry_ns":start.elapsed().as_nanos()}));
    assert_eq!(retry, manifest);
    assert_eq!(reads.get(), manifest.segments.len());
}

#[cfg(unix)]
#[tokio::test]
async fn replica_retry_syncs_previously_renamed_manifest() {
    use alephcore::session::continuity::replica::{publish, publish_until, reopen, Protection};
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let records = replica_fixture::batches(&parent).await;
    let root = parent.join("replica");
    let first = publish(&root, None, &records[..2]).unwrap();
    let fail_sync = |stage: &str| {
        if stage == "before-manifest-sync" {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        Ok(())
    };
    assert!(publish_until(&root, Some(&first), &records[2..], fail_sync).is_err());
    let (visible, replayed) = reopen(&root, &first.scope, Protection::Native).unwrap();
    assert_eq!(replayed, records);
    assert_ne!(visible, first);
    // The rename is observable even though neither sync attempt succeeded.
    assert!(publish_until(&root, Some(&visible), &records[2..], fail_sync).is_err());
    let synced = std::cell::Cell::new(false);
    let retry = publish_until(&root, Some(&visible), &records[2..], |stage| {
        if stage != "read-segment" {
            assert_eq!(stage, "before-manifest-sync");
            synced.set(true);
        }
        Ok(())
    })
    .unwrap();
    assert!(synced.get(), "idempotent retry skipped directory sync");
    assert_eq!(retry, visible);
    assert_eq!(
        reopen(&root, &first.scope, Protection::Native).unwrap(),
        (visible, records)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn replica_retry_recovers_interrupted_protection_initialization() {
    use alephcore::session::continuity::replica::{publish, reopen, Protection};
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let records = replica_fixture::batches(&parent).await;
    let root = parent.join("replica");
    replica_fixture::kill_writer(&root, &records, "mid-policy");
    let generation = replica_fixture::generation(&root);
    assert!(!generation.join("protection.json").exists());
    assert!(!generation.join("manifest.json").exists());
    let partial = generation.join(".protection.tmp");
    assert!(fs::metadata(&partial).unwrap().len() > 0);
    assert!(reopen(&root, &records[0].scope, Protection::Native).is_err());
    publish(&root, None, &records).expect("interrupted policy write must be retryable");
    assert!(!partial.exists());
    assert_eq!(
        reopen(&root, &records[0].scope, Protection::Native)
            .unwrap()
            .1,
        records
    );
}

#[cfg(unix)]
#[tokio::test]
async fn offline_never_bridges_a_gap() {
    use alephcore::session::continuity::{
        inspect::{inspect, RecoveryAccess},
        replica::{publish, Protection},
        Position, RecoverySource, Source,
    };
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("replica");
    let path = dir.path().join("events.sqlite");
    let key = owned_session(&path, "agent", "offline-owner").await;
    let store = event_store(&path);
    for start in 1..=9 {
        store
            .append_batch(&key, start, &[message()], None, Durability::Barrier)
            .await
            .unwrap();
    }
    let (_, scope, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    let start = Position {
        source: Source::Session,
        commit: 0,
        visibility: 0,
    };
    let records = store.read_page(&scope, start, 9).await.unwrap();
    assert_eq!(records.len(), 9);
    let mut manifest = None;
    for record in &records {
        manifest = Some(publish(&root, manifest.as_ref(), std::slice::from_ref(record)).unwrap());
    }
    let manifest = manifest.unwrap();
    let generation = replica_fixture::generation(&root);
    let eighth = generation.join(&manifest.segments[7].file);
    let original = fs::read(&eighth).unwrap();
    let mut corrupt = original.clone();
    let offset = corrupt.windows(5).position(|s| s == b"saved").unwrap();
    corrupt[offset] = b'w';
    fs::write(&eighth, corrupt).unwrap();
    let access =
        RecoveryAccess::for_test(&root, &scope, records[8].at.visibility, Protection::Native);
    let report = inspect(&root, &scope, &access).unwrap();
    let verified_end = report.verified.last().map_or(0, |r| r.at.commit);
    let orphans: Vec<_> = report.orphans.iter().map(|r| r.first.commit).collect();
    let unauthorized = inspect(&root, &scope, &RecoveryAccess::unavailable())
        .unwrap()
        .verified;
    assert_eq!(verified_end, 7);
    assert_eq!(orphans, vec![9]);
    assert!(unauthorized.is_empty());
    assert_eq!(report.gaps, manifest.segments[7].ranges);
    assert_eq!(report.verified, records[..7]);
    fs::write(&eighth, original).unwrap();
    assert_eq!(inspect(&root, &scope, &access).unwrap().verified, records);
    let file = generation.join("manifest.json");
    fs::remove_file(&file).unwrap();
    let candidates = inspect(&root, &scope, &access).unwrap();
    assert!(candidates.verified.is_empty());
    assert_eq!(candidates.orphans.len(), 9);
    assert!(!file.exists());
    let mut unknown = manifest;
    unknown.version += 1;
    fs::write(&file, serde_json::to_vec(&unknown).unwrap()).unwrap();
    assert!(inspect(&root, &scope, &access).unwrap().verified.is_empty());
}

#[cfg(unix)]
#[test]
fn offline_cli_needs_no_gateway_or_model() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap().join("imported-backup");
    for action in ["list", "inspect", "export"] {
        for boot in 1..=2 {
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_aleph-server"))
                .env_clear()
                .env("HOME", dir.path())
                .env("HTTPS_PROXY", "http://127.0.0.1:1")
                .current_dir(dir.path())
                .args(["recovery", action, "--root"])
                .arg(&root)
                .args([
                    "--id",
                    "private-id",
                    "--workspace",
                    "private-workspace",
                    "--keyword",
                    "private-keyword",
                ])
                .output()
                .unwrap();
            assert!(output.status.success(), "{action}: {:?}", output.stderr);
            assert!(output.stderr.is_empty());
            let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(
                result,
                json!({"diagnostics": ["authority_unavailable"], "results": []})
            );
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
            send(
                json!({"cut":action,"boot":boot,"ack":[],"visible":result["results"],"effects":0,"diagnostic":result["diagnostics"][0]}),
            );
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn offline_refuses_stale_imports_links_and_oversize_files() {
    use alephcore::session::continuity::{
        inspect::{inspect, RecoveryAccess},
        replica::{publish, Protection},
    };
    use std::{fs, os::unix::fs::symlink};
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let root = parent.join("replica");
    let records = replica_fixture::batches(&parent).await;
    let scope = &records[0].scope;
    let visibility = records[0].at.visibility;
    let manifest = publish(&root, None, &records).unwrap();
    let access = RecoveryAccess::for_test(&root, scope, visibility, Protection::Native);
    let stale = RecoveryAccess::for_test(&root, scope, visibility + 1, Protection::Native);
    let mut other = scope.clone();
    other.incarnation = uuid::Uuid::new_v4();
    let imported = parent.join("old-backup");
    publish(&imported, None, &records).unwrap();
    for denied in [
        inspect(&root, scope, &stale),
        inspect(&root, &other, &access),
        inspect(&imported, scope, &access),
        inspect(&root, scope, &RecoveryAccess::unavailable()),
    ] {
        let report = denied.unwrap();
        assert_eq!(report.diagnostics, ["authority_unavailable"]);
        assert!(report.verified.is_empty() && report.gaps.is_empty() && report.orphans.is_empty());
    }
    let generation = replica_fixture::generation(&root);
    let file = generation.join("manifest.json");
    let segment = generation.join(&manifest.segments[0].file);
    let outside = parent.join(&manifest.segments[0].file);
    fs::rename(&segment, &outside).unwrap();
    symlink(&outside, &segment).unwrap();
    assert_eq!(
        inspect(&root, scope, &access).unwrap().gaps,
        manifest.segments[0].ranges
    );
    let mut traversal = manifest.clone();
    traversal.segments[0].file = format!("../../{}", manifest.segments[0].file);
    fs::write(&file, serde_json::to_vec(&traversal).unwrap()).unwrap();
    assert!(inspect(&root, scope, &access).unwrap().verified.is_empty());
    fs::remove_file(&segment).unwrap();
    fs::rename(&outside, &segment).unwrap();
    let mut padded = serde_json::to_vec(&manifest).unwrap();
    padded.resize(17 * 1024 * 1024, b' ');
    fs::write(&file, padded).unwrap();
    assert!(inspect(&root, scope, &access).unwrap().verified.is_empty());
    fs::write(&file, serde_json::to_vec(&manifest).unwrap()).unwrap();
    assert_eq!(inspect(&root, scope, &access).unwrap().verified, records);
}

#[cfg(unix)]
#[tokio::test]
async fn offline_filters_verified_evidence_and_unlocks_protected_snapshots() {
    use alephcore::secrets::crypto::SecretsCrypto;
    use alephcore::session::continuity::{
        inspect::{inspect, query, Action, Filter, RecoveryAccess},
        replica::{compact, publish_with_protection, Protection},
    };
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let root = parent.join("replica");
    let records = replica_fixture::batches(&parent).await;
    let scope = &records[0].scope;
    let key = SecretsCrypto::new("isolated-offline-key");
    let protection = Protection::Encrypted(&key);
    let manifest = publish_with_protection(&root, None, &records, protection).unwrap();
    compact(&root, &manifest, protection).unwrap();
    let access = RecoveryAccess::for_test(&root, scope, records[0].at.visibility, protection);
    let id = scope.session.to_key_string();
    let filter = Filter {
        id: Some(&id),
        workspace: Some(&scope.workspace),
        keyword: Some("SAVED"),
    };
    for mismatch in [
        Filter {
            id: Some(&id[..id.len() - 1]),
            ..filter
        },
        Filter {
            workspace: Some("wrong"),
            ..filter
        },
        Filter {
            keyword: Some("not-present"),
            ..filter
        },
    ] {
        assert_eq!(
            query(&root, &access, Action::List, mismatch).unwrap()["results"],
            json!([])
        );
    }
    let list = query(&root, &access, Action::List, filter).unwrap();
    assert_eq!(list["results"][0]["id"], id);
    assert!(!list.to_string().contains("saved"));
    let summary = query(&root, &access, Action::Inspect, filter).unwrap();
    assert_eq!(
        summary["results"][0]["verified_end"],
        json!([records[3].at])
    );
    let export = query(&root, &access, Action::Export, filter).unwrap();
    assert_eq!(
        export["results"][0]["verified"][0]["payload"]["text"],
        "saved"
    );
    assert!(export["results"][0]["verified"][0].get("scope").is_none());
    let locked =
        RecoveryAccess::for_test(&root, scope, records[0].at.visibility, Protection::Native);
    assert!(inspect(&root, scope, &locked).unwrap().verified.is_empty());
    std::fs::remove_file(replica_fixture::generation(&root).join("manifest.json")).unwrap();
    let candidate = inspect(&root, scope, &access).unwrap();
    assert_eq!(candidate.orphans.len(), 1);
    assert!(candidate.verified.is_empty());
    assert_eq!(
        query(&root, &access, Action::Export, filter).unwrap()["results"],
        json!([])
    );
}

#[cfg(unix)]
#[tokio::test]
async fn offline_limits_preserve_readable_segments_when_snapshot_would_overflow() {
    use alephcore::secrets::crypto::SecretsCrypto;
    use alephcore::session::continuity::{
        inspect::{inspect, RecoveryAccess},
        replica::{compact, publish_with_protection, reopen, with_test_limits, Protection},
        PublicFact,
    };
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let mut records = replica_fixture::batches(&parent).await;
    for record in &mut records {
        let PublicFact::Message { text, .. } = &mut record.payload else {
            panic!()
        };
        *text = "x".repeat(4096);
    }
    let scope = &records[0].scope;
    let key = SecretsCrypto::new("isolated-limit-key");
    for (name, protection, cap) in [
        ("native", Protection::Native, 13 * 1024),
        ("encrypted", Protection::Encrypted(&key), 25 * 1024),
    ] {
        let root = parent.join(name);
        let access = RecoveryAccess::for_test(&root, scope, records[0].at.visibility, protection);
        let previous = with_test_limits(cap, u64::MAX, u64::MAX, || {
            let first = publish_with_protection(&root, None, &records[..2], protection).unwrap();
            let previous =
                publish_with_protection(&root, Some(&first), &records[2..], protection).unwrap();
            let generation = replica_fixture::generation(&root);
            let manifest_path = generation.join("manifest.json");
            let original = fs::read(&manifest_path).unwrap();
            assert_eq!(inspect(&root, scope, &access).unwrap().verified, records);
            assert!(
                compact(&root, &previous, protection).is_err(),
                "{name} snapshot exceeded its encoded file cap"
            );
            assert_eq!(fs::read(&manifest_path).unwrap(), original);
            assert_eq!(fs::read_dir(&generation).unwrap().count(), 4);
            assert_eq!(
                reopen(&root, scope, protection).unwrap(),
                (previous.clone(), records.clone())
            );
            assert_eq!(inspect(&root, scope, &access).unwrap().verified, records);
            previous
        });
        let snapshot = compact(&root, &previous, protection).unwrap();
        assert!(snapshot.snapshot.unwrap().bytes > cap);
        with_test_limits(cap, u64::MAX, u64::MAX, || {
            let report = inspect(&root, scope, &access).unwrap();
            assert_eq!(report.diagnostics, ["replica_limit_exceeded"]);
            assert!(report.verified.is_empty() && report.gaps.is_empty());
        });
    }
}

#[cfg(unix)]
#[tokio::test]
async fn offline_limits_apply_to_encoded_manifest_and_total_before_publish() {
    use alephcore::session::continuity::{
        inspect::{inspect, RecoveryAccess},
        replica::{publish, with_test_limits, Protection},
    };
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let records = replica_fixture::batches(&parent).await;
    let scope = &records[0].scope;
    let baseline = parent.join("baseline");
    let first = publish(&baseline, None, &records[..2]).unwrap();
    let second = publish(&baseline, Some(&first), &records[2..]).unwrap();
    let generation = replica_fixture::generation(&baseline);
    let manifest = fs::metadata(generation.join("manifest.json"))
        .unwrap()
        .len();
    let policy = fs::metadata(generation.join("protection.json"))
        .unwrap()
        .len();
    let segment = second.segments.iter().map(|s| s.bytes).max().unwrap();
    let total = policy + manifest + second.segments.iter().map(|s| s.bytes).sum::<u64>();
    let access = RecoveryAccess::for_test(
        &baseline,
        scope,
        records[0].at.visibility,
        Protection::Native,
    );
    for (name, manifest_cap, total_cap) in [
        ("manifest", manifest - 1, total),
        ("total", manifest, total - 1),
    ] {
        with_test_limits(segment, manifest_cap, total_cap, || {
            let root = parent.join(name);
            let first = publish(&root, None, &records[..2]).unwrap();
            assert!(
                publish(&root, Some(&first), &records[2..]).is_err(),
                "{name} exceeded by one byte"
            );
            let generation = replica_fixture::generation(&root);
            assert_eq!(fs::read_dir(&generation).unwrap().count(), 3);
            let allowed = RecoveryAccess::for_test(
                &root,
                scope,
                records[0].at.visibility,
                Protection::Native,
            );
            assert_eq!(
                inspect(&root, scope, &allowed).unwrap().verified,
                records[..2]
            );
            let report = inspect(&baseline, scope, &access).unwrap();
            assert_eq!(report.diagnostics, ["replica_limit_exceeded"]);
            assert!(report.gaps.is_empty());
        });
    }
    with_test_limits(segment, manifest, total, || {
        let root = parent.join("exact");
        let first = publish(&root, None, &records[..2]).unwrap();
        publish(&root, Some(&first), &records[2..]).unwrap();
        let allowed =
            RecoveryAccess::for_test(&root, scope, records[0].at.visibility, Protection::Native);
        assert_eq!(inspect(&root, scope, &allowed).unwrap().verified, records);
    });
}

#[cfg(unix)]
mod revocation_fixture {
    use super::*;
    use alephcore::gateway::security::{store::OWNER_USER_ID, SecurityStore, SharedTokenManager};
    use alephcore::secrets::crypto::SecretsCrypto;
    use alephcore::session::continuity::{Position, RecoveryRecord, RecoverySource, Source};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    pub fn setup(home: &Path) -> (PathBuf, PathBuf, SecretsCrypto) {
        let data = home.join("data");
        std::fs::create_dir(&data).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        let security = SecurityStore::open(data.join("security.db")).unwrap();
        security.ensure_bootstrap_owner().unwrap();
        let tokens =
            SharedTokenManager::new(std::sync::Arc::new(security), data.join("test.vault"));
        let key = SecretsCrypto::new(tokens.generate_token().unwrap());
        (data.join("sessions.db"), data.join("recovery"), key)
    }

    pub async fn session(path: &Path, name: &str, text: &str) -> Vec<RecoveryRecord> {
        session_with_parent(path, name, text, None).await
    }

    pub async fn session_with_parent(
        path: &Path,
        name: &str,
        text: &str,
        parent: Option<String>,
    ) -> Vec<RecoveryRecord> {
        let key = owned_session(path, name, OWNER_USER_ID).await;
        let store = event_store(path);
        let mut entry = message();
        let SessionEvent::UserMessage { content, .. } = &mut entry.0 else {
            unreachable!()
        };
        content.text = text.to_owned();
        let mut entries = Vec::new();
        if let Some(parent_session_id) = parent {
            let at = entry.1;
            entries.push((
                SessionEvent::SessionForked {
                    parent_session_id,
                    at,
                },
                at,
            ));
        }
        entries.push(entry);
        store
            .append_batch(&key, 1, &entries, None, Durability::Barrier)
            .await
            .unwrap();
        let (_, scope, _) = store
            .continuity_page(None, 100)
            .await
            .unwrap()
            .into_iter()
            .find(|(_, s, _)| s.session == key)
            .unwrap();
        alephcore::session::continuity::revocation::register_local(
            &mut open_sqlite_safe(path).unwrap(),
            &scope,
        )
        .unwrap();
        store
            .read_page(
                &scope,
                Position {
                    source: Source::Session,
                    commit: 0,
                    visibility: 0,
                },
                10,
            )
            .await
            .unwrap()
    }

    pub fn repeat_inspection(root: &Path) {
        let first = cli(root, "inspect", &[]);
        assert!(!first["results"].as_array().unwrap().is_empty());
        assert_eq!(first, cli(root, "inspect", &[]));
    }

    pub fn cli(root: &Path, action: &str, args: &[&str]) -> serde_json::Value {
        let home = root.parent().unwrap().parent().unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_aleph-server"))
            .env_clear()
            .env("HOME", home)
            .env("ALEPH_HOME", home)
            .current_dir(home)
            .args(["recovery", action, "--root"])
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        assert!(output.stderr.is_empty());
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_writer_cannot_resurrect_parent() {
    use alephcore::session::continuity::{replica::*, PublicFact};
    use revocation_fixture::*;
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
    let parent = session(&path, "parent", "parent-only-needle").await;
    let scope = &parent[0].scope;
    let PublicFact::Message { text: copied, .. } = &parent[0].payload else {
        panic!()
    };
    let id = scope.session.to_key_string();
    let fork = session_with_parent(&path, "fork", copied, Some(id.clone())).await;
    let fork_id = fork[0].scope.session.to_key_string();
    let protection = Protection::Encrypted(&key);
    let old = publish_with_protection(&root, None, &parent, protection).unwrap();
    publish_with_protection(&root, None, &fork, protection).unwrap();
    let store = event_store(&path);
    let fork_export = || cli(&root, "export", &["--id", &fork_id]);
    let reference = "/results/0/verified/0/payload/parent";
    assert_eq!(fork_export().pointer(reference), Some(&json!(id)));
    let fts_hits = || {
        open_sqlite_safe(&path).unwrap().query_row("SELECT COUNT(*) FROM session_events_fts WHERE session_id=?1 AND session_events_fts MATCH 'needle'", [serde_json::to_string(&scope.session).unwrap()], |r|r.get::<_,i64>(0)).unwrap()
    };
    assert_eq!(fts_hits(), 1);
    let (release, blocked) = std::sync::mpsc::sync_channel(0);
    let late_publish = std::thread::scope(|threads| {
        let writer = threads.spawn(|| {
            let blocked = blocked;
            blocked.recv().unwrap();
            publish_with_protection(&root, Some(&old), &parent, protection)
        });
        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                assert_eq!(store.retire_from(&scope.session, 1).await.unwrap(), 1);
                store
                    .append_batch(&scope.session, 2, &[message()], None, Durability::Barrier)
                    .await
                    .unwrap();
            })
        });
        release.send(()).unwrap();
        writer.join().unwrap()
    });
    let old_read = reopen(&root, scope, protection);
    assert!(old_read.is_err() && late_publish.is_err());
    assert!(publish_with_protection(&root, None, &parent, protection).is_err());
    let (_, saved) = reopen(&root, &fork[0].scope, protection).unwrap();
    let PublicFact::Message {
        text: fork_text, ..
    } = &saved[1].payload
    else {
        panic!()
    };
    assert_eq!(fork_text, copied);
    let (_, reused, _) = store
        .continuity_page(None, 10)
        .await
        .unwrap()
        .into_iter()
        .find(|(_, s, _)| s.session == scope.session)
        .unwrap();
    assert_ne!(reused.incarnation, scope.incarnation);
    alephcore::session::continuity::revocation::register_local(
        &mut open_sqlite_safe(&path).unwrap(),
        &reused,
    )
    .unwrap();
    let export = fork_export();
    assert!(export.to_string().contains(copied));
    let dynamic_ref = export.pointer(reference);
    assert!(dynamic_ref.is_none());
    assert_eq!(fts_hits(), 0);
    let hits = cli(&root, "list", &["--id", &id, "--keyword", copied]);
    assert_eq!(hits["results"], json!([]));
}

#[cfg(unix)]
#[tokio::test]
async fn offline_local_owner_reads_only_current_evidence() {
    use alephcore::session::continuity::replica::*;
    use revocation_fixture::*;
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
    let parent = session(&path, "local", "revoked-secret-text").await;
    let scope = &parent[0].scope;
    let store = event_store(&path);
    store
        .append_batch(&scope.session, 2, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &parent, protection).unwrap();
    let evidence = cli(&root, "export", &["--keyword", "revoked-secret-text"]);
    assert!(evidence["results"][0]["verified"].is_array(), "{evidence}");
    assert!(store.retire_record(&scope.session, 1).await.unwrap());
    let current = cli(&root, "export", &[]);
    assert!(current.to_string().contains("saved"), "{current}");
    assert!(!current.to_string().contains("revoked-secret-text"));
    assert!(publish_with_protection(&root, None, &parent, protection).is_err());
    let security = open_sqlite_safe(&path.with_file_name("security.db")).unwrap();
    security
        .execute_batch("UPDATE users SET status='deactivated'")
        .unwrap();
    let denied = json!({"diagnostics":["authority_unavailable"], "results":[]});
    assert_eq!(cli(&root, "export", &[]), denied);
    security
        .execute_batch("UPDATE users SET status='active'")
        .unwrap();
    assert_eq!(cli(&root, "inspect", &[]), denied);
}

#[cfg(unix)]
#[tokio::test]
async fn metadata_removal_cannot_bypass_replica_cleanup() {
    use alephcore::gateway::{SessionManager, SessionManagerConfig};
    use alephcore::session::continuity::replica::*;
    use revocation_fixture::*;
    for op in ["delete", "reset", "expire"] {
        let dir = tempfile::tempdir().unwrap();
        let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
        let records = session(&path, op, "remove-me").await;
        let scope = &records[0].scope;
        let protection = Protection::Encrypted(&key);
        let manifest = publish_with_protection(&root, None, &records, protection).unwrap();
        let generation = replica_fixture::generation(&root);
        let segment = generation.join(&manifest.segments[0].file);
        let pending = generation.join(".interrupted.tmp");
        std::fs::write(&pending, b"pending").unwrap();
        let manager = SessionManager::new(SessionManagerConfig {
            db_path: path.clone(),
            max_messages: 100,
            compaction_keep: 10,
            auto_reset_hour: None,
            session_expiry_secs: 1,
        })
        .unwrap();
        match op {
            "delete" => assert!(manager.delete_session(&scope.session).await.unwrap()),
            "reset" => {
                manager.reset_session(&scope.session).await.unwrap();
            }
            _ => {
                open_sqlite_safe(&path).unwrap().execute_batch("UPDATE sessions SET session_type='ephemeral', created_at=0, last_active_at=0").unwrap();
                assert_eq!(manager.cleanup_expired().await.unwrap(), 1);
            }
        }
        assert!(!segment.exists() && !pending.exists(), "{op}");
        assert!(reopen(&root, scope, protection).is_err());
        assert!(event_store(&path)
            .continuity_page(None, 1)
            .await
            .unwrap()
            .is_empty());
    }
}

#[cfg(unix)]
#[path = "work_continuity/fault_worker.rs"]
mod fault_worker;

#[cfg(unix)]
#[tokio::test]
#[ignore]
async fn invalidation_crash_worker() {
    let path = PathBuf::from(env::var_os("CONTINUITY_DB").unwrap());
    let store = event_store(&path);
    let (_, scope, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    store.retire_record(&scope.session, 1).await.unwrap();
    panic!("missed invalidation checkpoint");
}

#[cfg(unix)]
#[tokio::test]
async fn invalidation_restarts_at_each_durable_boundary() {
    use alephcore::session::continuity::{replica::*, revocation::reconcile, PublicFact};
    use revocation_fixture::*;
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    for stage in ["denied", "intent", "commit", "clean", "rebuilt", "released"] {
        let dir = tempfile::tempdir().unwrap();
        let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
        let records = session(&path, "crash", "stale").await;
        let scope = &records[0].scope;
        let protection = Protection::Encrypted(&key);
        publish_with_protection(&root, None, &records, protection).unwrap();
        let mut child = fault_worker::command("invalidation_crash_worker")
            .env("CONTINUITY_DB", &path)
            .env("ALEPH_TEST_INVALIDATION_CUT", stage)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(
            output.any(|line| line.unwrap() == format!("INVALIDATION {stage}")),
            "{stage}"
        );
        child.kill().unwrap();
        assert!(!child.wait().unwrap().success());
        if stage != "released" {
            assert!(reopen(&root, scope, protection).is_err(), "{stage}");
        }
        verify_two_restarts(&path, stage, &[records[0].at.commit]);
        let mut conn = open_sqlite_safe(&path).unwrap();
        reconcile(&mut conn, scope).unwrap();
        reconcile(&mut conn, scope).unwrap();
        let (_, rebuilt) = reopen(&root, scope, protection).unwrap();
        repeat_inspection(&root);
        assert_eq!(
            rebuilt
                .iter()
                .any(|r| matches!(&r.payload,PublicFact::Message{text,..} if text=="stale")),
            matches!(stage, "intent" | "denied"),
            "{stage}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn offline_damage_requires_matching_independent_authority() {
    use alephcore::session::continuity::replica::*;
    use revocation_fixture::*;
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
    let records = session(&path, "damage", "rescued").await;
    let scope = &records[0].scope;
    assert!(publish(&root, None, &records).is_err());
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let generation = replica_fixture::generation(&root);
    let authority = path
        .with_file_name("recovery-authority")
        .join(generation.file_name().unwrap());
    let sealed = std::fs::read(&authority).unwrap();
    let denied = json!({"diagnostics":["authority_unavailable"],"results":[]});
    std::fs::write(&authority, b"broken").unwrap();
    assert_eq!(cli(&root, "export", &[]), denied);
    assert!(event_store(&path)
        .retire_from(&scope.session, 1)
        .await
        .is_err());
    std::fs::write(&authority, &sealed).unwrap();
    std::fs::write(&path, b"damaged primary").unwrap();
    assert!(cli(&root, "export", &[]).to_string().contains("rescued"));
    std::fs::remove_file(generation.join(".visibility")).unwrap();
    assert_eq!(cli(&root, "export", &[]), denied);
}

#[cfg(unix)]
#[tokio::test]
async fn recovery_rewind_retries_cleanup_without_releasing_an_old_snapshot() {
    use alephcore::session::continuity::{replica::*, revocation::reconcile, PublicFact};
    use alephcore::session::events::Retire;
    use revocation_fixture::*;
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
    let records = session(&path, "rewind", "retained").await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    let manifest = publish_with_protection(&root, None, &records, protection).unwrap();
    let old = compact(&root, &manifest, protection).unwrap();
    let generation = replica_fixture::generation(&root);
    let snapshot = generation.join(&old.snapshot.as_ref().unwrap().file);
    let store = event_store(&path);
    store
        .append_batch(&scope.session, 2, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let obstruction = generation.join("index");
    std::fs::create_dir(&obstruction).unwrap();
    assert!(store
        .append_batch(
            &scope.session,
            3,
            &[message()],
            Some(Retire::From(2)),
            Durability::Barrier
        )
        .await
        .is_err());
    assert!(store.is_retired(&scope.session, 2).await.unwrap());
    assert!(reopen(&root, scope, protection).is_err());
    assert!(compact(&root, &old, protection).is_err());
    std::fs::remove_dir(&obstruction).unwrap();
    reconcile(&mut open_sqlite_safe(&path).unwrap(), scope).unwrap();
    let (_, current) = reopen(&root, scope, protection).unwrap();
    assert!(!snapshot.exists());
    assert!(current.iter().all(|r| r.at.visibility == 1));
    assert!(current
        .iter()
        .any(|r| matches!(&r.payload,PublicFact::Message{text,..} if text=="retained")));
    assert!(current
        .iter()
        .any(|r| r.native_id == "2" && r.payload == PublicFact::Retired));
    assert!(publish_with_protection(&root, Some(&old), &records, protection).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn recovery_full_reset_retries_failed_cleanup_after_closing_the_incarnation() {
    use alephcore::session::continuity::replica::*;
    use revocation_fixture::*;
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
    let records = session(&path, "retry", "closed").await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let generation = replica_fixture::generation(&root);
    let obstruction = generation.join("obstruction");
    std::fs::create_dir(&obstruction).unwrap();
    let store = event_store(&path);
    assert!(store.retire_from(&scope.session, 1).await.is_err());
    assert!(store.continuity_page(None, 1).await.unwrap().is_empty());
    assert!(reopen(&root, scope, protection).is_err());
    std::fs::remove_dir(&obstruction).unwrap();
    assert_eq!(store.retire_from(&scope.session, 1).await.unwrap(), 0);
    assert_eq!(std::fs::read_dir(generation).unwrap().count(), 0);
    assert_eq!(
        std::fs::read_dir(path.with_file_name("recovery-authority"))
            .unwrap()
            .count(),
        0
    );
    assert!(publish_with_protection(&root, None, &records, protection).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn retirement_observes_registration_on_another_connection() {
    use alephcore::gateway::security::store::OWNER_USER_ID;
    use alephcore::session::continuity::{
        replica::*, revocation::register_local, Position, RecoverySource, Source,
    };
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization, TransactionOperation};
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
    let id = owned_session(&path, "first-registration", OWNER_USER_ID).await;
    let writer = event_store(&path);
    writer
        .append_batch(&id, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let (_, scope, _) = writer
        .continuity_page(None, 1)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let records = writer
        .read_page(
            &scope,
            Position {
                source: Source::Session,
                commit: 0,
                visibility: 0,
            },
            10,
        )
        .await
        .unwrap();
    let conn = open_sqlite_safe(&path).unwrap();
    let mut registration = Some((open_sqlite_safe(&path).unwrap(), root.clone(), key.clone()));
    // Publish after the durability query but before BEGIN takes the writer lock.
    let (send, done) = std::sync::mpsc::channel();
    conn.authorizer(Some(move |context: AuthContext<'_>| {
        if matches!(
            context.action,
            AuthAction::Transaction {
                operation: TransactionOperation::Begin
            }
        ) {
            if let Some((mut other, root, key)) = registration.take() {
                let result = register_local(&mut other, &records[0].scope).and_then(|_| {
                    publish_with_protection(&root, None, &records, Protection::Encrypted(&key))
                        .map(|_| ())
                });
                let _ = send.send(result);
            }
        }
        Authorization::Allow
    }))
    .unwrap();
    let store = SqliteEventStore::new(conn);
    let retired = store.retire_from(&scope.session, 1).await;
    done.try_recv().unwrap().unwrap();
    let protection = Protection::Encrypted(&key);
    assert_eq!(retired.unwrap(), 1);
    assert_eq!(store.retire_from(&scope.session, 1).await.unwrap(), 0);
    assert!(event_store(&path)
        .load_all_events(&scope.session)
        .await
        .unwrap()
        .is_empty());
    assert!(reopen(&root, &scope, protection).is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn missing_replica_registration_cannot_skip_invalidation() {
    use alephcore::session::continuity::replica::*;
    use revocation_fixture::*;
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
    let records = session(&path, "missing", "orphan").await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let conn = open_sqlite_safe(&path).unwrap();
    conn.execute("DELETE FROM session_recovery_bindings", [])
        .unwrap();
    let store = event_store(&path);
    assert!(store.retire_from(&scope.session, 1).await.is_err());
    assert!(reopen(&root, scope, protection).is_err());
    conn.execute_batch("DROP TABLE session_recovery_bindings")
        .unwrap();
    assert!(store.retire_from(&scope.session, 1).await.is_err());
    assert_eq!(
        store.load_all_events(&scope.session).await.unwrap().len(),
        1
    );
}

#[cfg(unix)]
#[tokio::test]
async fn actor_never_replays_a_committed_retirement_after_cleanup_failure() {
    use alephcore::session::{
        continuity::{replica::*, revocation::reconcile},
        events::Retire,
        InProcessActorSessionService, SessionService,
    };
    use revocation_fixture::*;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
    let records = session(&path, "actor", "before").await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let conn = open_sqlite_safe(&path).unwrap();
    // Refuse exactly one head lookup after COMMIT. A retry would now succeed.
    let state = Arc::new(AtomicUsize::new(0));
    let commit = state.clone();
    conn.commit_hook(Some(move || {
        let _ = commit.compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst);
        false
    }))
    .unwrap();
    let read = state.clone();
    conn.authorizer(Some(move |context: AuthContext<'_>| {
        if matches!(
            context.action,
            AuthAction::Read {
                table_name: "session_continuity_scopes",
                ..
            }
        ) && read
            .compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            Authorization::Deny
        } else {
            Authorization::Allow
        }
    }))
    .unwrap();
    let store = Arc::new(SqliteEventStore::new(conn));
    let actor = InProcessActorSessionService::new(store.clone());
    let mut notices = actor.subscribe(&scope.session).await.unwrap();
    let result = actor
        .emit_batch(&scope.session, vec![message().0], Some(Retire::From(1)))
        .await;
    assert_eq!(state.load(Ordering::SeqCst), 2);
    assert_eq!(
        store.load_head_seq(&scope.session).await.unwrap(),
        2,
        "{result:?}"
    );
    assert!(matches!(
        result,
        Err(alephcore::session::SessionError::RetirementCommitted(_))
    ));
    assert!(notices.try_recv().is_err());
    assert!(!store.is_retired(&scope.session, 2).await.unwrap());
    assert!(reopen(&root, scope, protection).is_err());
    reconcile(&mut open_sqlite_safe(&path).unwrap(), scope).unwrap();
    assert_eq!(
        actor
            .emit_batch(&scope.session, vec![message().0], None)
            .await
            .unwrap(),
        vec![3]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn full_delete_supersedes_an_overlimit_partial_rebuild() {
    use alephcore::session::continuity::replica::*;
    use revocation_fixture::*;
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
    let records = session(&path, "limited", "before").await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let store = event_store(&path);
    store
        .append_batch(&scope.session, 2, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    with_test_limits(1, u64::MAX, u64::MAX, || {
        futures::executor::block_on(async {
            let error = store.retire_record(&scope.session, 1).await.unwrap_err();
            assert!(
                error.to_string().contains("replica_limit_exceeded"),
                "{error}"
            );
            assert!(store.is_retired(&scope.session, 1).await.unwrap());
            assert!(reopen(&root, scope, protection).is_err());
            assert_eq!(store.retire_from(&scope.session, 1).await.unwrap(), 1);
        })
    });
    assert!(store.continuity_page(None, 1).await.unwrap().is_empty());
    assert!(reopen(&root, scope, protection).is_err());
    assert!(publish_with_protection(&root, None, &records, protection).is_err());
    assert_eq!(
        std::fs::read_dir(replica_fixture::generation(&root))
            .unwrap()
            .count(),
        0
    );
}

#[cfg(unix)]
#[tokio::test]
async fn corrupt_incarnation_cannot_leave_a_rescuable_deleted_replica() {
    use alephcore::session::continuity::replica::*;
    use revocation_fixture::*;
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
    let records = session(&path, "corrupt", "orphaned").await;
    let scope = &records[0].scope;
    publish_with_protection(&root, None, &records, Protection::Encrypted(&key)).unwrap();
    open_sqlite_safe(&path)
        .unwrap()
        .execute(
            "UPDATE session_continuity_scopes SET incarnation=?1",
            [uuid::Uuid::new_v4().to_string()],
        )
        .unwrap();
    let result = event_store(&path).retire_from(&scope.session, 1).await;
    std::fs::write(&path, b"damaged primary").unwrap();
    let evidence = cli(&root, "export", &[]);
    assert!(!evidence.to_string().contains("orphaned"), "{result:?}");
    assert!(result.is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn bound_retirements_commit_at_full_durability() {
    use alephcore::gateway::{SessionManager, SessionManagerConfig};
    use revocation_fixture::*;
    let mut levels = Vec::new();
    for op in ["record", "delete", "reset", "expire"] {
        let dir = tempfile::tempdir().unwrap();
        let (path, _, _) = setup(&dir.path().canonicalize().unwrap());
        let records = session(&path, op, "erase").await;
        let id = &records[0].scope.session;
        let manager = SessionManager::new(SessionManagerConfig {
            db_path: path.clone(),
            max_messages: 100,
            compaction_keep: 10,
            auto_reset_hour: None,
            session_expiry_secs: 1,
        })
        .unwrap();
        let conn = open_sqlite_safe(&path).unwrap();
        conn.execute_batch("CREATE TABLE observed(level,flush);
            CREATE TRIGGER sample_retirement AFTER UPDATE OF retired_at ON session_events BEGIN
            INSERT INTO observed SELECT synchronous,fullfsync FROM pragma_synchronous,pragma_fullfsync;
            END;").unwrap();
        match op {
            "record" => assert!(event_store(&path).retire_record(id, 1).await.unwrap()),
            "delete" => assert!(manager.delete_session(id).await.unwrap()),
            "reset" => {
                manager.reset_session(id).await.unwrap();
            }
            _ => {
                conn.execute_batch(
                    "UPDATE sessions SET session_type='ephemeral',created_at=0,last_active_at=0",
                )
                .unwrap();
                assert_eq!(manager.cleanup_expired().await.unwrap(), 1);
            }
        }
        let (level, flush): (i64, i64) = conn
            .query_row("SELECT level,flush FROM observed", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        levels.push((op, level, flush));
    }
    assert!(
        levels
            .iter()
            .all(|&(_, level, flush)| level >= 2 && (!cfg!(target_os = "macos") || flush == 1)),
        "{levels:?}"
    );
}

#[cfg(unix)]
#[test]
fn committed_retirements_clean_raw_owners_and_cache() {
    let home = tempfile::tempdir().unwrap();
    let output = std::process::Command::new(env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "raw_retirement_worker",
            "--nocapture",
        ])
        .env("ALEPH_HOME", home.path())
        .env("HOME", home.path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "isolates the process-wide tool result store"]
async fn raw_retirement_worker() {
    use alephcore::{
        gateway::{SessionManager, SessionManagerConfig},
        session::{
            continuity::{replica::*, revocation::reconcile},
            events::{Retire, ToolOutput, ToolOutputMetadata, ToolResultSource},
        },
        tools::result_store::{set_global_tool_result_store, ToolResultStore},
    };
    use revocation_fixture::*;
    let tmp = tempfile::tempdir().unwrap();
    let cache = std::sync::Arc::new(ToolResultStore::with_dir_for_tests(
        tmp.path().canonicalize().unwrap().join("cache"),
    ));
    set_global_tool_result_store(cache.clone());
    let mut leaked = Vec::new();
    for op in ["delete", "expire", "reset", "rewind", "full", "cache"] {
        let dir = tempfile::tempdir().unwrap();
        let (path, root, key) = setup(&dir.path().canonicalize().unwrap());
        let records = session(&path, op, "before").await;
        let scope = &records[0].scope;
        let id = &scope.session;
        let protection = Protection::Encrypted(&key);
        publish_with_protection(&root, None, &records, protection).unwrap();
        let blobs = ToolResultStore::for_session(&cache, id.to_key_string());
        let shared = blobs.archive_raw("first", "read", "shared body").unwrap();
        let exclusive = blobs
            .archive_raw("second", "read", "exclusive body")
            .unwrap();
        let peer = ToolResultStore::for_session(&cache, format!("{op}-peer"));
        let independent = peer.archive_raw("first", "read", "shared body").unwrap();
        let at = now_ms();
        let result = |call: &str, source, linked_sources| {
            (
                SessionEvent::ToolResult {
                    turn_id: uuid::Uuid::new_v4(),
                    call_id: call.into(),
                    output: ToolOutput {
                        value: json!("body"),
                        metadata: ToolOutputMetadata {
                            source: Some(ToolResultSource::Archived(source)),
                            linked_sources,
                            ..Default::default()
                        },
                    },
                    at,
                },
                at,
            )
        };
        let store = event_store(&path);
        store
            .append_batch(
                id,
                2,
                &[
                    result("first", shared.clone(), vec![]),
                    result("second", exclusive.clone(), vec![shared.clone()]),
                ],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        blobs.persist("second", "read", "exclusive body").unwrap();
        let cached = blobs.blob_path("second", "read");
        assert!(cached.exists());
        let manager = SessionManager::new(SessionManagerConfig {
            db_path: path.clone(),
            max_messages: 100,
            compaction_keep: 10,
            auto_reset_hour: None,
            session_expiry_secs: 1,
        })
        .unwrap();
        match op {
            "delete" => assert!(manager.delete_session(id).await.unwrap()),
            "expire" => {
                open_sqlite_safe(&path).unwrap().execute_batch("UPDATE sessions SET session_type='ephemeral', created_at=0,last_active_at=0").unwrap();
                assert_eq!(manager.cleanup_expired().await.unwrap(), 1);
            }
            "reset" => {
                manager.reset_session(id).await.unwrap();
            }
            "cache" => {
                // Force a real unlink failure at the cache path, then restore
                // the original file and retry cleanup without replaying the edit.
                let moved = cached.with_extension("saved");
                std::fs::rename(&cached, &moved).unwrap();
                std::fs::create_dir(&cached).unwrap();
                assert!(matches!(
                    store.retire_record(id, 3).await,
                    Err(alephcore::session::SessionError::RetirementCommitted(_))
                ));
                assert!(store.is_retired(id, 3).await.unwrap());
                assert!(reopen(&root, scope, protection).is_err());
                std::fs::remove_dir(&cached).unwrap();
                std::fs::rename(moved, &cached).unwrap();
                reconcile(&mut open_sqlite_safe(&path).unwrap(), scope).unwrap();
                assert!(reopen(&root, scope, protection).is_ok());
            }
            _ => {
                let obstacle = replica_fixture::generation(&root).join("blocked");
                std::fs::create_dir(&obstacle).unwrap();
                if op == "rewind" {
                    store
                        .append_batch(
                            id,
                            4,
                            &[message()],
                            Some(Retire::From(3)),
                            Durability::Barrier,
                        )
                        .await
                        .unwrap_err();
                } else {
                    store.retire_from(id, 1).await.unwrap_err();
                }
                assert!(reopen(&root, scope, protection).is_err());
                std::fs::remove_dir(obstacle).unwrap();
                reconcile(&mut open_sqlite_safe(&path).unwrap(), scope).unwrap();
            }
        }
        assert_eq!(peer.read_raw(&independent).unwrap(), "shared body");
        if cached.exists()
            || blobs.read_raw(&exclusive).is_ok()
            || blobs.read_raw(&shared).is_ok() != matches!(op, "rewind" | "cache")
        {
            leaked.push(op);
        }
    }
    assert!(leaked.is_empty(), "{leaked:?}");
}

#[cfg(unix)]
fn restart_artifact_cleanup(case: &str, stages: &[&str]) {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let command = |stage: &str| {
        let mut cmd = fault_worker::command("artifact_cleanup_worker");
        cmd.env("HOME", &home)
            .env("ALEPH_HOME", &home)
            .env("ARTIFACT_STAGE", stage)
            .env("ARTIFACT_CASE", case);
        cmd
    };
    if case == "corrupt" {
        assert!(command("prepare").status().unwrap().success());
    }
    let mut child = command("delete")
        .env("ALEPH_TEST_INVALIDATION_CUT", "commit")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap() == "INVALIDATION commit"));
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    if case == "startup" {
        check_disabled_startup_cleanup(&home);
    }
    for stage in stages {
        if *stage == "kill_restore" {
            let mut child = command("commit_pending")
                .env("ALEPH_TEST_INVALIDATION_CUT", "restore_body")
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
            assert!(lines.any(|line| line.unwrap() == "INVALIDATION restore_body"));
            child.kill().unwrap();
            assert!(!child.wait().unwrap().success());
            continue;
        }
        let result = command(stage).output().unwrap();
        if matches!(*stage, "after_kill" | "after_cleanup") {
            let out = String::from_utf8(result.stdout).unwrap();
            let row = out
                .lines()
                .find_map(|line| line.strip_prefix("CONTINUITY "))
                .unwrap();
            send(serde_json::from_str(row).unwrap());
        }
        assert!(
            result.status.success(),
            "{stage}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_waits_for_the_original_store_after_restart() {
    restart_artifact_cleanup("recorded", &["offline", "retry"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_keeps_the_reused_keys_new_files_and_index() {
    restart_artifact_cleanup("recorded", &["reuse"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_requires_store_for_uncommitted_outputs() {
    restart_artifact_cleanup("uncommitted", &["not_initialized", "offline", "retry"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_does_not_require_an_unused_store() {
    restart_artifact_cleanup("unused", &["unused"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_verifies_reused_call_content() {
    for stage in ["short", "file_only", "rewrite"] {
        restart_artifact_cleanup("recorded", &[stage]);
    }
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_full_reset_supersedes_unreadable_result() {
    restart_artifact_cleanup("corrupt", &["offline", "retry"]);
    restart_artifact_cleanup("corrupt", &["reuse"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_resumes_after_reused_key_call_denied() {
    restart_artifact_cleanup("recorded", &["denied"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_full_reset_after_interrupted_call() {
    for stage in ["reset", "registered_reset", "damaged_reset"] {
        restart_artifact_cleanup("recorded", &["interrupted", stage]);
    }
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_keeps_rendered_structured_output() {
    restart_artifact_cleanup("recorded", &["structured"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_p1_latest_same_name_owns_cache_and_index() {
    restart_artifact_cleanup("recorded", &["pending_plain", "reuse_pending"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_rejected_pending_reuse_restores_committed_cache() {
    for stage in ["reuse_denied", "reuse_error"] {
        restart_artifact_cleanup("recorded", &[stage]);
    }
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_p1_kill_before_restore_publish() {
    restart_artifact_cleanup(
        "recorded",
        &[
            "pending_plain",
            "kill_restore",
            "after_kill",
            "after_cleanup",
        ],
    );
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_p1_marker_failure_still_invalidates_all() {
    restart_artifact_cleanup("recorded", &["marker_failure"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_restores_pending_output_after_commit_and_restart() {
    for stage in ["pending_structured", "pending_plain"] {
        restart_artifact_cleanup("recorded", &[stage, "commit_pending"]);
    }
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_never_restores_stale_output_for_same_call() {
    restart_artifact_cleanup("recorded", &["pending_stale", "commit_pending"]);
}

#[cfg(unix)]
#[test]
fn artifact_cleanup_full_reset_discards_uncommitted_output() {
    restart_artifact_cleanup("recorded", &["pending_structured", "registered_reset"]);
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "isolates the global artifact store across deletion and restart"]
async fn artifact_cleanup_worker() {
    use alephcore::{
        session::{
            continuity::{replica::*, revocation::reconcile, ScopeKey},
            events::{ToolOutput, ToolOutputMetadata, ToolResultSource},
        },
        tools::result_store::{
            decline_global_tool_result_store, set_global_tool_result_store, ToolResultStore,
        },
    };
    use revocation_fixture::*;
    use std::sync::Arc;
    let home = PathBuf::from(env::var_os("ALEPH_HOME").unwrap());
    let stage = env::var("ARTIFACT_STAGE").unwrap();
    let case = env::var("ARTIFACT_CASE").unwrap();
    let scope_path = home.join("scope.json");
    let path = home.join("data/sessions.db");
    let initialize = stage == "prepare" || (stage == "delete" && case != "corrupt");
    let scope: ScopeKey = if initialize {
        let (_, root, key) = setup(&home);
        let records = session(&path, "reuse", "before").await;
        publish_with_protection(&root, None, &records, Protection::Encrypted(&key)).unwrap();
        std::fs::write(&scope_path, serde_json::to_vec(&records[0].scope).unwrap()).unwrap();
        records[0].scope.clone()
    } else {
        serde_json::from_slice(&std::fs::read(&scope_path).unwrap()).unwrap()
    };
    let authority = home.join("data/recovery-authority").join(
        replica_fixture::generation(&home.join("data/recovery"))
            .file_name()
            .unwrap(),
    );
    let store = event_store(&path);
    if case == "unused" {
        if stage == "delete" {
            store.retire_from(&scope.session, 1).await.unwrap();
            panic!("missed commit checkpoint");
        }
        reconcile(&mut open_sqlite_safe(&path).unwrap(), &scope).unwrap();
        assert!(!authority.exists());
        return;
    }
    if matches!(stage.as_str(), "offline" | "not_initialized") {
        if stage == "offline" {
            decline_global_tool_result_store("test init failure");
        }
        let pending = std::fs::read(&authority).unwrap();
        assert!(reconcile(&mut open_sqlite_safe(&path).unwrap(), &scope).is_err());
        assert_eq!(std::fs::read(&authority).unwrap(), pending);
        return;
    }
    let cache = Arc::new(if case == "startup" {
        ToolResultStore::new("global").unwrap()
    } else {
        ToolResultStore::with_dir_for_tests(home.join("cache"))
    });
    set_global_tool_result_store(cache.clone());
    let blobs = ToolResultStore::for_session(&cache, scope.session.to_key_string());
    let result = |call: &str, body: &str| {
        let source = blobs.archive_raw(call, "read", body).unwrap();
        if stage != "short" {
            blobs.persist(call, "read", body).unwrap();
            if stage != "file_only" {
                blobs.index_output(call, "read", body).unwrap();
            }
        }
        let at = now_ms();
        let event = SessionEvent::ToolResult {
            turn_id: uuid::Uuid::new_v4(),
            call_id: call.into(),
            output: ToolOutput {
                value: json!(body),
                metadata: ToolOutputMetadata {
                    source: Some(ToolResultSource::Archived(source.clone())),
                    ..Default::default()
                },
            },
            at,
        };
        ((event, at), source)
    };
    if initialize {
        let (old, source) = result("old", "oldquartz");
        std::fs::write(home.join("old.json"), serde_json::to_vec(&source).unwrap()).unwrap();
        if case != "uncommitted" {
            store
                .append_batch(&scope.session, 2, &[old], None, Durability::Barrier)
                .await
                .unwrap();
        }
        if case == "corrupt" {
            let mut conn = open_sqlite_safe(&path).unwrap();
            conn.execute(
                "UPDATE session_events SET payload_json='{}' WHERE seq=2",
                [],
            )
            .unwrap();
            assert!(matches!(
                store.retire_record(&scope.session, 2).await,
                Err(alephcore::session::SessionError::RetirementCommitted(_))
            ));
            assert!(store.is_retired(&scope.session, 2).await.unwrap());
            assert!(reconcile(&mut conn, &scope).is_err());
            assert!(blobs.search("oldquartz", 2).is_empty());
            assert!(!blobs.blob_path("old", "read").exists());
            // A rolled-back takeover must keep the previous committed edit denied.
            conn.execute_batch("CREATE TRIGGER fail_reset BEFORE UPDATE OF retired_at ON session_events BEGIN SELECT RAISE(ABORT,'reset fault'); END;").unwrap();
            assert!(store.retire_from(&scope.session, 1).await.is_err());
            conn.execute_batch("DROP TRIGGER fail_reset").unwrap();
            assert!(!store.is_retired(&scope.session, 1).await.unwrap());
            assert!(reconcile(&mut conn, &scope).is_err());
            return;
        }
    }
    if stage == "delete" {
        store.retire_from(&scope.session, 1).await.unwrap();
        panic!("missed commit checkpoint");
    }
    let old = serde_json::from_slice(&std::fs::read(home.join("old.json")).unwrap()).unwrap();
    if stage == "after_cleanup" {
        let visible = blobs.search("newquartz", 2);
        assert!(visible.is_empty());
        assert!(!blobs.blob_path("old", "read").exists());
        send(
            json!({"cut":"restore_body","ack":[],"boot":2,"visible":[],"remaining":visible.len(),"effects":0,"diagnostic":"retired"}),
        );
        return;
    }
    if stage == "after_startup" {
        assert!(!authority.exists());
        assert!(blobs.read_raw(&old).is_err());
        assert!(!blobs.blob_path("old", "read").exists());
        assert!(blobs.search("oldquartz", 2).is_empty());
        return;
    }
    assert_eq!(blobs.read_raw(&old).unwrap(), "oldquartz");
    if matches!(
        stage.as_str(),
        "reset" | "registered_reset" | "damaged_reset"
    ) {
        let mut conn = open_sqlite_safe(&path).unwrap();
        if stage == "damaged_reset" {
            assert_eq!(conn.execute("UPDATE session_events SET payload_json='{}' WHERE seq=3 AND event_type='tool_call_requested'", []).unwrap(), 1);
        }
        if stage == "registered_reset" {
            let (_, current, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
            alephcore::session::continuity::revocation::register_local(&mut conn, &current)
                .unwrap();
        }
        conn.execute_batch("CREATE TRIGGER reset_fault BEFORE UPDATE OF retired_at ON session_events BEGIN SELECT RAISE(ABORT,'reset fault'); END;").unwrap();
        assert!(store.retire_from(&scope.session, 1).await.is_err());
        conn.execute_batch("DROP TRIGGER reset_fault").unwrap();
        assert!(!store.is_retired(&scope.session, 3).await.unwrap());
        assert!(authority.exists());
        assert!(reconcile(&mut conn, &scope).is_err());
        assert_eq!(blobs.read_raw(&old).unwrap(), "oldquartz");
        assert_eq!(store.retire_from(&scope.session, 1).await.unwrap(), 1);
        assert!(store.is_retired(&scope.session, 3).await.unwrap());
        assert!(!authority.exists());
        assert!(blobs.read_raw(&old).is_err());
        assert!(blobs.search("oldquartz", 2).is_empty());
        assert!(blobs.search("newquartz", 2).is_empty());
        let cached = blobs.blob_path("old", "read");
        assert_eq!(
            std::fs::read_dir(cached.parent().unwrap()).unwrap().count(),
            0
        );
        assert_eq!(store.retire_from(&scope.session, 1).await.unwrap(), 0);
        return;
    }
    if matches!(stage.as_str(), "reuse_denied" | "reuse_error") {
        let (first, source) = result("old", "survivingquartz");
        store
            .append_batch(&scope.session, 3, &[first], None, Durability::Barrier)
            .await
            .unwrap();
        let turn_id = uuid::Uuid::new_v4();
        let at = now_ms();
        let request = SessionEvent::ToolCallRequested {
            turn_id,
            at,
            call_id: "old".into(),
            name: "read".into(),
            input: json!({}),
            identity: None,
        };
        store.append(&scope.session, 4, &request, at).await.unwrap();
        let cached = blobs.blob_path("old", "read");
        let mut conn = open_sqlite_safe(&path).unwrap();
        for _ in 0..2 {
            assert!(reconcile(&mut conn, &scope).is_err());
            assert!(!cached.exists());
            assert!(blobs.search("survivingquartz", 2).is_empty());
        }
        let terminal = if stage == "reuse_denied" {
            SessionEvent::ToolCallDenied {
                turn_id,
                at,
                call_id: "old".into(),
                reason: "denied".into(),
            }
        } else {
            SessionEvent::ToolError {
                turn_id,
                at,
                call_id: "old".into(),
                error: "failed".into(),
                delivery_unavailable: false,
            }
        };
        store
            .append(&scope.session, 5, &terminal, at)
            .await
            .unwrap();
        reconcile(&mut conn, &scope).unwrap();
        assert_eq!(blobs.read_raw(&source).unwrap(), "survivingquartz");
        assert_eq!(
            std::fs::read_to_string(cached).expect("prior committed cache lost"),
            "survivingquartz"
        );
        assert_eq!(blobs.search("survivingquartz", 2).len(), 1);
        assert!(blobs.search("oldquartz", 2).is_empty());
        return;
    }
    let saved = home.join("pending.json");
    if stage == "after_kill" {
        let dir = blobs.blob_path("old", "read").parent().unwrap().to_owned();
        assert!(std::fs::read_dir(&dir)
            .unwrap()
            .any(|p| std::fs::read_to_string(p.unwrap().path())
                .unwrap()
                .contains("newquartz")));
        store.retire_from(&scope.session, 1).await.unwrap();
        assert_eq!(
            std::fs::read_dir(dir).unwrap().count(),
            0,
            "leaked recovery body"
        );
        let visible = blobs.search("newquartz", 2);
        assert!(visible.is_empty());
        send(
            json!({"cut":"restore_body","ack":[],"boot":1,"visible":[],"remaining":visible.len(),"effects":0,"diagnostic":"retired"}),
        );
        return;
    }
    if stage == "commit_pending" || stage == "reuse_pending" {
        let (new, raw, rendered): (SessionEvent, String, Option<String>) =
            serde_json::from_slice(&std::fs::read(saved).unwrap()).unwrap();
        let SessionEvent::ToolResult { output, at, .. } = &new else {
            unreachable!()
        };
        let Some(ToolResultSource::Archived(source)) = &output.metadata.source else {
            unreachable!()
        };
        let cached = blobs.blob_path("old", "read");
        assert!(!cached.exists());
        assert!(blobs.search("oldquartz", 2).is_empty());
        store.append(&scope.session, 4, &new, *at).await.unwrap();
        let mut conn = open_sqlite_safe(&path).unwrap();
        if stage == "reuse_pending" {
            let ((second, at), _) = result("old", "latestquartz");
            let SessionEvent::ToolResult { turn_id, .. } = &second else {
                unreachable!()
            };
            let request = SessionEvent::ToolCallRequested {
                turn_id: *turn_id,
                at,
                call_id: "old".into(),
                name: "read".into(),
                input: json!({}),
                identity: None,
            };
            store.append(&scope.session, 5, &request, at).await.unwrap();
            assert!(reconcile(&mut conn, &scope).is_err());
            let visible_while_pending = cached.exists() || !blobs.search("newquartz", 2).is_empty();
            store.append(&scope.session, 6, &second, at).await.unwrap();
            reconcile(&mut conn, &scope).unwrap();
            assert!(
                std::fs::read_to_string(cached).unwrap() == "latestquartz",
                "wrong cache owner"
            );
            assert!(blobs.search("newquartz", 2).is_empty());
            assert!(!blobs.search("latestquartz", 2).is_empty());
            assert!(!visible_while_pending);
            return;
        }
        if raw.starts_with('{') {
            let index = rusqlite::Connection::open(home.join("cache/index.db")).unwrap();
            index.execute_batch("CREATE TRIGGER fail_restore BEFORE INSERT ON tool_cache_sources_v1 BEGIN SELECT RAISE(ABORT,'restore fault'); END;").unwrap();
            assert!(reconcile(&mut conn, &scope).is_err());
            assert!(authority.exists());
            assert!(blobs.search("oldquartz", 2).is_empty());
            index.execute_batch("DROP TRIGGER fail_restore").unwrap();
        }
        reconcile(&mut conn, &scope).unwrap();
        reconcile(&mut conn, &scope).unwrap();
        assert!(!authority.exists());
        assert_eq!(blobs.read_raw(source).unwrap(), raw);
        assert!(blobs.read_raw(&old).is_err());
        assert!(blobs.search("oldquartz", 2).is_empty());
        assert_eq!(
            std::fs::read_dir(cached.parent().unwrap()).unwrap().count(),
            usize::from(rendered.is_some())
        );
        if let Some(rendered) = rendered {
            assert_eq!(std::fs::read_to_string(cached).unwrap(), rendered);
            assert!(!blobs.search("newquartz", 2).is_empty());
        } else {
            assert!(!cached.exists());
            assert!(blobs.search("newquartz", 2).is_empty());
        }
        return;
    }
    if case != "corrupt" {
        assert_eq!(blobs.search("oldquartz", 2).len(), 1);
    }
    if stage == "structured" || stage.starts_with("pending_") {
        use alephcore::{
            providers::message::value_as_model_text,
            tools::result_processing::{apply_result_budget, RecoveryTools},
        };
        let turn_id = uuid::Uuid::new_v4();
        if stage != "structured" {
            let at = now_ms();
            let request = SessionEvent::ToolCallRequested {
                turn_id,
                at,
                call_id: "old".into(),
                name: "read".into(),
                input: json!({}),
                identity: None,
            };
            store.append(&scope.session, 3, &request, at).await.unwrap();
        }
        let value = match stage.as_str() {
            "pending_plain" => json!("newquartz plain output ".repeat(800)),
            "pending_stale" => json!("newquartz"),
            _ => {
                json!({"items": (0..180).map(|i| json!({"row":i,"text":"newquartz structured payload"})).collect::<Vec<_>>()})
            }
        };
        let raw = value_as_model_text(&value);
        let source = blobs.archive_raw("old", "read", &raw).unwrap();
        let processed = apply_result_budget(
            "old",
            "read",
            &raw,
            Some(&blobs),
            Some(250),
            None,
            RecoveryTools {
                ctx_search: true,
                file_read: true,
            },
        );
        let rendered = processed
            .persisted_path
            .as_ref()
            .map(|path| std::fs::read_to_string(path).unwrap());
        assert_eq!(rendered.is_some(), stage != "pending_stale");
        assert_eq!(blobs.search("newquartz", 2).is_empty(), rendered.is_none());
        let at = now_ms();
        let new = SessionEvent::ToolResult {
            turn_id,
            call_id: "old".into(),
            at,
            output: ToolOutput {
                value: json!(processed.text),
                metadata: ToolOutputMetadata {
                    source: Some(ToolResultSource::Archived(source.clone())),
                    ..Default::default()
                },
            },
        };
        if stage != "structured" {
            let mut conn = open_sqlite_safe(&path).unwrap();
            for _ in 0..2 {
                assert!(reconcile(&mut conn, &scope).is_err());
                assert!(authority.exists());
                assert!(blobs.search("oldquartz", 2).is_empty());
                assert!(blobs.search("newquartz", 2).is_empty());
                assert!(!blobs.blob_path("old", "read").exists());
                assert_eq!(blobs.read_raw(&source).unwrap(), raw);
            }
            let cached = blobs.blob_path("old", "read");
            for entry in std::fs::read_dir(cached.parent().unwrap()).unwrap() {
                assert_eq!(entry.unwrap().metadata().unwrap().len(), 0);
            }
            std::fs::write(saved, serde_json::to_vec(&(new, raw, rendered)).unwrap()).unwrap();
            std::process::exit(0);
        }
        let path_to_cache = processed.persisted_path.unwrap();
        let rendered = rendered.unwrap();
        assert_ne!(rendered, raw);
        store.append(&scope.session, 3, &new, at).await.unwrap();
        reconcile(&mut open_sqlite_safe(&path).unwrap(), &scope).unwrap();
        assert_eq!(blobs.read_raw(&source).unwrap(), raw);
        assert_eq!(std::fs::read_to_string(&path_to_cache).unwrap(), rendered);
        assert!(!blobs.search("newquartz", 2).is_empty());
        assert!(blobs.search("oldquartz", 2).is_empty());
        assert!(blobs.read_raw(&old).is_err());
        return;
    }
    if matches!(stage.as_str(), "denied" | "interrupted" | "marker_failure") {
        let turn_id = uuid::Uuid::new_v4();
        let at = now_ms();
        let request = SessionEvent::ToolCallRequested {
            turn_id,
            at,
            call_id: "old".into(),
            name: "read".into(),
            input: json!({}),
            identity: None,
        };
        store.append(&scope.session, 3, &request, at).await.unwrap();
        assert!(reconcile(&mut open_sqlite_safe(&path).unwrap(), &scope).is_err());
        assert_eq!(blobs.read_raw(&old).unwrap(), "oldquartz");
        if stage == "marker_failure" {
            blobs.persist("old", "read", "oldquartz").unwrap();
            blobs.persist("other", "read", "otherquartz").unwrap();
            env::set_var("ALEPH_TEST_MARKER_FAILURE", "1");
            let err = reconcile(&mut open_sqlite_safe(&path).unwrap(), &scope).unwrap_err();
            env::remove_var("ALEPH_TEST_MARKER_FAILURE");
            assert!(err.to_string().contains("marker fault"), "{err}");
            assert!(authority.exists());
            for call in ["old", "other"] {
                assert!(!blobs.blob_path(call, "read").exists(), "stale {call}");
            }
        }
        if stage == "interrupted" {
            // Stop without dropping the artifact store or writing a terminal event.
            std::process::exit(0);
        }
        assert!(blobs.search("oldquartz", 2).is_empty());
        assert!(!blobs.blob_path("old", "read").exists());
        let denied = SessionEvent::ToolCallDenied {
            turn_id,
            at,
            call_id: "old".into(),
            reason: "declined".into(),
        };
        store.append(&scope.session, 4, &denied, at).await.unwrap();
    }
    let call = if stage == "reuse" { "new" } else { "old" };
    let new = if matches!(stage.as_str(), "reuse" | "short" | "file_only" | "rewrite") {
        let (new, source) = result(call, "newquartz");
        store
            .append_batch(&scope.session, 3, &[new], None, Durability::Barrier)
            .await
            .unwrap();
        let (_, current, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
        assert_ne!(current.incarnation, scope.incarnation);
        Some(source)
    } else {
        None
    };
    let mut conn = open_sqlite_safe(&path).unwrap();
    reconcile(&mut conn, &scope).unwrap();
    reconcile(&mut conn, &scope).unwrap();
    assert!(!authority.exists());
    assert!(blobs.read_raw(&old).is_err());
    assert!(blobs.search("oldquartz", 2).is_empty(), "{stage}");
    if !matches!(stage.as_str(), "file_only" | "rewrite") {
        assert!(!blobs.blob_path("old", "read").exists());
    }
    if let Some(source) = new {
        assert_eq!(blobs.read_raw(&source).unwrap(), "newquartz");
        if stage != "short" {
            assert_eq!(
                std::fs::read_to_string(blobs.blob_path(call, "read")).unwrap(),
                "newquartz"
            );
        }
        assert_eq!(
            blobs.search("newquartz", 2).len(),
            usize::from(matches!(stage.as_str(), "reuse" | "rewrite"))
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn missing_signature_blocks_promotion() {
    use alephcore::session::continuity::{
        inspect::*, replica::*, restore::*, Position, RecoverySource, Source,
    };
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
    let first = revocation_fixture::session(&path, "signature", "visible").await;
    let scope = &first[0].scope;
    let store = event_store(&path);
    let at = now_ms();
    let turn_id = uuid::Uuid::new_v4();
    let assistant = SessionEvent::AssistantMessage {
        turn_id,
        at,
        usage: None,
        model: None,
        model_provider: None,
        model_generation: None,
        content: MessageContent {
            text: "visible answer".into(),
            blocks: vec![json!({"type":"tool_use","id":"call","name":"read"})],
            thinking: Some("private".into()),
            thinking_signature: None,
        },
    };
    let request = SessionEvent::ToolCallRequested {
        turn_id,
        at,
        call_id: "call".into(),
        name: "read".into(),
        input: json!({}),
        identity: None,
    };
    store
        .append_batch(
            &scope.session,
            2,
            &[(assistant, at), (request, at)],
            None,
            Durability::Barrier,
        )
        .await
        .unwrap();
    let records = store
        .read_page(
            scope,
            Position {
                source: Source::Session,
                commit: 0,
                visibility: 0,
            },
            10,
        )
        .await
        .unwrap();
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let access = RecoveryAccess::for_test(&root, scope, 0, protection);
    let report = inspect(&root, scope, &access).unwrap();
    assert_eq!(report.verified, records);
    let latest = records.last().unwrap().at;
    let r = assess(&report, &[latest]);
    assert!(r.history_complete);
    assert!(!r.authority_complete && !r.protocol_ready);
    assert!(!assess(&report, &[]).authority_complete);
    assert!(
        !assess(
            &report,
            &[Position {
                commit: latest.commit + 1,
                ..latest
            }]
        )
        .authority_complete
    );
    let r = restore(&root, scope, &access).unwrap();
    assert!(r.history_complete);
    assert!(!r.authority_complete && !r.protocol_ready);
    assert_eq!(selected_primary(&root).unwrap(), path);
}

#[cfg(unix)]
#[test]
fn restore_shared_database_is_atomic_and_fences_old_writers() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let command = |stage: &str| {
        let mut cmd = fault_worker::command("restore_worker");
        cmd.env("HOME", &home)
            .env("ALEPH_HOME", &home)
            .env("RESTORE_STAGE", stage);
        cmd
    };
    let mut child = command("interrupt").stdout(Stdio::piped()).spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert!(lines.any(|line| line.unwrap() == "RESTORE before_commit"));
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    assert!(command("restart").status().unwrap().success());
    assert!(command("reopen").status().unwrap().success());
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "isolated local authority and process interruption"]
async fn restore_worker() {
    use alephcore::session::continuity::{inspect::*, replica::*, restore::*, ScopeKey};
    let home = PathBuf::from(env::var_os("ALEPH_HOME").unwrap());
    let stage = env::var("RESTORE_STAGE").unwrap();
    let root = home.join("data/recovery");
    let path = home.join("data/sessions.db");
    let saved = home.join("restore-scope.json");
    if stage == "interrupt" {
        let (_, _, key) = revocation_fixture::setup(&home);
        let first = revocation_fixture::session(&path, "first", "quartzfirst").await;
        let other = revocation_fixture::session(&path, "second", "quartzsecond").await;
        std::fs::write(&saved, serde_json::to_vec(&first[0].scope).unwrap()).unwrap();
        publish_with_protection(&root, None, &first, Protection::Encrypted(&key)).unwrap();
        let old = open_sqlite_safe(&path).unwrap();
        old.execute("DELETE FROM session_events_fts", []).unwrap();
        let r = restore_local(&root, &first[0].scope).unwrap();
        assert!(
            r.history_complete && !r.authority_complete,
            "one scope cannot replace the shared DB"
        );
        assert_eq!(selected_primary(&root).unwrap(), path);
        publish_with_protection(&root, None, &other, Protection::Encrypted(&key)).unwrap();
        env::set_var("ALEPH_TEST_RESTORE_CUT", "before_commit");
    }
    let scope: ScopeKey = serde_json::from_slice(&std::fs::read(saved).unwrap()).unwrap();
    let old = open_sqlite_safe(&path).unwrap();
    if stage != "reopen" {
        assert_eq!(selected_primary(&root).unwrap(), path);
        old.execute("UPDATE sessions SET key=key", []).unwrap();
        let denied = restore(&root, &scope, &RecoveryAccess::unavailable()).unwrap();
        assert!(!denied.history_complete && !denied.authority_complete);
        let r = restore_local(&root, &scope).unwrap();
        assert!(
            r.history_complete && r.authority_complete && r.protocol_ready,
            "{r:?}"
        );
    }
    let selected = selected_primary(&root).unwrap();
    assert_ne!(selected, path);
    assert_eq!(
        alephcore::session::continuity::catchup::startup_primary(&path).unwrap(),
        selected
    );
    assert_eq!(
        query_local(&root, Action::List, Filter::default()).unwrap()["results"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        std::fs::read_dir(home.join("data/restored-sessions"))
            .unwrap()
            .count(),
        1,
        "unpublished copy survived restart"
    );
    assert!(old.execute("UPDATE sessions SET key=key", []).is_err());
    assert!(old.execute("DELETE FROM session_events", []).is_err());
    assert_eq!(
        old.query_row("SELECT COUNT(*) FROM session_events_fts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let current = open_sqlite_safe(&selected).unwrap();
    assert_eq!(current.query_row("SELECT COUNT(*) FROM session_events_fts WHERE session_events_fts MATCH 'quartzfirst OR quartzsecond'", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    let restored = current
        .prepare("SELECT rowid FROM session_events ORDER BY rowid")
        .unwrap()
        .query_map([], |row| row.get::<_, i64>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    send(
        json!({"cut":"before_commit","ack":[1,2],"boot":if stage=="restart" {1} else {2},"visible":restored,"effects":0,"diagnostic":"old_writer_fenced"}),
    );
    if stage == "restart" {
        event_store(&selected)
            .append(&scope.session, 2, &message().0, now_ms())
            .await
            .unwrap();
    } else {
        assert_eq!(
            current
                .query_row("SELECT COUNT(*) FROM session_events", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            3
        );
        assert!(old
            .execute("DELETE FROM session_restore_target", [])
            .is_err());
        assert_eq!(selected_primary(&root).unwrap(), selected);
        event_store(&selected)
            .retire_from(&scope.session, 1)
            .await
            .unwrap();
        assert_eq!(
            alephcore::session::continuity::catchup::startup_primary(&path).unwrap(),
            selected
        );
        assert_eq!(
            query_local(&root, Action::List, Filter::default()).unwrap()["results"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        current
            .execute(
                "UPDATE session_continuity_instance SET instance='wrong'",
                [],
            )
            .unwrap();
        assert!(selected_primary(&root).is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rechecks_stale_and_damaged_native_rows() {
    use alephcore::session::continuity::{inspect::*, replica::*, restore::*};
    for fault in ["stale", "payload", "retired", "turn", "unauthorized"] {
        let dir = tempfile::tempdir().unwrap();
        let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
        let records = revocation_fixture::session(&path, "native", "visible").await;
        let scope = &records[0].scope;
        let protection = Protection::Encrypted(&key);
        publish_with_protection(&root, None, &records, protection).unwrap();
        let access = RecoveryAccess::for_test(&root, scope, 0, protection);
        let db = open_sqlite_safe(&path).unwrap();
        match fault {
            "stale" => {
                event_store(&path)
                    .append_batch(&scope.session, 2, &[message()], None, Durability::Barrier)
                    .await
                    .unwrap();
            }
            "payload" => {
                db.execute("UPDATE session_events SET payload_json='{}'", [])
                    .unwrap();
            }
            "retired" => {
                db.execute("UPDATE session_events SET retired_at=42", [])
                    .unwrap();
            }
            "turn" => {
                db.execute("UPDATE session_events SET turn_id='wrong'", [])
                    .unwrap();
            }
            _ => {
                open_sqlite_safe(&path.with_file_name("security.db"))
                    .unwrap()
                    .execute("UPDATE users SET status='deactivated'", [])
                    .unwrap();
            }
        }
        let r = restore(&root, scope, &access).unwrap();
        assert_eq!(r.history_complete, fault != "unauthorized", "{fault}");
        assert!(!r.authority_complete && !r.protocol_ready, "{fault}");
        assert_eq!(selected_primary(&root).unwrap(), path);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn restore_retired_history_has_no_protocol_context() {
    use alephcore::session::continuity::{inspect::*, replica::*, restore::*};
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
    let records = revocation_fixture::session(&path, "retired", "quartzretired").await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    assert!(event_store(&path)
        .retire_record(&scope.session, 1)
        .await
        .unwrap());
    let access = RecoveryAccess::for_test(&root, scope, 1, protection);
    let r = restore(&root, scope, &access).unwrap();
    assert!(r.history_complete && r.authority_complete, "{r:?}");
    assert!(
        !r.protocol_ready,
        "retirement does not provide a replayable turn"
    );
    let db = open_sqlite_safe(&selected_primary(&root).unwrap()).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM session_events_fts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[cfg(unix)]
async fn restore_native_case(case: &str, allowed: bool) {
    use alephcore::{
        gateway::telecom::persisted_marker::PersistedTelecomMarker,
        looping::wakeups::LoopWakeOrigin,
        session::{
            continuity::{inspect::*, replica::*, restore::*, Position, RecoverySource, Source},
            events::RunOutcome,
        },
    };
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
    let text = match case {
        "credential" => "API key is sk-abcdefghijklmnopqrstuvwxyz123456789012345678",
        "cookie" => "Cookie: sessionid=0123456789abcdef0123456789abcdef",
        "json_cookie" => r#"{"request":"GET / HTTP/1.1\r\nCookie: sessionid=0123456789abcdef0123456789abcdef"}"#,
        "json_benign" => r#"{ "request": "GET / HTTP/1.1\r\nCookie: recipe" }"#,
        "nested_cookie" => r#"{"log":"{\"request\":\"GET / HTTP/1.1\\r\\n\\u0043ookie: sessionid=privatevalue\"}"}"#,
        "bearer_request_cookie" => "Authorization: Bearer\r\nCookie: sessionid=privatevalue",
        "bearer_response_cookie" => "WWW-Authenticate: Bearer\r\nSet-Cookie: sessionid=privatevalue",
        "pem_cookie" => "Cookie: sessionid=privatevalue; -----BEGIN PRIVATE KEY-----\nCLEARPEMBODY\n-----END PRIVATE KEY-----\nvisible",
        "set_cookie" => "response\r\nsEt-CoOkIe: a=privatevalue; HttpOnly\r\nend",
        _ => "plain",
    };
    let first = revocation_fixture::session(&path, "restore-native", text).await;
    let scope = &first[0].scope;
    let store = event_store(&path);
    let turn_id = match &first[0].payload {
        alephcore::session::continuity::PublicFact::Message { turn, .. } => *turn,
        _ => unreachable!(),
    };
    let at = now_ms();
    let mut events = Vec::new();
    if case.starts_with("summary_") {
        let content = match case {
            "summary_cookie" => "[Context Summary]\nCookie: sessionid=0123456789abcdef0123456789abcdef",
            "summary_json_cookie" => "[Context Summary]\n{\"request\":\"GET / HTTP/1.1\\r\\nCookie: sessionid=privatevalue\"}",
            "summary_inches_cookie" => "[Context Summary]\n13\" display {\"request\":\"GET / HTTP/1.1\\r\\nCookie: sessionid=privatevalue\"}",
            "summary_indented_pair" => "[Context Summary]\napi_key=abcdefghijklmnopqrstuv\r\n  X-Application-Client-Secret: privatevalue",
            "summary_indented_secret" => "[Context Summary]\nWWW-Authenticate: Bearer\r\n  X-Client-Secret: privatevalue",
            "summary_indented_password" => "[Context Summary]\nWWW-Authenticate: Bearer\r\n  X-Password: privatevalue",
            "summary_folded_bearer" => "[Context Summary]\nAuthorization: Bearer\r\n  abcdefghijklmnopqrstuvwxyz123456",
            "summary_folded_bearer_cookie" => concat!(
                "[Context Summary]\n13\" display ",
                r#"{"request":"Authorization: Bearer\r\n\tabcdefghijklmnopqrstuvwxyz123456\r\nCookie: sessionid=privatevalue; -----BEGIN PRIVATE KEY-----\nCLEARPEMBODY\n-----END PRIVATE KEY-----\r\nWWW-Authenticate: Bearer\r\nSet-Cookie: sessionid=0123456789abcdef\r\nX-Trace: visible"}"#),
            "summary_combined_cookie" => concat!("[Context Summary]\n13\" display ",
                r#"{"logs":["Authorization: Bearer\r\nCookie: sessionid=privatevalue","WWW-Authenticate: Bearer\r\nSet-Cookie: sessionid=0123456789abcdef; -----BEGIN PRIVATE KEY-----\nCLEARPEMBODY\n-----END PRIVATE KEY-----"],"extra":"visible"}"#),
            "summary_inches_benign" => "[Context Summary]\n13\" display {\"request\":\"GET / HTTP/1.1\\r\\nCookie: recipe\"}",
            _ => "[Context Summary]\nCookie: recipe",
        };
        events.push((
            SessionEvent::SystemMessage {
                turn_id,
                content: content.to_owned(),
                at,
            },
            at,
        ));
    }
    if case == "retired_private" {
        events.push((
            SessionEvent::AssistantMessage {
                turn_id,
                at,
                usage: None,
                model: None,
                model_provider: None,
                model_generation: None,
                content: MessageContent {
                    text: "answer".into(),
                    blocks: vec![],
                    thinking: Some("private reasoning".into()),
                    thinking_signature: Some("private signature".into()),
                },
            },
            at,
        ));
    }
    if matches!(case, "wake" | "seed") {
        events.push((
            SessionEvent::SeedProvenance {
                execution: None,
                local_only: false,
                handoff: None,
                turn_id,
                at,
                source_run_id: None,
                telecom_provenance: PersistedTelecomMarker::Ordinary,
                loop_wakeup: None,
            },
            at,
        ));
    }
    if matches!(case, "paired" | "mismatch") {
        events.push((
            SessionEvent::RunStarted {
                run_id: "run-a".into(),
                at,
                project_root: None,
                workspace_evidence: None,
                envelope: None,
                telecom_provenance: PersistedTelecomMarker::Ordinary,
            },
            at,
        ));
    }
    if matches!(case, "paired" | "mismatch" | "orphan") {
        events.push((
            SessionEvent::RunFinished {
                run_id: if case == "mismatch" { "run-b" } else { "run-a" }.into(),
                outcome: RunOutcome::Completed,
                at,
            },
            at,
        ));
    }
    if !events.is_empty() {
        store
            .append_batch(&scope.session, 2, &events, None, Durability::Barrier)
            .await
            .unwrap();
    }
    let start = Position {
        source: Source::Session,
        commit: 0,
        visibility: 0,
    };
    let records = store.read_page(scope, start, 10).await.unwrap();
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let db = open_sqlite_safe(&path).unwrap();
    if case == "wake" {
        let origin = LoopWakeOrigin {
            key: aleph_protocol::loop_wakeups::LoopKey {
                session_id: "wrong-session".into(),
                instance_id: 9,
            },
            wake_id: uuid::Uuid::new_v4(),
            run_id: "missing".into(),
        };
        let mut event = events[0].0.clone();
        let SessionEvent::SeedProvenance { loop_wakeup, .. } = &mut event else {
            unreachable!()
        };
        *loop_wakeup = Some(origin);
        db.execute(
            "UPDATE session_events SET payload_json=?1 WHERE seq=2",
            [alephcore::session::store::encode_row(&event).unwrap()],
        )
        .unwrap();
        assert_eq!(store.read_page(scope, start, 10).await.unwrap(), records);
    }
    if case == "stale_index" {
        db.execute(
            "UPDATE session_events_fts SET body=?1",
            ["sk-abcdefghijklmnopqrstuvwxyz123456789012345678"],
        )
        .unwrap();
    }
    if case == "other_table" {
        db.execute_batch(r#"CREATE TABLE "extra records"(body TEXT)"#)
            .unwrap();
        db.execute(
            r#"INSERT INTO "extra records" VALUES(?1)"#,
            [r#"{"authorization":"held-back"}"#],
        )
        .unwrap();
    }
    let retired = case == "retired_private";
    if retired {
        assert!(store.retire_record(&scope.session, 2).await.unwrap());
    }
    let access = RecoveryAccess::for_test(&root, scope, u64::from(retired), protection);
    let result = restore(&root, scope, &access).unwrap();
    assert!(result.history_complete, "{case} {result:?}");
    assert_eq!(
        root.with_file_name("restored-sessions").exists(),
        allowed,
        "{case} candidate creation"
    );
    assert_eq!(result.authority_complete, allowed, "{case}");
    assert_eq!(result.protocol_ready, allowed, "{case}");
    assert_eq!(selected_primary(&root).unwrap() != path, allowed, "{case}");
    if case == "stale_index" {
        let selected = open_sqlite_safe(&selected_primary(&root).unwrap()).unwrap();
        assert_eq!(
            selected
                .query_row("SELECT body FROM session_events_fts", [], |r| r
                    .get::<_, String>(0))
                .unwrap(),
            text
        );
    }
    if case == "json_benign" {
        let alephcore::session::continuity::PublicFact::Message {
            text: projected, ..
        } = &records[0].payload
        else {
            panic!()
        };
        assert_eq!(projected, text);
    }
    if case == "summary_combined_cookie" || case == "summary_inches_benign" {
        let alephcore::session::continuity::PublicFact::Message { text, .. } = &records[1].payload
        else {
            panic!()
        };
        let log = text
            .strip_prefix("[Context Summary]\n13\" display ")
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(log).unwrap();
        if allowed {
            assert_eq!(log, r#"{"request":"GET / HTTP/1.1\r\nCookie: recipe"}"#);
        } else {
            assert_eq!(value["extra"], "visible");
            assert_eq!(
                value["logs"][0],
                "Authorization: Bearer\r\nCookie: ***REDACTED***"
            );
            assert!(value["logs"][1]
                .as_str()
                .unwrap()
                .starts_with("WWW-Authenticate: Bearer\r\nSet-Cookie: ***REDACTED***"));
        }
    }
    if case.starts_with("summary_indented_") {
        let projected = serde_json::to_string(&records).unwrap();
        assert!(!projected.contains("abcdefghijklmnopqrstuv"));
        assert!(
            !projected.contains("privatevalue"),
            "{case} leaked the adjacent value"
        );
        assert!(projected.contains(": ***REDACTED***"));
    }
    if case.starts_with("summary_folded_bearer") {
        let alephcore::session::continuity::PublicFact::Message { text, .. } = &records[1].payload
        else {
            panic!()
        };
        assert!(
            !text.contains("abcdefghijklmnopqrstuvwxyz123456"),
            "folded Bearer in public projection"
        );
        assert!(text.contains("***REDACTED***"));
        if case == "summary_folded_bearer_cookie" {
            let json = text
                .strip_prefix("[Context Summary]\n13\" display ")
                .unwrap();
            let value: serde_json::Value = serde_json::from_str(json).unwrap();
            let request = value["request"].as_str().unwrap();
            assert!(request.contains("\r\nCookie: ***REDACTED***"));
            assert!(request.ends_with(
                "WWW-Authenticate: Bearer\r\nSet-Cookie: ***REDACTED***\r\nX-Trace: visible"
            ));
        }
    }
    if case.ends_with("cookie") {
        let projected = serde_json::to_string(&records).unwrap();
        assert!(
            !projected.contains("0123456789abcdef")
                && !projected.contains("privatevalue")
                && !projected.contains("CLEARPEMBODY"),
            "{case} projection exposed a credential"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_unverified_native_wakeup_before_copy() {
    restore_native_case("seed", true).await;
    restore_native_case("wake", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_finish_without_start_before_copy() {
    restore_native_case("paired", true).await;
    restore_native_case("orphan", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_mismatched_run_before_copy() {
    restore_native_case("mismatch", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_retired_private_reasoning_before_copy() {
    restore_native_case("retired_private", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_masked_credential_before_copy() {
    restore_native_case("credential", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rebuilds_instead_of_copying_sensitive_search_rows() {
    restore_native_case("stale_index", true).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_sensitive_other_tables_before_copy() {
    restore_native_case("other_table", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_session_cookie_before_copy() {
    restore_native_case("cookie", false).await;
    restore_native_case("set_cookie", false).await;
}

#[test]
fn cookie_headers_are_masked_without_hiding_ordinary_text() {
    let masker = alephcore::exec::SecretMasker::new();
    let text = "GET / HTTP/1.1\r\ncOoKie: sessionid=opaque; theme=blue\r\nSet-Cookie: other=private; Path=/\r\nX-Test: visible";
    let masked = masker.mask(text);
    assert_eq!(
        masked,
        "GET / HTTP/1.1\r\ncOoKie: ***REDACTED***\r\nSet-Cookie: ***REDACTED***\r\nX-Test: visible"
    );
    for benign in [
        "Cookie: oatmeal",
        "cookie recipe = butter",
        "read about cookies",
        "Cookie: look below\nanswer=visible",
    ] {
        assert_eq!(masker.mask(benign), benign);
    }
}

#[cfg(unix)]
async fn restore_index_fixture(words: usize, mode: &str) {
    use alephcore::session::continuity::{inspect::*, replica::*, restore::*};
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
    let body = vec!["quartz"; words].join(" ");
    let records = revocation_fixture::session(&path, "fts", &body).await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let db = open_sqlite_safe(&path).unwrap();
    db.execute(
        "INSERT INTO messages(id,session_key,role,content,timestamp) VALUES(17,?1,'user',?2,10)",
        rusqlite::params![scope.session.to_key_string(), body],
    )
    .unwrap();
    const OLD: &str = "82345678901234567890123456789012";
    let has_token = |db: &rusqlite::Connection, table: &str| {
        db.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM {table}_data WHERE instr(block,CAST(?1 AS BLOB)) > 0)"
            ),
            [OLD],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
    };
    match mode {
        "stale" => {
            db.execute("UPDATE session_events_fts SET body=?1", [OLD])
                .unwrap();
            db.execute("UPDATE session_events_fts SET body='ordinary'", [])
                .unwrap();
            db.execute(
                "INSERT INTO messages_fts(rowid,content) VALUES(17,?1)",
                [OLD],
            )
            .unwrap();
            db.execute(
                "INSERT INTO messages_fts(messages_fts,rowid,content) VALUES('delete',17,?1)",
                [OLD],
            )
            .unwrap();
            db.execute(
                "INSERT INTO messages_fts(rowid,content) VALUES(17,'ordinary')",
                [],
            )
            .unwrap();
            for table in ["session_events_fts", "messages_fts"] {
                assert!(has_token(&db, table), "fixture lacks stale {table} term");
            }
        }
        "empty" => {
            db.execute("DELETE FROM session_events_fts", []).unwrap();
        }
        "missing" => {
            db.execute_batch("DROP TABLE session_events_fts; DROP TABLE messages_fts;")
                .unwrap();
        }
        _ => {
            db.execute(
                "INSERT INTO messages_fts(rowid,content) VALUES(17,?1)",
                [&body],
            )
            .unwrap();
        }
    }
    let access = RecoveryAccess::for_test(&root, scope, 0, protection);
    let ready = restore(&root, scope, &access).unwrap();
    assert!(
        ready.history_complete && ready.authority_complete && ready.protocol_ready,
        "{words} {mode} {ready:?}"
    );
    let selected = selected_primary(&root).unwrap();
    let copy = open_sqlite_safe(&selected).unwrap();
    for table in ["session_events_fts", "messages_fts"] {
        assert!(!has_token(&copy, table), "copied stale {table} term");
        let count = copy
            .query_row(
                &format!("SELECT count(*) FROM {table} WHERE {table} MATCH 'quartz'"),
                [],
                |r| r.get::<_, u64>(0),
            )
            .unwrap();
        assert_eq!(count, 1, "{table}");
    }
    assert_eq!(
        copy.query_row("SELECT body FROM session_events_fts", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        body
    );
    if mode == "stale" {
        assert!(!std::fs::read(&selected)
            .unwrap()
            .windows(OLD.len())
            .any(|w| w == OLD.as_bytes()));
        for table in ["session_events_fts", "messages_fts"] {
            assert!(has_token(&db, table));
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn restore_excludes_stale_fts_segments() {
    restore_index_fixture(1, "stale").await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_long_benign_fts_docsize() {
    for words in [127, 128, 512] {
        restore_index_fixture(words, "live").await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn restore_long_benign_empty_fts() {
    restore_index_fixture(128, "empty").await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_long_benign_missing_fts() {
    restore_index_fixture(128, "missing").await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_summary_cookie_before_copy() {
    restore_native_case("summary_benign", true).await;
    restore_native_case("summary_cookie", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_json_cookie_before_copy() {
    restore_native_case("json_benign", true).await;
    restore_native_case("json_cookie", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_nested_cookie_before_copy() {
    restore_native_case("nested_cookie", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_masks_pem_before_cookie_header() {
    restore_native_case("pem_cookie", false).await;
}

#[cfg(unix)]
async fn restore_projection_case(case: &str) {
    use alephcore::session::continuity::{inspect::*, replica::*, restore::*};
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
    let records = revocation_fixture::session(&path, "projected", "quartzprojection").await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let db = open_sqlite_safe(&path).unwrap();
    let seq = if case == "missing" { 2 } else { 1 };
    let role = if case == "role" { "assistant" } else { "user" };
    let content = if case == "different" {
        "withdrawn"
    } else {
        "quartzprojection"
    };
    db.execute("INSERT INTO messages(session_key,role,content,timestamp,source_seq) VALUES(?1,?2,?3,10,?4)",rusqlite::params![scope.session.to_key_string(),role,content,seq]).unwrap();
    // Crash after retirement, before projection deletion. The optional index
    // write never landed, so rebuilding it would newly expose this message.
    let retired = case == "retired";
    if retired {
        assert!(event_store(&path)
            .retire_record(&scope.session, 1)
            .await
            .unwrap());
    }
    let hits = |db: &rusqlite::Connection| {
        db.query_row(
            "SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH 'quartzprojection'",
            [],
            |r| r.get::<_, u64>(0),
        )
        .unwrap()
    };
    assert_eq!(hits(&db), 0);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM messages WHERE source_seq IS NOT NULL",
            [],
            |r| r.get::<_, u64>(0)
        )
        .unwrap(),
        1
    );
    let access = RecoveryAccess::for_test(&root, scope, u64::from(retired), protection);
    let ready = restore(&root, scope, &access).unwrap();
    let allowed = case == "live";
    assert!(ready.history_complete, "{case} {ready:?}");
    assert_eq!(
        root.with_file_name("restored-sessions").exists(),
        allowed,
        "{case} candidate creation"
    );
    assert_eq!(ready.authority_complete, allowed, "{case}");
    assert_eq!(ready.protocol_ready, allowed, "{case}");
    let selected = selected_primary(&root).unwrap();
    assert_eq!(selected != path, allowed, "{case}");
    assert_eq!(
        hits(&open_sqlite_safe(&selected).unwrap()),
        u64::from(allowed)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restore_projection_retired_stays_unindexed() {
    restore_projection_case("live").await;
    restore_projection_case("retired").await;
}
#[cfg(unix)]
#[tokio::test]
async fn restore_projection_missing_event_stays_unindexed() {
    restore_projection_case("missing").await;
}
#[cfg(unix)]
#[tokio::test]
async fn restore_projection_changed_content_stays_unindexed() {
    restore_projection_case("different").await;
}
#[cfg(unix)]
#[tokio::test]
async fn restore_projection_changed_role_stays_unindexed() {
    restore_projection_case("role").await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_summary_json_cookie_before_copy() {
    restore_native_case("summary_json_cookie", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_masks_empty_bearer_before_request_cookie() {
    restore_native_case("bearer_request_cookie", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_masks_empty_bearer_before_response_cookie() {
    restore_native_case("bearer_response_cookie", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_inches_prefixed_summary_cookie() {
    restore_native_case("summary_inches_benign", true).await;
    restore_native_case("summary_inches_cookie", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_combined_summary_cookie() {
    restore_native_case("summary_combined_cookie", false).await;
}

#[test]
fn empty_bearer_does_not_consume_adjacent_headers() {
    let masker = alephcore::exec::SecretMasker::new();
    let detector = alephcore::exec::LeakDetector::default_patterns();
    for newline in ["\r\n", "\n"] {
        let headers = format!(
            "WWW-Authenticate: Bearer \t{newline}Set-Cookie: a=privatevalue{newline}\
             Authorization: Bearer{newline}X-Trace-Header-Long-Name: visible"
        );
        assert!(!detector
            .scan_outbound(&headers)
            .findings
            .iter()
            .any(|f| f.pattern_name == "bearer_token"));
        assert_eq!(
            masker.mask(&headers),
            headers.replace("a=privatevalue", "***REDACTED***")
        );
    }
    assert!(detector.scan_outbound("Bearer\topaque").has_redacts());
    assert_eq!(
        masker.mask("Authorization: Bearer\topaque"),
        "Authorization: Bearer ***REDACTED***"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_folded_bearer_summary_before_copy() {
    restore_native_case("summary_folded_bearer", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn restore_masks_folded_bearer_with_pem_and_adjacent_cookie_headers() {
    restore_native_case("summary_folded_bearer_cookie", false).await;
}

#[test]
fn folded_bearer_leak_detection_preserves_the_next_header() {
    let detector = alephcore::exec::LeakDetector::default_patterns();
    for separator in ["\r\n ", "\n\t", " \t\r\n  "] {
        let log = format!(
            "Authorization: Bearer{separator}abcdefghijklmnopqrstuvwxyz123456\r\nX-Trace: visible"
        );
        assert!(detector
            .scan_outbound(&log)
            .findings
            .iter()
            .any(|f| f.pattern_name == "bearer_token"));
        let redacted = detector.redact(&log);
        assert!(!redacted.contains("abcdefghijklmnopqrstuvwxyz123456"));
        assert!(redacted.ends_with("\r\nX-Trace: visible"));
    }
}

#[test]
fn folded_bearer_masking_preserves_the_next_header() {
    let masker = alephcore::exec::SecretMasker::new();
    for separator in ["\r\n ", "\n\t", " \t\r\n  "] {
        for (scheme, value) in [
            ("Bearer", "opaque"),
            ("Bearer", "abcdefghijklmnopqrstuvwxyz123456"),
            ("Basic", "abcdefghijklmnopqrstuvwxyz123456"),
        ] {
            let log = format!("Authorization: {scheme}{separator}{value}\r\nX-Trace: visible");
            let masked = masker.mask(&log);
            assert!(
                !masked.contains(value),
                "{scheme} continuation was not masked"
            );
            assert!(masked.ends_with("\r\nX-Trace: visible"));
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn indented_header_client_secret_in_public_summary() {
    restore_native_case("summary_indented_secret", false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn indented_header_password_in_public_summary() {
    restore_native_case("summary_indented_password", false).await;
}

#[test]
fn indented_header_is_not_a_folded_bearer() {
    let detector = alephcore::exec::LeakDetector::default_patterns();
    let masker = alephcore::exec::SecretMasker::new();
    for header in [
        "X-Client-Secret",
        "X-Password",
        "X-Application-Client-Secret",
    ] {
        for prefix in [
            "WWW-Authenticate: Bearer\r\n  ",
            "Authorization: Bearer\n\t",
        ] {
            let log = format!("{prefix}{header}: privatevalue");
            assert_eq!(
                masker.mask(&log),
                format!("{prefix}{header}: ***REDACTED***")
            );
            assert_eq!(detector.redact(&log), log);
            assert!(!detector
                .scan_outbound(&log)
                .findings
                .iter()
                .any(|f| f.pattern_name == "bearer_token"));
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn backfill_respects_concurrent_rewind() {
    use alephcore::gateway::security::store::OWNER_USER_ID;
    use alephcore::session::{
        continuity::{
            catchup::{backfill, catch_up},
            replica::{reopen, Protection},
            Position, PublicFact, RecoveryRecord, RecoverySource, ScopeKey,
        },
        events::Retire,
        SessionError,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    struct RewindAfterRead<'a>(&'a SqliteEventStore, AtomicBool);
    #[async_trait::async_trait]
    impl RecoverySource for RewindAfterRead<'_> {
        async fn read_page(
            &self,
            scope: &ScopeKey,
            after: Position,
            limit: u32,
        ) -> Result<Vec<RecoveryRecord>, SessionError> {
            let page = self.0.read_page(scope, after, limit).await?;
            if !page.is_empty() && !self.1.swap(true, Ordering::SeqCst) {
                self.0
                    .append_batch(
                        &scope.session,
                        2,
                        &[message()],
                        Some(Retire::From(1)),
                        Durability::Barrier,
                    )
                    .await?;
            }
            Ok(page)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
    let old = revocation_fixture::session(&path, "rewind", "obsolete-needle").await;
    let hot = &old[0].scope;
    let cold = owned_session(&path, "cold-unmarked", OWNER_USER_ID).await;
    let store = event_store(&path);
    store
        .append_batch(&cold, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let db = open_sqlite_safe(&path).unwrap();
    db.execute(
        "UPDATE sessions SET last_active_at = 1 WHERE key=?1",
        [cold.to_key_string()],
    )
    .unwrap();
    let race = RewindAfterRead(&store, AtomicBool::new(false));
    let _ = catch_up(&race, &root, hot).await;
    let first = backfill(&store, &root, true, None).await.unwrap();
    let scopes = store.continuity_page(None, 256).await.unwrap();
    let verified: Vec<_> = scopes
        .iter()
        .filter_map(|(_, s, _)| reopen(&root, s, Protection::Encrypted(&key)).ok())
        .collect();
    let old_hits = verified.iter().flat_map(|(_,rows)| rows).filter(|r|matches!(&r.payload,PublicFact::Message{text,..} if text.contains("obsolete-needle"))).count();
    let cold_session_count = verified
        .iter()
        .filter(|(m, rows)| m.scope.session == cold && !rows.is_empty())
        .count();
    let second_pass_writes = backfill(&store, &root, true, None).await.unwrap().writes;
    assert_eq!(old_hits, 0);
    assert_eq!(cold_session_count, 1);
    assert_eq!(second_pass_writes, 0);
    assert!(race.1.load(Ordering::SeqCst));
    assert_eq!(first.failed, 0);
    assert_eq!(verified.len(), 2);
    assert!(verified
        .iter()
        .any(|(m, _)| m.scope == *hot && m.covered[0].visibility == 1));
}

#[cfg(unix)]
#[tokio::test]
async fn backfill_follows_concurrent_append() {
    use alephcore::session::{
        continuity::{
            catchup::catch_up,
            replica::{reopen, Protection},
            Position, RecoveryRecord, RecoverySource, ScopeKey,
        },
        SessionError,
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    struct AppendAfterRead<'a>(&'a SqliteEventStore, AtomicBool);
    #[async_trait::async_trait]
    impl RecoverySource for AppendAfterRead<'_> {
        async fn read_page(
            &self,
            scope: &ScopeKey,
            after: Position,
            limit: u32,
        ) -> Result<Vec<RecoveryRecord>, SessionError> {
            let page = self.0.read_page(scope, after, limit).await?;
            if !page.is_empty() && !self.1.swap(true, Ordering::SeqCst) {
                self.0
                    .append_batch(&scope.session, 2, &[message()], None, Durability::Barrier)
                    .await?;
            }
            Ok(page)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
    let old = revocation_fixture::session(&path, "append", "first").await;
    let store = event_store(&path);
    let scope = &old[0].scope;
    let race = AppendAfterRead(&store, AtomicBool::new(false));
    catch_up(&race, &root, scope).await.unwrap();
    assert_eq!(
        reopen(&root, scope, Protection::Encrypted(&key))
            .unwrap()
            .1
            .len(),
        2
    );
}

#[cfg(unix)]
#[tokio::test]
async fn backfill_disabled_still_reconciles_pending_cleanup() {
    use alephcore::session::continuity::{catchup::backfill, replica::*};
    use alephcore::session::events::Retire;
    let home = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&home.path().canonicalize().unwrap());
    let records = revocation_fixture::session(&path, "disabled", "retired-secret").await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &records, protection).unwrap();
    let obstruction = replica_fixture::generation(&root).join("blocked");
    std::fs::create_dir(&obstruction).unwrap();
    let store = event_store(&path);
    assert!(store
        .append_batch(
            &scope.session,
            2,
            &[message()],
            Some(Retire::From(1)),
            Durability::Barrier
        )
        .await
        .is_err());
    assert!(store.is_retired(&scope.session, 1).await.unwrap());
    assert!(reopen(&root, scope, protection).is_err());
    std::fs::remove_dir(&obstruction).unwrap();
    store
        .append_batch(&scope.session, 3, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let report = backfill(&store, &root, false, None).await.unwrap();
    assert_eq!(report.writes, 0);
    assert_eq!(report.failed, 0);
    let (_, rows) = reopen(&root, scope, protection).unwrap();
    assert!(!serde_json::to_string(&rows)
        .unwrap()
        .contains("retired-secret"));
    assert!(rows.iter().all(|r| r.at.visibility == 1));
    store
        .append_batch(&scope.session, 4, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    backfill(&store, &root, false, None).await.unwrap();
    assert_eq!(reopen(&root, scope, protection).unwrap().1, rows);
}

#[cfg(unix)]
#[tokio::test]
async fn backfill_rejects_old_writer_and_skips_unbound_owner() {
    use alephcore::session::continuity::catchup::backfill;
    let home = tempfile::tempdir().unwrap();
    let (path, root, _) = revocation_fixture::setup(&home.path().canonicalize().unwrap());
    let records = revocation_fixture::session(&path, "writer", "protected").await;
    let other = owned_session(&path, "unbound", "other").await;
    let store = event_store(&path);
    store
        .append_batch(&other, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    backfill(&store, &root, true, None).await.unwrap();
    let old = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        old.query_row("SELECT COUNT(*) FROM session_recovery_bindings", [], |r| {
            r.get::<_, u64>(0)
        })
        .unwrap(),
        1
    );
    assert!(old
        .execute("UPDATE session_events SET retired_at=1", [])
        .is_err());
    store
        .append_batch(
            &records[0].scope.session,
            2,
            &[message()],
            None,
            Durability::Barrier,
        )
        .await
        .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn backfill_corrupt_primary_starts_only_authorized_rescue() {
    use alephcore::session::continuity::replica::*;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let (path, root, key) = revocation_fixture::setup(&home);
    let records = revocation_fixture::session(&path, "rescue", "rescue-private-body").await;
    publish_with_protection(&root, None, &records, Protection::Encrypted(&key)).unwrap();
    std::fs::write(&path, b"damaged primary").unwrap();
    let launch = || {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_aleph-server"))
            .env_clear()
            .env("HOME", &home)
            .env("ALEPH_HOME", &home)
            .current_dir(&home)
            .arg("start")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        for _ in 0..200 {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if child.try_wait().unwrap().is_none() {
            child.kill().unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert!(!out.status.success());
        let diagnostic = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(diagnostic.contains("read-only recovery"), "{diagnostic}");
        assert!(!diagnostic.contains("rescue-private-body"));
        assert_eq!(std::fs::read(&path).unwrap(), b"damaged primary");
        diagnostic
    };
    assert!(launch().contains("verified sessions=1"));
    std::fs::rename(
        home.join("data/security.db"),
        home.join("offline-security.db"),
    )
    .unwrap();
    assert!(!launch().contains("verified sessions="));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backfill_live_publication_preserves_interrupted_model_and_shutdown_tail() {
    use alephcore::gateway::telecom::persisted_marker::PersistedTelecomMarker;
    use alephcore::session::{
        continuity::{catchup::Publisher, replica::*},
        events::RunEnvelopeSnapshot,
    };
    use std::sync::Arc;
    let dir = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&dir.path().canonicalize().unwrap());
    let rows = revocation_fixture::session(&path, "run-model", "live").await;
    let scope = &rows[0].scope;
    let store = Arc::new(event_store(&path));
    let publisher = Publisher::start(store.clone(), root.clone(), true, None).unwrap();
    let read = || reopen(&root, scope, Protection::Encrypted(&key));
    let wait = |count| async move {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                if read().is_ok_and(|(_, v)| v.len() == count) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
    };
    wait(1).await;
    let envelope = RunEnvelopeSnapshot {
        model: Some("served-model".into()),
        model_provider: Some("served-provider".into()),
        ..Default::default()
    };
    let at = now_ms();
    store
        .append_batch(
            &scope.session,
            2,
            &[(
                SessionEvent::RunStarted {
                    run_id: "in-flight".into(),
                    at,
                    project_root: None,
                    workspace_evidence: None,
                    envelope: Some(envelope.clone()),
                    telecom_provenance: PersistedTelecomMarker::Ordinary,
                },
                at,
            )],
            None,
            Durability::Barrier,
        )
        .await
        .unwrap();
    wait(2).await;
    store
        .append_batch(&scope.session, 3, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    publisher.shutdown().await;
    assert_eq!(read().unwrap().1.len(), 3);
    assert_eq!(
        event_store(&path)
            .last_run_envelope(&scope.session)
            .await
            .unwrap(),
        Some(envelope)
    );
}

#[cfg(unix)]
#[test]
fn backfill_spawned_sources_follow_only_the_committed_run() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let result = std::process::Command::new(env::current_exe().unwrap())
        .env("ALEPH_HOME", &home)
        .env("HOME", &home)
        .args([
            "--ignored",
            "--exact",
            "backfill_source_worker",
            "--nocapture",
        ])
        .status()
        .unwrap();
    assert!(result.success());
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires isolated session store and journal globals"]
async fn backfill_source_worker() {
    use alephcore::gateway::{
        busy_queue::durable, telecom::persisted_marker::PersistedTelecomMarker,
    };
    use alephcore::session::continuity::{
        carry_scope, catchup::backfill, replica::*, with_run, Source,
    };
    use alephcore::session::events::Retire;
    use alephcore::tasks::coordination::TaskScope;
    let home = PathBuf::from(env::var_os("ALEPH_HOME").unwrap());
    let (path, root, key) = revocation_fixture::setup(&home);
    let rows = revocation_fixture::session(&path, "continuity", "seed").await;
    let scope = &rows[0].scope;
    let id = scope.session.clone();
    let db = std::sync::Arc::new(event_store(&path));
    alephcore::session::store::set_global_session_event_store(db.clone());
    let at = now_ms();
    db.append_batch(
        &id,
        2,
        &[(
            SessionEvent::RunStarted {
                run_id: "owner-run".into(),
                at,
                project_root: None,
                workspace_evidence: None,
                envelope: None,
                telecom_provenance: PersistedTelecomMarker::Ordinary,
            },
            at,
        )],
        None,
        Durability::Barrier,
    )
    .await
    .unwrap();
    let data = home.join("data");
    durable::init(data.join("busy_queue"));
    with_run(&id, Some(1), Some("owner-run"), async {
        assert!(durable::record_enqueued(queue_payload("wrong-sequence")));
    })
    .await;
    with_run(&id, Some(2), Some("owner-run"), async {
        let session = id.clone();
        tokio::spawn(carry_scope(async move {
            assert!(durable::record_enqueued(queue_payload("verified")));
            alephcore::agents::background_persistence::write_recovery_fixture(
                data.join("background_subagents"),
                &session.to_key_string(),
            );
            alephcore::builtin_tools::process_journal::write_recovery_fixture(
                data.join("background_processes"),
                &session,
            );
            let tasks =
                SqliteCoordTaskStore::new(open_sqlite_safe(&data.join("coord.db")).unwrap());
            tasks.migrate().await.unwrap();
            tasks
                .create_scoped(
                    &TaskScope::Session {
                        root: session.to_key_string(),
                    },
                    NewCoordTask {
                        team_id: None,
                        subject: "work".into(),
                        description: String::new(),
                        owner: None,
                        priority: Priority::Normal,
                        blocked_by: vec![],
                        metadata: json!({"model":"child-model"}),
                    },
                )
                .await
                .unwrap();
        }))
        .await
        .unwrap();
    })
    .await;
    let report = backfill(&db, &root, true, None).await.unwrap();
    assert_eq!(report.failed, 0);
    let (manifest, rows) = reopen(&root, scope, Protection::Encrypted(&key)).unwrap();
    for kind in [
        Source::Session,
        Source::Task,
        Source::Queue,
        Source::Child,
        Source::Process,
    ] {
        assert!(
            manifest.covered.iter().any(|p| p.source == kind),
            "{kind:?}"
        );
    }
    assert_eq!(
        rows.iter().filter(|r| r.at.source == Source::Queue).count(),
        1
    );
    let text = serde_json::to_string(&rows).unwrap();
    assert!(
        !text.contains("secret-canary")
            && !text.contains("whole input")
            && !text.contains("wrong-sequence")
    );
    let metadata: String = open_sqlite_safe(&home.join("data/coord.db"))
        .unwrap()
        .query_row("SELECT metadata FROM coord_tasks", [], |row| row.get(0))
        .unwrap();
    assert!(metadata.contains("child-model"));
    // A retained journal entry must never acquire a later visibility epoch.
    for (visibility, run) in [(1, "after-rewind"), (2, "after-compaction")] {
        let at = now_ms();
        let seq = if visibility == 1 { 3 } else { 4 };
        let retire = if visibility == 1 {
            assert!(db.retire_record(&id, 2).await.unwrap());
            None
        } else {
            Some(Retire::Through {
                through: 1,
                live: 1,
            })
        };
        db.append_batch(
            &id,
            seq,
            &[(
                SessionEvent::RunStarted {
                    run_id: run.into(),
                    at,
                    workspace_evidence: None,
                    project_root: None,
                    envelope: None,
                    telecom_provenance: PersistedTelecomMarker::Ordinary,
                },
                at,
            )],
            retire,
            Durability::Barrier,
        )
        .await
        .unwrap();
        with_run(&id, Some(seq), Some(run), async {
            assert!(durable::record_enqueued(queue_payload(run)));
            let tasks =
                SqliteCoordTaskStore::new(open_sqlite_safe(&home.join("data/coord.db")).unwrap());
            tasks.migrate().await.unwrap();
            tasks
                .create_scoped(
                    &TaskScope::Session {
                        root: id.to_key_string(),
                    },
                    NewCoordTask {
                        team_id: None,
                        subject: run.into(),
                        description: String::new(),
                        owner: None,
                        priority: Priority::Normal,
                        blocked_by: vec![],
                        metadata: json!({}),
                    },
                )
                .await
                .unwrap();
        })
        .await;
        let restarted = event_store(&path);
        assert_eq!(
            backfill(&restarted, &root, true, None)
                .await
                .unwrap()
                .failed,
            0
        );
        let (manifest, rows) = reopen(&root, scope, Protection::Encrypted(&key)).unwrap();
        for source in [Source::Queue, Source::Task] {
            assert!(
                manifest
                    .covered
                    .iter()
                    .any(|p| p.source == source && p.visibility == visibility),
                "{source:?} at {visibility}"
            );
        }
        let queue = rows
            .iter()
            .filter(|r| r.at.source == Source::Queue)
            .collect::<Vec<_>>();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].native_id, run);
        assert!(!rows
            .iter()
            .any(|r| matches!(r.at.source, Source::Child | Source::Process)));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn backfill_file_owner_survives_restart_but_not_directory_reuse() {
    use alephcore::{
        gateway::security::store::OWNER_USER_ID,
        scope::{with_scope, ScopeAttribution},
        session::continuity::{catchup::backfill, replica::*},
    };
    let home = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&home.path().canonicalize().unwrap());
    let base = path.with_file_name("sessions");
    let files = FileSessionStore::new(FileSessionStoreConfig {
        base_dir: base.clone(),
        ..Default::default()
    })
    .unwrap();
    let session = SessionKey::main("file-owner");
    let attr = ScopeAttribution::personal(OWNER_USER_ID);
    let create = || with_scope(Some(attr.clone()), files.get_or_create(&session));
    create().await.unwrap();
    let store = event_store(&path);
    store
        .append_batch(&session, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let first = backfill(&store, &root, true, None).await.unwrap();
    assert_eq!(first.writes, 1);
    let (_, old, _) = store
        .continuity_page(None, 256)
        .await
        .unwrap()
        .pop()
        .unwrap();
    drop(store);
    let store = event_store(&path);
    let protection = Protection::Encrypted(&key);
    assert_eq!(reopen(&root, &old, protection).unwrap().1.len(), 1);
    assert_eq!(backfill(&store, &root, true, None).await.unwrap().writes, 0);
    let dir = std::fs::read_dir(&base)
        .unwrap()
        .flatten()
        .find(|e| e.path().join("metadata.json").exists())
        .unwrap()
        .path();
    let aside = home.path().join("aside");
    std::fs::rename(&dir, &aside).unwrap();
    create().await.unwrap();
    assert!(store.continuity_page(None, 256).await.unwrap().is_empty());
    assert!(reopen(&root, &old, protection).is_err());
    std::fs::rename(&dir, home.path().join("replacement")).unwrap();
    std::fs::rename(aside, &dir).unwrap();
    store.retire_from(&session, 1).await.unwrap();
    files.delete_session(&session).await.unwrap();
    create().await.unwrap();
    store
        .append_batch(&session, 2, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    assert_eq!(backfill(&store, &root, true, None).await.unwrap().writes, 1);
    let (_, new, _) = store
        .continuity_page(None, 256)
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_ne!(old.incarnation, new.incarnation);
    assert!(reopen(&root, &old, protection).is_err());
    assert_eq!(reopen(&root, &new, protection).unwrap().1.len(), 1);
}

#[test]
fn recovery_p1_mask_assigned_token_before_long_indented_header() {
    let masker = alephcore::exec::SecretMasker::new();
    for (lead, value) in [
        ("api_key=", "abcdefghijklmnopqrst"),
        ("token: ", "abcdefghijklmnopqrstuv"),
    ] {
        for fold in ["\r\n  ", "\n\t"] {
            let field = "X-Application-Client-Secret";
            let input = format!("{lead}{value}{fold}{field}: privatevalue");
            assert_eq!(
                masker.mask(&input),
                format!("{lead}***REDACTED***{fold}{field}: ***REDACTED***")
            );
        }
    }
    let harmless = "token=x\n  X-Application-Trace-Label: visible";
    assert_eq!(masker.mask(harmless), harmless);
}

#[cfg(unix)]
#[tokio::test]
async fn recovery_p1_public_summary_masks_both_values() {
    restore_native_case("summary_indented_pair", false).await;
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "registration crash helper"]
async fn registration_crash_worker() {
    let path = PathBuf::from(env::var_os("CONTINUITY_DB").unwrap());
    let (_, scope, _) = event_store(&path)
        .continuity_page(None, 1)
        .await
        .unwrap()
        .pop()
        .unwrap();
    alephcore::session::continuity::revocation::register_local(
        &mut open_sqlite_safe(&path).unwrap(),
        &scope,
    )
    .unwrap();
    panic!("missed registration checkpoint");
}

#[cfg(unix)]
async fn interrupt_registration(stage: &str, delete: bool) {
    use alephcore::{
        gateway::security::store::OWNER_USER_ID,
        session::continuity::{catchup::backfill, replica::*},
    };
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let home = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&home.path().canonicalize().unwrap());
    let session = owned_session(&path, "registration", OWNER_USER_ID).await;
    event_store(&path)
        .append_batch(&session, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let mut child = fault_worker::command("registration_crash_worker")
        .env("HOME", home.path())
        .env("ALEPH_HOME", home.path())
        .env("CONTINUITY_DB", &path)
        .env("ALEPH_TEST_INVALIDATION_CUT", stage)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(BufReader::new(child.stdout.take().unwrap())
        .lines()
        .any(|s| s.unwrap() == format!("INVALIDATION {stage}")));
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
    let store = event_store(&path);
    let (_, scope, _) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    let protection = Protection::Encrypted(&key);
    assert!(reopen(&root, &scope, protection).is_err());
    if delete {
        assert_eq!(store.retire_from(&session, 1).await.unwrap(), 1);
        assert!(store.continuity_page(None, 1).await.unwrap().is_empty());
        assert!(reopen(&root, &scope, protection).is_err());
        assert_eq!(
            std::fs::read_dir(path.with_file_name("recovery-authority"))
                .unwrap()
                .count(),
            0,
            "{stage} left an authorization file after reset"
        );
    } else {
        verify_two_restarts(&path, stage, &[1]);
        assert_eq!(reopen(&root, &scope, protection).unwrap().1.len(), 1);
        revocation_fixture::repeat_inspection(&root);
        let authority = path
            .with_file_name("recovery-authority")
            .join(replica_fixture::generation(&root).file_name().unwrap());
        std::fs::remove_file(&authority).unwrap();
        assert_ne!(backfill(&store, &root, true, None).await.unwrap().failed, 0);
        assert!(!authority.exists());
        assert!(reopen(&root, &scope, protection).is_err());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn recovery_p1_registration_before_commit() {
    interrupt_registration("register-before-commit", false).await;
}
#[cfg(unix)]
#[tokio::test]
async fn recovery_p1_registration_after_commit() {
    interrupt_registration("register-after-commit", false).await;
}
#[cfg(unix)]
#[tokio::test]
async fn recovery_p1_retire_interrupted_registration() {
    for stage in ["register-before-commit", "register-after-commit"] {
        interrupt_registration(stage, true).await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn recovery_p1_resume_reprojected_first_page_with_native_cursor() {
    use alephcore::{
        gateway::security::store::OWNER_USER_ID,
        session::{
            continuity::{
                catchup::catch_up, replica::*, revocation::register_local, Position,
                RecoveryRecord, RecoverySource, ScopeKey,
            },
            SessionError,
        },
    };
    struct FirstPage<'a>(&'a SqliteEventStore);
    #[async_trait::async_trait]
    impl RecoverySource for FirstPage<'_> {
        async fn read_page(
            &self,
            scope: &ScopeKey,
            after: Position,
            limit: u32,
        ) -> Result<Vec<RecoveryRecord>, SessionError> {
            if after.commit != 0 {
                return Err(SessionError::Other("stop after published page".into()));
            }
            self.0.read_page(scope, after, limit).await
        }
    }
    let home = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&home.path().canonicalize().unwrap());
    let session = owned_session(&path, "cross-page", OWNER_USER_ID).await;
    let store = event_store(&path);
    for seq in 1..=258 {
        store
            .append_batch(&session, seq, &[message()], None, Durability::Normal)
            .await
            .unwrap();
    }
    assert!(store.retire_record(&session, 257).await.unwrap());
    let (_, scope, head) = store.continuity_page(None, 1).await.unwrap().pop().unwrap();
    register_local(&mut open_sqlite_safe(&path).unwrap(), &scope).unwrap();
    assert!(catch_up(&FirstPage(&store), &root, &scope).await.is_err());
    let protection = Protection::Encrypted(&key);
    let (partial, rows) = reopen(&root, &scope, protection).unwrap();
    assert_eq!(rows.len(), 256);
    assert_eq!(partial.covered[0].visibility, 1);
    drop(store);
    let store = event_store(&path);
    assert!(store
        .read_page(&scope, partial.covered[0], 256)
        .await
        .is_err());
    verify_two_restarts(&path, "projection", &(1..=head.commit).collect::<Vec<_>>());
    let complete = catch_up(&store, &root, &scope).await.unwrap();
    assert_eq!(complete.covered, [head]);
    revocation_fixture::repeat_inspection(&root);
    let (_, rows) = reopen(&root, &scope, protection).unwrap();
    assert_eq!(rows.len(), 259);
    assert!(rows.iter().all(|r| r.at.visibility == head.visibility));
    assert!(matches!(
        rows[256].payload,
        alephcore::session::continuity::PublicFact::Retired
    ));
}

#[cfg(unix)]
fn check_disabled_startup_cleanup(home: &std::path::Path) {
    let authority = home.join("data/recovery-authority");
    let count = || std::fs::read_dir(&authority).unwrap().count();
    assert_eq!(count(), 1);
    run_recovery_gateway(home, false, None, || count() == 0);
}

#[cfg(unix)]
fn run_recovery_gateway(
    home: &std::path::Path,
    replica_enabled: bool,
    cut: Option<&str>,
    ready: impl Fn() -> bool,
) {
    use std::process::{Command, Stdio};
    std::fs::write(
        home.join("config.toml"),
        format!(
            r#"
[general]
session_store_backend="sqlite"
[agents]
[[agents.list]]
id="main"
default=true
name="Main Agent"
[resume]
enabled=false
replica_enabled={replica_enabled}
[memory]
enabled=false
[memory.dreaming]
enabled=false
[memory.profile]
enabled=false
[memory.embedding]
providers=[]
active_provider_id=""
[cron]
enabled=false
[heartbeat]
enabled=false
[mcp]
enabled=false
[acp]
enabled=false
[evolution]
enabled=false
[skills]
enabled=false
"#
        ),
    )
    .unwrap();
    let ipc = tempfile::tempdir_in("/tmp").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(ipc.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let endpoint = ipc.path().join("cleanup.sock");
    let mut command = Command::new(env!("CARGO_BIN_EXE_aleph-server"));
    command
        .env_clear()
        .env("HOME", home)
        .env("ALEPH_HOME", home)
        .env("TMPDIR", home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .current_dir(home)
        .args(["--bundled-content-only", "--desktop-ipc"])
        .arg(&endpoint)
        .args(["--desktop-ipc-only", "start"])
        .stdout(Stdio::null());
    if let Some(stage) = cut {
        command
            .env("ALEPH_TEST_INVALIDATION_CUT", stage)
            .stdout(std::fs::File::create(home.join("startup.log")).unwrap());
    }
    let mut child = command.spawn().unwrap();
    for _ in 0..300 {
        if child.try_wait().unwrap().is_some() || (endpoint.exists() && ready()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let serving = child.try_wait().unwrap().is_none() && endpoint.exists();
    let reached = serving && ready();
    let _ = child.kill();
    child.wait().unwrap();
    assert!(
        serving,
        "Gateway did not start with cut {cut:?}, publication {replica_enabled}"
    );
    assert!(
        reached,
        "recovery did not reach the expected state while serving"
    );
}

#[cfg(unix)]
#[test]
fn recovery_p1_disabled_startup_finishes_closed_artifact_cleanup() {
    restart_artifact_cleanup("startup", &["after_startup"]);
}

#[cfg(unix)]
#[test]
fn recovery_p1_direct_task_commits_wake_idle_publisher() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    assert!(std::process::Command::new(env::current_exe().unwrap())
        .env("HOME", &home)
        .env("ALEPH_HOME", &home)
        .args(["--ignored", "--exact", "idle_task_worker", "--nocapture"])
        .status()
        .unwrap()
        .success());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "isolated production publisher with the process-wide event store"]
async fn idle_task_worker() {
    use alephcore::session::continuity::{catchup::Publisher, replica::*, Source};
    use alephcore::tasks::coordination::{NewTaskExitJournal, TaskScope};
    use std::{sync::Arc, time::Duration};
    let home = PathBuf::from(env::var_os("ALEPH_HOME").unwrap());
    let (path, root, key) = revocation_fixture::setup(&home);
    let records = revocation_fixture::session(&path, "idle-task", "seed").await;
    let scope = &records[0].scope;
    let store = Arc::new(event_store(&path));
    alephcore::session::store::set_global_session_event_store(store.clone());
    let tasks =
        SqliteCoordTaskStore::new(open_sqlite_safe(&path.with_file_name("coord.db")).unwrap());
    tasks.migrate().await.unwrap();
    let task = store
        .with_recovery_scope(
            scope,
            tasks.create_scoped(
                &TaskScope::Session {
                    root: scope.session.to_key_string(),
                },
                NewCoordTask {
                    team_id: None,
                    subject: "test".into(),
                    description: String::new(),
                    owner: None,
                    priority: Priority::Normal,
                    blocked_by: vec![],
                    metadata: json!({}),
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();
    let publisher = Publisher::start(store.clone(), root.clone(), true, None).unwrap();
    let read = || {
        reopen(&root, scope, Protection::Encrypted(&key))
            .ok()
            .and_then(|(m, _)| m.covered.into_iter().find(|p| p.source == Source::Task))
            .map(|p| p.commit)
    };
    let wait = |commit| async move {
        tokio::time::timeout(Duration::from_secs(8), async {
            while read() != Some(commit) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "idle publisher missed task commit {commit}, got {:?}",
                read()
            )
        });
    };
    wait(1).await;
    tasks
        .upsert_task_journal(NewTaskExitJournal {
            task_id: task.id.clone(),
            agent_id: "agent".into(),
            summary: "summary".into(),
            decisions: vec![],
            artifacts_ref: vec![],
            next_steps: vec![],
            confidence: None,
        })
        .await
        .unwrap();
    wait(2).await;
    tasks
        .add_task_comment(&task.id, "actor", "comment")
        .await
        .unwrap();
    wait(3).await;
    let handle = tasks.connection_handle();
    handle
        .lock()
        .await
        .execute(
            "UPDATE coord_tasks SET status='completed' WHERE id=?1",
            [&task.id],
        )
        .unwrap();
    wait(4).await;
    publisher.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn recovery_p1_switched_primary_restarts_interrupted_registration() {
    use alephcore::{
        gateway::security::store::OWNER_USER_ID,
        session::continuity::{
            catchup::startup_primary, inspect::RecoveryAccess, replica::*, restore::*,
        },
    };
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let (original, root, key) = revocation_fixture::setup(&home);
    let first = revocation_fixture::session(&original, "first", "original").await;
    let protection = Protection::Encrypted(&key);
    publish_with_protection(&root, None, &first, protection).unwrap();
    let access = RecoveryAccess::for_test(&root, &first[0].scope, 0, protection);
    assert!(
        restore(&root, &first[0].scope, &access)
            .unwrap()
            .authority_complete
    );
    let selected = startup_primary(&original).unwrap();
    assert_ne!(selected, original);
    let session = owned_session(&selected, "registration", OWNER_USER_ID).await;
    let store = event_store(&selected);
    store
        .append_batch(&session, 1, &[message()], None, Durability::Barrier)
        .await
        .unwrap();
    let (_, scope, head) = store.continuity_page(None, 2).await.unwrap().pop().unwrap();
    assert_eq!(scope.session, session);
    drop(store);

    run_recovery_gateway(&home, true, Some("register-after-commit"), || {
        std::fs::read_to_string(home.join("startup.log"))
            .unwrap()
            .contains("INVALIDATION register-after-commit")
    });
    let name: String = open_sqlite_safe(&selected)
        .unwrap()
        .query_row(
            "SELECT generation FROM session_recovery_bindings WHERE incarnation=?1",
            [scope.incarnation.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    let authority = root.with_file_name("recovery-authority");
    let initial = authority.join(format!(".{name}.initial"));
    let grant = authority.join(&name);
    assert!(!grant.exists());
    assert!(reopen(&root, &scope, protection).is_err());
    let saved = std::fs::read(&initial).unwrap();
    std::fs::write(&initial, b"invalid").unwrap();
    assert!(startup_primary(&original).is_err());
    assert!(!grant.exists());
    std::fs::write(&initial, &saved).unwrap();
    // An authentic file alone cannot replace a matching primary registration.
    {
        let db = open_sqlite_safe(&selected).unwrap();
        let hash: String = db
            .query_row(
                "SELECT session_hash FROM session_recovery_bindings WHERE generation=?1",
                [&name],
                |row| row.get(0),
            )
            .unwrap();
        let change = "UPDATE session_recovery_bindings SET session_hash=?1 WHERE generation=?2";
        assert_eq!(db.execute(change, ["mismatch", &name]).unwrap(), 1);
        assert!(startup_primary(&original).is_err());
        assert!(!grant.exists());
        assert_eq!(std::fs::read(&initial).unwrap(), saved);
        assert_eq!(db.execute(change, [&hash, &name]).unwrap(), 1);
    }

    run_recovery_gateway(&home, true, None, || {
        reopen(&root, &scope, protection)
            .is_ok_and(|(m, rows)| m.covered == [head] && rows.len() == 1)
    });
    assert!(!initial.exists());
    assert_eq!(startup_primary(&original).unwrap(), selected);
    assert_eq!(reopen(&root, &first[0].scope, protection).unwrap().1, first);
    std::fs::remove_file(&grant).unwrap();
    assert!(startup_primary(&original).is_err());
    assert!(!grant.exists());
    assert!(reopen(&root, &scope, protection).is_err());
}

#[test]
fn policy_matrix_preserves_stops() {
    use alephcore::session::continuity::{policy::*, restore::Readiness};
    use alephcore::ResumeConfig;
    use Decision::*;
    use RecoveryKind::*;
    let mut config: ResumeConfig = toml::from_str("replica_enabled = false").unwrap();
    assert!(!config.replica_enabled);
    assert!(config.by_kind.is_empty());
    let default_mode = config.mode(Chat);
    let limits = (
        config.max_age_secs,
        config.max_attempts,
        config.max_concurrent,
    );
    assert_eq!(default_mode, ResumeMode::Safe);
    assert_eq!(limits, (86400, 3, 2));
    let ready = || RecoveryInput {
        kind: Chat,
        parent_mode: None,
        parent_paused: false,
        readiness: Readiness {
            history_complete: true,
            authority_complete: true,
            protocol_ready: true,
        },
        authorized: true,
        capability_generation_current: true,
        lease_valid: true,
        disposition: Disposition::Safe,
        age_secs: 86399,
        attempts: 2,
        manual: false,
        paused: false,
        budget_available: true,
    };
    assert_eq!(decide(&config, &ready()), Continue);
    for (input, expected) in [
        (
            RecoveryInput {
                kind: Unknown,
                ..ready()
            },
            Observe,
        ),
        (
            RecoveryInput {
                age_secs: 86400,
                ..ready()
            },
            Hold(HoldReason::TooOld),
        ),
        (
            RecoveryInput {
                attempts: 3,
                ..ready()
            },
            Hold(HoldReason::AttemptLimit),
        ),
        (
            RecoveryInput {
                parent_paused: true,
                ..ready()
            },
            Hold(HoldReason::ParentPaused),
        ),
        (
            RecoveryInput {
                capability_generation_current: false,
                ..ready()
            },
            Hold(HoldReason::CapabilityUnavailable),
        ),
        (
            RecoveryInput {
                disposition: Disposition::NeedsVerification,
                ..ready()
            },
            Hold(HoldReason::Unverified),
        ),
    ] {
        assert_eq!(decide(&config, &input), expected);
    }
    config.enabled = false;
    let started_when_disabled = [
        Chat, Child, Task, Team, Swarm, Workflow, Wakeup, Tool, Unknown,
    ]
    .into_iter()
    .filter(|kind| {
        matches!(
            decide(
                &config,
                &RecoveryInput {
                    kind: *kind,
                    ..ready()
                }
            ),
            Continue | Verify
        )
    })
    .count();
    assert_eq!(started_when_disabled, 0);
    assert_eq!(
        decide(
            &config,
            &RecoveryInput {
                manual: true,
                age_secs: u64::MAX,
                attempts: 3,
                ..ready()
            }
        ),
        Continue
    );
    let modes: ResumeConfig = toml::from_str("[by_kind]\nchat='A'\nteam='B'\nchild='C'").unwrap();
    assert_eq!(
        toml::from_str::<ResumeConfig>(&toml::to_string(&modes).unwrap())
            .unwrap()
            .by_kind,
        modes.by_kind
    );
    for invalid in ["chat='D'", "other='B'", "chat='Safe'"] {
        assert!(toml::from_str::<ResumeConfig>(&format!("[by_kind]\n{invalid}")).is_err());
    }
    assert_eq!(decide(&modes, &ready()), Observe);
    let child = || RecoveryInput {
        kind: Child,
        disposition: Disposition::NeedsVerification,
        ..ready()
    };
    assert_eq!(decide(&modes, &child()), Verify);
    assert_eq!(
        decide(
            &modes,
            &RecoveryInput {
                parent_mode: Some(ResumeMode::Safe),
                ..child()
            }
        ),
        Hold(HoldReason::Unverified)
    );
    assert_eq!(
        decide(
            &modes,
            &RecoveryInput {
                parent_mode: Some(ResumeMode::Wait),
                ..child()
            }
        ),
        Observe
    );
    for manual in [false, true] {
        let candidate = || RecoveryInput { manual, ..child() };
        for input in [
            RecoveryInput {
                authorized: false,
                ..candidate()
            },
            RecoveryInput {
                lease_valid: false,
                ..candidate()
            },
            RecoveryInput {
                paused: true,
                ..candidate()
            },
            RecoveryInput {
                budget_available: false,
                ..candidate()
            },
            RecoveryInput {
                readiness: Readiness {
                    protocol_ready: false,
                    ..ready().readiness
                },
                ..candidate()
            },
            RecoveryInput {
                disposition: Disposition::Stopped,
                ..candidate()
            },
            RecoveryInput {
                disposition: Disposition::Abandoned,
                ..candidate()
            },
        ] {
            assert!(matches!(decide(&modes, &input), Hold(_)));
        }
    }
}

#[tokio::test]
async fn missing_catalog_holds_before_tool_replay_repair_or_attempt() {
    interrupted_tool_recovery(MailRecovery::MissingCatalog).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MailRecovery {
    MissingCatalog,
    Concurrent,
    Replaced,
    Manual,
    Rpc,
    Spend,
    PublicSpend,
    SpendDuringQuery,
    SpendDuringReplay,
}

#[tokio::test]
async fn manual_and_boot_do_not_send_twice() {
    isolated_mail_recovery(
        "manual_and_boot_do_not_send_twice",
        MailRecovery::Concurrent,
    )
    .await;
}

#[tokio::test]
async fn replacement_during_receipt_query_cannot_confirm() {
    isolated_mail_recovery(
        "replacement_during_receipt_query_cannot_confirm",
        MailRecovery::Replaced,
    )
    .await;
}

#[tokio::test]
async fn manual_receipt_confirmation_keeps_the_run_open() {
    isolated_mail_recovery(
        "manual_receipt_confirmation_keeps_the_run_open",
        MailRecovery::Manual,
    )
    .await;
}

#[tokio::test]
async fn rpc_effect_confirmed_only_refreshes_the_open_run() {
    isolated_mail_recovery(
        "rpc_effect_confirmed_only_refreshes_the_open_run",
        MailRecovery::Rpc,
    )
    .await;
}

#[tokio::test]
async fn exhausted_spend_after_inspection_blocks_manual_and_boot_recovery() {
    isolated_mail_recovery(
        "exhausted_spend_after_inspection_blocks_manual_and_boot_recovery",
        MailRecovery::Spend,
    )
    .await;
}

#[tokio::test]
async fn telecom_public_budget_blocks_history_action_and_effect_query() {
    isolated_mail_recovery(
        "telecom_public_budget_blocks_history_action_and_effect_query",
        MailRecovery::PublicSpend,
    )
    .await;
}

#[tokio::test]
async fn budget_exhausted_during_query_preserves_confirmed_effect() {
    isolated_mail_recovery(
        "budget_exhausted_during_query_preserves_confirmed_effect",
        MailRecovery::SpendDuringQuery,
    )
    .await;
}

#[tokio::test]
async fn budget_exhausted_during_replay_preserves_tool_result() {
    isolated_mail_recovery(
        "budget_exhausted_during_replay_preserves_tool_result",
        MailRecovery::SpendDuringReplay,
    )
    .await;
}

async fn isolated_mail_recovery(test: &str, scenario: MailRecovery) {
    // A configured model catalog and the named resume coordinator are process-wide.
    if env::var_os("ALEPH_TEST_MAIL_CRASH").is_none() {
        assert!(std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("ALEPH_TEST_MAIL_CRASH", "1")
            .status()
            .unwrap()
            .success());
        return;
    }
    Box::pin(interrupted_tool_recovery(scenario)).await;
}

async fn interrupted_tool_recovery(scenario: MailRecovery) {
    use alephcore::gateway::telecom::PersistedTelecomMarker;
    use alephcore::session::{
        events::RunEnvelopeSnapshot, tool_execution::ReplayAttestation, ToolExecutionAttempt,
        ToolExecutionInputEvidence, ToolExecutionKey,
    };
    use alephcore::tools::descriptor::{
        ReplayContractFingerprint, ReplayPolicy, ToolCallIdentity, SCHEMA_VERSION,
    };
    let mail = scenario != MailRecovery::MissingCatalog;
    let dir = tempfile::tempdir().unwrap();
    let sid = SessionKey::main("interrupted-tool");
    let gateway_session = matches!(
        scenario,
        MailRecovery::Manual | MailRecovery::Rpc | MailRecovery::Spend | MailRecovery::PublicSpend
    );
    let db = dir.path().join(if gateway_session {
        "sessions.db"
    } else {
        "events.sqlite"
    });
    if gateway_session {
        assert_eq!(owned_session(&db, sid.agent_id(), "alice").await, sid);
    }
    let store = event_store(&db);
    let at = now_ms();
    let key = ToolExecutionKey {
        turn_id: uuid::Uuid::new_v4(),
        call_id: "send-1".into(),
    };
    let fingerprint = ReplayContractFingerprint::parse(&format!("v1:{}", "b".repeat(64))).unwrap();
    let input = serde_json::json!({"to":"test.invalid"});
    let events = [
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: "run".into(),
            at,
            project_root: None,
            envelope: Some(RunEnvelopeSnapshot {
                model: Some("active".into()),
                model_provider: Some("relay".into()),
                ..Default::default()
            }),
            telecom_provenance: if scenario == MailRecovery::PublicSpend {
                serde_json::from_value(json!({
                    "version": alephcore::gateway::telecom::persisted_marker::MARKER_VERSION,
                    "state":"public", "channel":"sms", "region":"r", "binding_ref":"b", "connection_generation":7,
                    "caller_digest":"b901a8dbc358781e7d4bed9877ad8ffabe917cdd0cf6131cb048c6bdfd99572e"
                })).unwrap()
            } else {
                PersistedTelecomMarker::Ordinary
            },
        },
        SessionEvent::ToolCallRequested {
            turn_id: key.turn_id,
            call_id: key.call_id.clone(),
            name: "send_mail".into(),
            input: input.clone(),
            at,
            identity: Some(ToolCallIdentity {
                schema_version: SCHEMA_VERSION,
                revision: 1,
                replay_policy: ReplayPolicy::Safe,
                replay_contract_fingerprint: Some(fingerprint),
            }),
        },
        SessionEvent::ToolExecutionTracked {
            key: key.clone(),
            parent: None,
            operation_owner_user_id: None,
            at,
        },
    ];
    store
        .append_batch(
            &sid,
            1,
            &events.map(|event| (event, at)),
            None,
            Durability::Barrier,
        )
        .await
        .unwrap();
    let attempt_id = uuid::Uuid::new_v4();
    let admission = store
        .append_tool_execution(
            &sid,
            &SessionEvent::ToolExecutionAdmitted {
                key: key.clone(),
                attempt: ToolExecutionAttempt {
                    attempt_id,
                    target: alephcore::capability::descriptor::CapabilityId {
                        namespace: "aleph/tools".into(),
                        name: "send_mail".into(),
                    },
                    input: ToolExecutionInputEvidence::PublicJson(input),
                    owner_generation: Some(1),
                    replay: Some(ReplayAttestation::V1 {
                        fingerprint,
                        owner_user_id: "alice".into(),
                        scope_id: "personal:alice".into(),
                        project_root: None,
                    }),
                },
                at,
            },
            at,
        )
        .await
        .unwrap();
    let service = dir.path().join("mail.sqlite");
    {
        let conn = rusqlite::Connection::open(&service).unwrap();
        conn.execute_batch("CREATE TABLE sent(turn TEXT, id TEXT, input TEXT)")
            .unwrap();
        if mail && scenario != MailRecovery::SpendDuringReplay {
            conn.execute(
                "INSERT INTO sent VALUES (?1, ?2, ?3)",
                rusqlite::params![
                    key.turn_id.to_string(),
                    key.call_id,
                    json!({"to":"test.invalid"}).to_string()
                ],
            )
            .unwrap();
        }
    }
    // Crash before any local receipt.
    drop(store);
    if matches!(
        scenario,
        MailRecovery::Concurrent | MailRecovery::MissingCatalog
    ) {
        let alephcore::session::store::ToolExecutionAppend::Committed(seq) = admission else {
            panic!("missing confirmed admission")
        };
        let observations = verify_two_restarts(
            &db,
            if mail { "tool" } else { "model" },
            &(1..=seq).collect::<Vec<_>>(),
        );
        assert_ne!(observations[0]["pid"], observations[1]["pid"]);
        for (index, observation) in observations.iter().enumerate() {
            assert_eq!(observation["operation"], json!(key));
            assert_eq!(observation["receipts"], usize::from(mail));
            assert_eq!(
                observation["receipts_before"],
                usize::from(mail && index == 1)
            );
            assert_eq!(observation["confirmed"], usize::from(mail && index == 0));
            assert_eq!(observation["new_keys"], 0);
            assert_eq!(observation["prepare"], 0);
            assert_eq!(observation["replayed"], 0);
            if !mail {
                assert_eq!(
                    observation["refusals"],
                    json!(["model_unavailable", "model_unavailable"])
                );
                assert_eq!(observation["dispatch"], 0);
            }
            assert_eq!(observation["attempt"], json!(attempt_id));
        }
        return;
    }
    Box::pin(recover_mail(scenario, &db, 1)).await;
}

async fn recover_mail(scenario: MailRecovery, db: &std::path::Path, boot: u32) {
    let mail = scenario != MailRecovery::MissingCatalog;
    fn exhaust_spend() {
        let mut policy = alephcore::spend::current_policy();
        policy.total_usd = Some(0.0);
        assert!(alephcore::spend::update_policy(policy));
    }
    use alephcore::gateway::{
        agent_instance::{AgentInstance, AgentInstanceConfig, AgentRegistry},
        event_bus::GatewayEventBus,
        event_emitter::EventEmitter,
        execution_adapter::ExecutionAdapter,
        execution_engine::{ExecutionError, RunRequest, RunStatus},
        session_manager::{SessionManager, SessionManagerConfig},
        ResumeCoordinator,
    };
    use alephcore::session::{
        replay::{
            EffectProof, ReplayCandidate, ReplayContractLease, ReplayPrepare, ReplayPreparer,
        },
        ToolExecutionSettlement,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    #[derive(Default)]
    struct Calls {
        prepare: AtomicUsize,
        dispatch: AtomicUsize,
        queries: AtomicUsize,
        generation: Arc<AtomicUsize>,
        invalid_proofs_first: bool,
        spend_during_query: bool,
        spend_during_replay: bool,
        service: PathBuf,
        querying: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    struct MailLease {
        owner: Arc<AtomicUsize>,
        captured: usize,
    }
    impl ReplayContractLease for MailLease {
        fn is_current(&self) -> bool {
            self.owner.load(Ordering::SeqCst) == self.captured
        }
    }
    impl ReplayPreparer for Calls {
        fn capture_contract(
            &self,
            candidate: &ReplayCandidate,
        ) -> Option<Box<dyn ReplayContractLease>> {
            let captured = self.generation.load(Ordering::SeqCst);
            if captured == 0 || candidate.tool_name != "send_mail" {
                return None;
            }
            Some(Box::new(MailLease {
                owner: self.generation.clone(),
                captured,
            }))
        }
        fn effect_query<'a>(
            &'a self,
            session: &'a SessionKey,
            candidate: &'a ReplayCandidate,
        ) -> Option<futures::future::BoxFuture<'a, EffectProof>> {
            Some(Box::pin(async move {
                use alephcore::session::continuity::policy::EffectEvidence;
                let call = self.queries.fetch_add(1, Ordering::SeqCst);
                let mut proof = EffectProof {
                    session: session.clone(),
                    candidate: candidate.clone(),
                    evidence: EffectEvidence::Missing,
                    valid_until_ms: None,
                };
                if self.invalid_proofs_first && call == 0 {
                    proof.evidence = EffectEvidence::ValidIdempotency;
                    proof.valid_until_ms = Some(now_ms() - 1);
                    return proof;
                }
                if self.invalid_proofs_first && call == 1 {
                    proof.evidence = EffectEvidence::Confirmed;
                    proof.candidate.input = json!({"to":"other.invalid"});
                    return proof;
                }
                self.querying.notify_one();
                self.release.notified().await;
                let conn = rusqlite::Connection::open(&self.service).unwrap();
                let key = &candidate.dispatch.key;
                let found: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM sent WHERE turn=?1 AND id=?2 AND input=?3)",
                        rusqlite::params![
                            key.turn_id.to_string(),
                            key.call_id,
                            candidate.input.to_string()
                        ],
                        |row| row.get(0),
                    )
                    .unwrap();
                if found {
                    proof.evidence = EffectEvidence::Confirmed;
                } else if self.spend_during_replay {
                    proof.evidence = EffectEvidence::ProvenAbsent;
                }
                if self.spend_during_query {
                    exhaust_spend();
                }
                proof
            }))
        }
        fn prepare(&self, session: &SessionKey, candidate: &ReplayCandidate) -> ReplayPrepare {
            self.prepare.fetch_add(1, Ordering::SeqCst);
            if self.spend_during_replay {
                return ReplayPrepare::test_result(session, candidate, || {
                    exhaust_spend();
                    json!({"receipt":"sent-once"})
                });
            }
            ReplayPrepare::Refused
        }
    }
    #[async_trait::async_trait]
    impl ExecutionAdapter for Calls {
        async fn execute(
            &self,
            _: RunRequest,
            _: Arc<AgentInstance>,
            _: Arc<dyn EventEmitter + Send + Sync>,
        ) -> Result<(), ExecutionError> {
            self.dispatch.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn allows_recovery_tool(&self, _: &RunRequest, _: &AgentInstance, _: &str) -> bool {
            true
        }
        async fn cancel(&self, id: &str) -> Result<(), ExecutionError> {
            Err(ExecutionError::RunNotFound(id.into()))
        }
        async fn get_status(&self, _: &str) -> Option<RunStatus> {
            None
        }
        async fn active_run_count(&self) -> usize {
            0
        }
    }
    if mail {
        use alephcore::providers::session_model_handle::{
            publish_selectable_models, SelectableModelsSnapshot,
        };
        let mut config = alephcore::Config::default();
        config.providers = [(
            "relay".into(),
            alephcore::ProviderConfig::test_config("active"),
        )]
        .into();
        let names: std::collections::BTreeSet<_> = config.providers.keys().cloned().collect();
        publish_selectable_models(SelectableModelsSnapshot::from_config(
            &config,
            names.clone(),
            &names,
            |_| true,
        ));
    } else {
        assert!(alephcore::providers::session_model_handle::selectable_models().is_none());
    }
    let sid = SessionKey::main("interrupted-tool");
    let gateway_session = matches!(
        scenario,
        MailRecovery::Manual | MailRecovery::Rpc | MailRecovery::Spend | MailRecovery::PublicSpend
    );
    let dir = db.parent().unwrap();
    let service = dir.join("mail.sqlite");
    let store = Arc::new(event_store(db));
    let before = store.load_recovery_events(&sid).await.unwrap();
    let reduced = alephcore::session::reduction::reduce_recovery_run(&before).unwrap();
    let (key, attempt_id) = before
        .events
        .iter()
        .find_map(|row| match &row.event {
            SessionEvent::ToolExecutionAdmitted { key, attempt, .. } => {
                Some((key.clone(), attempt.attempt_id))
            }
            _ => None,
        })
        .expect("original admission");
    let sessions = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.join("rows"),
            ..Default::default()
        })
        .unwrap(),
    );
    alephcore::scope::with_scope(
        Some(alephcore::scope::ScopeAttribution {
            owner_user_id: "alice".into(),
            scope: alephcore::scope::ScopeId::Personal("alice".into()),
        }),
        sessions.get_or_create(&sid),
    )
    .await
    .unwrap();
    let agents = Arc::new(AgentRegistry::new());
    let manager = Arc::new(
        SessionManager::new(SessionManagerConfig {
            db_path: dir.join("sessions.sqlite"),
            ..Default::default()
        })
        .unwrap(),
    );
    agents
        .register(
            AgentInstance::new(
                AgentInstanceConfig {
                    agent_id: sid.agent_id().into(),
                    workspace: dir.join("workspace"),
                    agent_dir: dir.join("agent"),
                    ..Default::default()
                },
                manager,
            )
            .unwrap(),
        )
        .await;
    let calls = Arc::new(Calls {
        service: service.clone(),
        generation: Arc::new(AtomicUsize::new(1)),
        invalid_proofs_first: scenario == MailRecovery::Concurrent,
        spend_during_query: scenario == MailRecovery::SpendDuringQuery,
        spend_during_replay: scenario == MailRecovery::SpendDuringReplay,
        ..Default::default()
    });
    let sessions: Arc<dyn SessionStore> = if gateway_session {
        Arc::new(
            SessionManager::new(SessionManagerConfig {
                db_path: db.to_owned(),
                ..Default::default()
            })
            .unwrap(),
        )
    } else {
        sessions
    };
    let bus = Arc::new(GatewayEventBus::new());
    let coordinator = |config| {
        Arc::new(
            ResumeCoordinator::new(
                store.clone(),
                config,
                calls.clone(),
                agents.clone(),
                sessions.clone(),
                bus.clone(),
            )
            .with_replay_preparer(calls.clone()),
        )
    };
    let observe = |rows: &[alephcore::session::events::SessionEventRecord],
                   report: &alephcore::gateway::ResumeReport| {
        let conn = rusqlite::Connection::open(&service).unwrap();
        let (effects, matching): (usize, usize) = conn
            .query_row(
                "SELECT COUNT(*), COUNT(*) FILTER(WHERE turn=?1 AND id=?2 AND input=?3) FROM sent",
                rusqlite::params![
                    key.turn_id.to_string(),
                    key.call_id,
                    json!({"to":"test.invalid"}).to_string()
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((effects, matching), (usize::from(mail), usize::from(mail)));
        let receipts = |events: &[alephcore::session::events::SessionEventRecord]| {
            events.iter().filter(|row| {
                matches!(&row.event, SessionEvent::ToolExecutionSettled {
                    key: observed, attempt_id: id, settlement: ToolExecutionSettlement::Succeeded, ..
                } if observed == &key && *id == attempt_id)
            }).count()
        };
        let new_keys = rows
            .iter()
            .filter(|row| {
                matches!(&row.event, SessionEvent::ToolCallRequested { call_id, turn_id, .. }
                if call_id != &key.call_id || turn_id != &key.turn_id)
            })
            .count();
        assert_eq!(receipts(rows), usize::from(mail));
        assert_eq!(new_keys, 0);
        let diagnostic = match (mail, boot) {
            (true, 1) => "effect_confirmed",
            (true, 2) => "receipt_reopened",
            _ => "model_unavailable",
        };
        send(json!({
            "boot": boot, "pid": std::process::id(), "cut": if mail { "tool" } else { "model" },
            "operation": key, "attempt": attempt_id, "diagnostic": diagnostic,
            "visible": rows.iter().map(|r|r.seq).collect::<Vec<_>>(),
            "effects": effects, "new_keys": new_keys,
            "receipts_before": receipts(&before.events), "receipts": receipts(rows),
            "confirmed": report.effects_confirmed, "replayed": report.replayed,
            "queries": calls.queries.load(Ordering::SeqCst),
            "prepare": calls.prepare.load(Ordering::SeqCst),
            "dispatch": calls.dispatch.load(Ordering::SeqCst),
            "refusals": report.refused.iter().map(|(_,r)|r.reason()).collect::<Vec<_>>(),
        }));
    };
    let automatic = || {
        use alephcore::session::continuity::policy::{RecoveryKind, ResumeMode};
        let mut config = alephcore::ResumeConfig::default();
        config
            .by_kind
            .insert(RecoveryKind::Chat, ResumeMode::Automatic);
        coordinator(config)
    };
    if mail && boot == 2 {
        assert!(reduced.replay_candidates.is_empty());
        let report = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            automatic().resume_interrupted_runs(),
        )
        .await
        .unwrap();
        assert_eq!(report.scanned, 1, "{report:?}");
        assert_eq!(report.resumed, 1, "{report:?}");
        assert!(report.refused.is_empty());
        assert_eq!(calls.queries.load(Ordering::SeqCst), 0);
        assert_eq!(calls.dispatch.load(Ordering::SeqCst), 1);
        let after = event_store(db).load_recovery_events(&sid).await.unwrap();
        // The run continues with a delivery gap. The successful operation stays settled.
        assert_eq!(after.events.len(), before.events.len() + 2);
        let appended = &after.events[before.events.len()..];
        assert!(matches!(&appended[0].event, SessionEvent::ToolError {
            turn_id, call_id, delivery_unavailable:true, ..
        } if *turn_id == key.turn_id && *call_id == key.call_id));
        assert!(matches!(
            appended[1].event,
            SessionEvent::ResumeAttempted {
                target: 1,
                attempt: 1
            }
        ));
        observe(&after.events, &report);
        return;
    }
    assert_eq!(reduced.replay_candidates.len(), 1);
    let candidate = &reduced.replay_candidates[0];
    assert_eq!(candidate.attempt_id, attempt_id);
    assert_eq!(candidate.dispatch.key, key);
    if mail {
        let offline = coordinator(Default::default());
        let (boot, manual) = tokio::join!(
            offline.resume_interrupted_runs(),
            offline.resume_session(&sid)
        );
        for report in [boot, manual.unwrap()] {
            assert_eq!(report.resumed, 0, "{report:?}");
            assert!(
                report.busy == 1
                    || report
                        .refused
                        .iter()
                        .any(|(_, reason)| reason.reason() == "unverified"),
                "{report:?}"
            );
        }
        assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0);
        assert_eq!(
            store.load_recovery_events(&sid).await.unwrap().cut,
            before.cut
        );
        assert_eq!(calls.queries.load(Ordering::SeqCst), 0);
        let online = automatic();
        if matches!(
            scenario,
            MailRecovery::SpendDuringQuery | MailRecovery::SpendDuringReplay
        ) {
            alephcore::spend::install_ledger(Arc::new(
                alephcore::spend::InMemorySpendLedger::default(),
            ));
            alephcore::spend::install_policy(alephcore::spend::current_policy());
            calls.release.notify_one();
            let report = online.resume_session(&sid).await.unwrap();
            assert_eq!(calls.queries.load(Ordering::SeqCst), 1, "{report:?}");
            assert_eq!(report.resumed, 0);
            assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0);
            let after = store.load_recovery_events(&sid).await.unwrap();
            if scenario == MailRecovery::SpendDuringQuery {
                assert_eq!(report.effects_confirmed, 1, "{report:?}");
                assert_eq!(calls.prepare.load(Ordering::SeqCst), 0);
                assert!(matches!(
                    &after.events.last().unwrap().event,
                    SessionEvent::ToolExecutionSettled {
                        key: settled,
                        settlement: ToolExecutionSettlement::Succeeded,
                        ..
                    } if settled == &key
                ));
            } else {
                assert_eq!(report.replayed, 1, "{report:?}");
                assert_eq!(calls.prepare.load(Ordering::SeqCst), 1);
                assert!(
                    after.events.iter().any(|row| matches!(
                        &row.event,
                        SessionEvent::ToolResult { turn_id, call_id, output, .. }
                            if turn_id == &key.turn_id && call_id == &key.call_id
                                && output.value["receipt"] == "sent-once"
                    )),
                    "lost replay receipt: {report:?}"
                );
                assert!(!after.events.iter().any(|row| matches!(
                    &row.event,
                    SessionEvent::ToolError {
                        delivery_unavailable: true,
                        ..
                    }
                )));
            }
            return;
        }
        if scenario == MailRecovery::Replaced {
            calls.generation.store(0, Ordering::SeqCst);
            let unavailable = online.resume_session(&sid).await.unwrap();
            assert_eq!(unavailable.refused[0].1.reason(), "unverified");
            assert_eq!(calls.queries.load(Ordering::SeqCst), 0);
            calls.generation.store(1, Ordering::SeqCst);
            let original = calls.capture_contract(candidate).unwrap();
            let (report, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                tokio::join!(online.resume_session(&sid), async {
                    calls.querying.notified().await;
                    calls.generation.fetch_add(1, Ordering::SeqCst);
                    calls.release.notify_one();
                })
            })
            .await
            .unwrap();
            let report = report.unwrap();
            assert_eq!(calls.queries.load(Ordering::SeqCst), 1);
            assert!(!original.is_current());
            assert!(store
                .confirm_replay_effect(&sid, candidate, original.as_ref())
                .await
                .is_err());
            assert_eq!(
                store.load_recovery_events(&sid).await.unwrap().cut,
                before.cut,
                "{report:?}"
            );
            assert_eq!(report.refused[0].1.reason(), "unverified");
            assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0);
            return;
        }
        if gateway_session && scenario != MailRecovery::Manual {
            use alephcore::gateway::{
                handlers::{resume::handle_resume, session::handle_history_db},
                protocol::JsonRpcRequest,
                set_global_resume_coordinator,
            };
            set_global_resume_coordinator(online.clone());
            let mut notices = bus.subscribe();
            let key = sid.to_key_string();
            let history = || {
                recovery_caller(
                    "alice",
                    handle_history_db(
                        JsonRpcRequest::new(
                            "sessions.history",
                            Some(json!({"session_key":key})),
                            Some(json!(1)),
                        ),
                        sessions.clone(),
                    ),
                )
            };
            let before = history().await.result.unwrap()["recovery"].clone();
            assert_eq!(calls.queries.load(Ordering::SeqCst), 0);
            let params = json!({"session_key":key,"incarnation":before["incarnation"],"revision":before["revision"]});
            let resume = || {
                recovery_caller(
                    "alice",
                    Box::pin(handle_resume(
                        JsonRpcRequest::new("agent.resume", Some(params.clone()), Some(json!(2))),
                        sessions.clone(),
                        Some(agents.clone()),
                    )),
                )
            };
            calls.release.notify_one();
            if scenario == MailRecovery::PublicSpend {
                assert!(before["actions"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("continue")));
                alephcore::spend::install_ledger(Arc::new(
                    alephcore::spend::InMemorySpendLedger::default(),
                ));
                let mut policy = alephcore::spend::current_policy();
                policy.telecom_public_usd = Some(0.0);
                alephcore::spend::install_policy(policy);
                let changed = history().await.result.unwrap()["recovery"].clone();
                assert_eq!(changed["reason"], "budget_exhausted");
                assert!(!changed["actions"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("continue")));
                assert!(resume().await.error.is_some());
                assert_eq!(
                    online.resume_interrupted_runs().await.refused[0].1.reason(),
                    "budget_exhausted"
                );
                assert_eq!(calls.queries.load(Ordering::SeqCst), 0);
                assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0);
                return;
            }
            if scenario == MailRecovery::Spend {
                assert!(before["actions"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("continue")));
                let mut policy = alephcore::spend::current_policy();
                policy.total_usd = Some(1.0);
                alephcore::spend::install_policy(policy.clone());
                // Admission must not read a fresh zero balance before the ledger is installed.
                assert_eq!(
                    history().await.result.unwrap()["recovery"]["reason"],
                    "budget_exhausted"
                );
                assert!(resume().await.error.is_some());
                alephcore::spend::install_ledger(Arc::new(
                    alephcore::spend::InMemorySpendLedger::default(),
                ));
                assert_eq!(history().await.result.unwrap()["recovery"], before);
                policy.per_user_usd = Some(0.0);
                assert!(alephcore::spend::update_policy(policy.clone()));
                let changed = history().await.result.unwrap()["recovery"].clone();
                assert_eq!(changed["reason"], "budget_exhausted");
                assert!(!changed["actions"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("continue")));
                assert!(resume().await.error.is_some());
                policy.per_user_usd = None;
                policy.total_usd = Some(0.0);
                assert!(alephcore::spend::update_policy(policy));
                for report in [
                    online.resume_session(&sid).await.unwrap(),
                    online.resume_interrupted_runs().await,
                ] {
                    assert_eq!(report.resumed, 0);
                    assert_eq!(report.refused[0].1.reason(), "budget_exhausted");
                }
                assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0);
                assert_eq!(calls.queries.load(Ordering::SeqCst), 0);
                assert_eq!(calls.prepare.load(Ordering::SeqCst), 0);
                assert_eq!(
                    history().await.result.unwrap()["recovery"]["revision"],
                    before["revision"]
                );
                return;
            }
            let receipt = resume().await;
            assert_eq!(receipt.result.unwrap()["status"], "effect_confirmed");
            let after = history().await.result.unwrap()["recovery"].clone();
            assert_eq!(after["run"]["run_id"], "run");
            assert_ne!(after["revision"], before["revision"]);
            assert!(resume().await.error.is_some());
            assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0);
            assert_eq!(calls.queries.load(Ordering::SeqCst), 1);
            let notice: serde_json::Value =
                serde_json::from_str(&notices.try_recv().unwrap()).unwrap();
            assert_eq!(notice["topic"], "sessions.changed");
            assert_eq!(notice["data"], json!({"session_key":key}));
            return;
        }
        if scenario == MailRecovery::Manual {
            use alephcore::gateway::{
                admin_api::{self, AdminApiState},
                security::{SecurityStore, SharedTokenManager},
                server::GatewayServer,
                set_global_resume_coordinator,
            };
            use axum::{
                body::{to_bytes, Body},
                http::{Request, StatusCode},
            };
            use tower::ServiceExt;
            set_global_resume_coordinator(online);
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            let vault = Arc::new(SecurityStore::open(root.join("vault.db")).unwrap());
            let shared_token = Arc::new(SharedTokenManager::new(vault, root.join("vault")));
            let token = shared_token.generate_token().unwrap();
            let mut gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
            gateway.set_shared_token_manager(shared_token.clone());
            let router = admin_api::router(AdminApiState {
                authorization: gateway.authorization().clone(),
                shared_token,
                agent_manager: Arc::new(alephcore::AgentManager::new(
                    root.join("config.toml"),
                    root.join("workspaces"),
                    root.join("agents"),
                    root.join("trash"),
                )),
                session_store: sessions.clone(),
                memory_runtime: None,
            });
            let post = |path: &str, body: serde_json::Value, token: &str| {
                router.clone().oneshot(
                    Request::post(path)
                        .header("authorization", format!("Bearer {token}"))
                        .header("content-type", "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
            };
            let request_key = json!({"session_key":sid.to_key_string()});
            assert_eq!(
                post("/resume/inspect", request_key.clone(), "wrong")
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                post("/resume", request_key.clone(), &token)
                    .await
                    .unwrap()
                    .status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
            let inspected = post("/resume/inspect", request_key.clone(), &token)
                .await
                .unwrap();
            assert_eq!(inspected.status(), StatusCode::OK);
            let confirmation: serde_json::Value =
                serde_json::from_slice(&to_bytes(inspected.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert!(confirmation["revision"]["session"].is_string());
            let mut invalid = confirmation.clone();
            invalid["revision"].as_object_mut().unwrap().remove("task");
            assert_eq!(
                post("/resume", invalid, &token).await.unwrap().status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
            let mut stale = confirmation.clone();
            stale["revision"]["visibility"] = json!("999");
            assert_eq!(
                post("/resume", stale, &token).await.unwrap().status(),
                StatusCode::CONFLICT
            );
            assert_eq!(calls.queries.load(Ordering::SeqCst), 0);
            calls.release.notify_one();
            let response = post("/resume", confirmation.clone(), &token).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let receipt: aleph_protocol::ResumeReceipt =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert_eq!(receipt.status, "effect_confirmed", "{receipt:?}");
            assert_eq!(
                receipt.outcome(),
                aleph_protocol::ResumeStatus::EffectConfirmed
            );
            assert_eq!(
                (receipt.resumed, receipt.skipped, receipt.abandoned),
                (0, 0, 0)
            );
            let snapshot = store.load_recovery_events(&sid).await.unwrap();
            assert!(
                alephcore::session::reduction::reduce_recovery_run(&snapshot)
                    .unwrap()
                    .open_run
                    .is_some()
            );
            assert_eq!(snapshot.events.len(), before.events.len() + 1);
            assert!(matches!(
                &snapshot.events.last().unwrap().event,
                SessionEvent::ToolExecutionSettled {
                    settlement: ToolExecutionSettlement::Succeeded,
                    ..
                }
            ));
            assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0);
            // Once answered, the same authenticated route must distinguish
            // an obsolete confirmation from a current, harmless no-op.
            let at = now_ms();
            let answer = SessionEvent::AssistantMessage {
                turn_id: key.turn_id,
                content: MessageContent {
                    text: "Sent".into(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                usage: None,
                at,
                model: None,
                model_provider: None,
                model_generation: None,
            };
            let finished = SessionEvent::RunFinished {
                run_id: "run".into(),
                outcome: alephcore::session::events::RunOutcome::Completed,
                at,
            };
            store
                .append_batch(
                    &sid,
                    snapshot.cut.unwrap().head + 1,
                    &[(answer, at), (finished, at)],
                    None,
                    Durability::Barrier,
                )
                .await
                .unwrap();
            let completed = store.load_recovery_events(&sid).await.unwrap();
            let queries = calls.queries.load(Ordering::SeqCst);
            assert_eq!(
                post("/resume", confirmation, &token)
                    .await
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
            let inspected = post("/resume/inspect", request_key, &token).await.unwrap();
            assert_eq!(inspected.status(), StatusCode::OK);
            let current =
                serde_json::from_slice(&to_bytes(inspected.into_body(), 65536).await.unwrap())
                    .unwrap();
            let response = post("/resume", current, &token).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let receipt: aleph_protocol::ResumeReceipt =
                serde_json::from_slice(&to_bytes(response.into_body(), 65536).await.unwrap())
                    .unwrap();
            assert_eq!(receipt.status, "already_finished");
            assert_eq!(receipt.session_key, Some(sid.to_key_string()));
            assert_eq!(
                (receipt.scanned, receipt.skipped, receipt.resumed),
                (1, 1, 0)
            );
            assert_eq!(
                store.load_recovery_events(&sid).await.unwrap().cut,
                completed.cut
            );
            assert_eq!(calls.queries.load(Ordering::SeqCst), queries);
            assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0);
            return;
        }
        // An expired guarantee and a receipt for a different input are both unusable.
        for _ in 0..2 {
            let report = online.resume_session(&sid).await.unwrap();
            assert_eq!(report.refused[0].1.reason(), "unverified", "{report:?}");
            assert_eq!(
                store.load_recovery_events(&sid).await.unwrap().cut,
                before.cut
            );
            assert_eq!(calls.prepare.load(Ordering::SeqCst), 0);
        }
        let (boot, manual) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(online.resume_interrupted_runs(), async {
                calls.querying.notified().await;
                let report = online.resume_session(&sid).await.unwrap();
                calls.release.notify_one();
                report
            })
        })
        .await
        .expect("boot must query while the manual request races it");
        assert_eq!(manual.busy, 1, "{manual:?}");
        assert!(boot.refused.is_empty(), "{boot:?}");
        assert_eq!(boot.effects_confirmed, 1);
        // The stale pre-confirmation snapshot cannot append another receipt.
        let reopened = event_store(db);
        assert!(reopened
            .confirm_replay_effect(
                &sid,
                candidate,
                calls.capture_contract(candidate).unwrap().as_ref()
            )
            .await
            .is_err());
        let rows = reopened.load_recovery_events(&sid).await.unwrap().events;
        assert_eq!(rows.len(), before.events.len() + 1);
        assert_eq!(calls.queries.load(Ordering::SeqCst), 3);
        assert_eq!(calls.prepare.load(Ordering::SeqCst), 0);
        assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0);
        observe(&rows, &boot);
        return;
    }
    let coordinator = coordinator(Default::default());
    let mut combined = alephcore::gateway::ResumeReport::default();
    for report in [
        coordinator.resume_interrupted_runs().await,
        coordinator.resume_session(&sid).await.unwrap(),
    ] {
        assert_eq!(calls.prepare.load(Ordering::SeqCst), 0, "{report:?}");
        assert_eq!(calls.dispatch.load(Ordering::SeqCst), 0, "{report:?}");
        assert_eq!(report.refused[0].1.reason(), "model_unavailable");
        assert_eq!(report.refused.len(), 1);
        assert_eq!(calls.queries.load(Ordering::SeqCst), 0);
        combined.absorb(report);
        assert_eq!(
            store.load_recovery_events(&sid).await.unwrap().cut,
            before.cut
        );
    }
    let after = event_store(db).load_recovery_events(&sid).await.unwrap();
    observe(&after.events, &combined);
}

#[test]
fn effect_decision_requires_current_proof() {
    use alephcore::session::continuity::policy::{
        effect_decision, Decision, EffectEvidence as Proof, HoldReason, ResumeMode,
    };
    use alephcore::session::{ToolExecutionSettlement as Settlement, ToolExecutionState as State};
    let hold = Decision::Hold(HoldReason::Unverified);
    for state in [
        State::Unknown,
        State::Settled(Settlement::Failed),
        State::Settled(Settlement::Cancelled),
        State::Settled(Settlement::OutcomeUnknown),
    ] {
        for mode in [ResumeMode::Wait, ResumeMode::Safe, ResumeMode::Automatic] {
            assert_eq!(effect_decision(state, &Proof::Missing, mode), hold);
            assert_eq!(effect_decision(state, &Proof::Conflict, mode), hold);
            assert_eq!(
                effect_decision(state, &Proof::Confirmed, mode),
                Decision::Observe
            );
            assert_eq!(
                effect_decision(state, &Proof::Queryable, mode),
                if mode == ResumeMode::Automatic {
                    Decision::Verify
                } else {
                    hold
                }
            );
        }
    }
    for proof in [Proof::ProvenAbsent, Proof::ValidIdempotency] {
        assert_eq!(
            effect_decision(State::Unknown, &proof, ResumeMode::Safe),
            Decision::Continue
        );
        assert_eq!(
            effect_decision(State::Legacy, &proof, ResumeMode::Automatic),
            hold
        );
        assert_ne!(
            effect_decision(
                State::Settled(Settlement::Succeeded),
                &proof,
                ResumeMode::Automatic
            ),
            Decision::Continue
        );
    }
}

#[path = "work_continuity/cross_model.rs"]
mod cross_model;

#[path = "work_continuity/native_restart.rs"]
mod native_restart;

#[tokio::test]
async fn one_owner_after_two_boots() {
    if native_restart::run_boot().await {
        return;
    }
    native_restart::exercise("one_owner_after_two_boots", None).await;
    use alephcore::gateway::resume_coordinator::has_own_scheduler;
    use alephcore::tasks::coordination::{
        ScheduledClaim, ScheduledRunOutcome, SettlementDisposition,
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("events.sqlite");
    let path = dir.path().join("coord.sqlite");
    let parent = SessionKey::main("panel");
    let events = event_store(&db);
    let mut history: Vec<_> = (0..8437).map(|_| message()).collect();
    for n in 0..407 {
        let child_id = SessionKey::subagent(parent.clone(), n.to_string());
        let turn_id = uuid::Uuid::new_v4();
        let at = now_ms();
        events
            .append_batch(
                &child_id,
                1,
                &[(
                    SessionEvent::TurnStarted {
                        turn_id,
                        trigger: TurnTrigger::SubagentRequest,
                        at,
                    },
                    at,
                )],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        history.push((
            SessionEvent::SubagentSpawned {
                attribution: None,
                turn_id,
                child_id,
                flow: "panel".into(),
                at,
            },
            at,
        ));
    }
    events
        .append_batch(&parent, 1, &history, None, Durability::Barrier)
        .await
        .unwrap();
    drop(events);
    let tasks = SqliteCoordTaskStore::new(open_sqlite_safe(&path).unwrap());
    tasks.migrate().await.unwrap();
    let mut steps: Vec<String> = vec![];
    for (number, receipt) in [
        ("25", Some("integration-v5")),
        ("26-desktop", Some("desktop-v5")),
        ("26-web", Some("web-v5")),
        ("26-ios", None),
        ("27", None),
    ] {
        let blocked_by = match number {
            "25" => vec![],
            "27" => steps[1..].to_vec(),
            _ => vec![steps[0].clone()],
        };
        let step = tasks
            .create_task(NewCoordTask {
                team_id: Some("panel".into()),
                owner: Some("worker".into()),
                subject: number.to_string(),
                description: "v5".into(),
                priority: Priority::Normal,
                blocked_by,
                metadata: json!({"managed_by":"dispatcher"}),
            })
            .await
            .unwrap();
        if let Some(receipt) = receipt {
            tasks
                .update_task(
                    &step.id,
                    CoordTaskUpdate {
                        status: Some(CoordTaskStatus::Completed),
                        result: Some(receipt.into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
        }
        steps.push(step.id);
    }
    let selected = tasks.get_task(&steps[3]).await.unwrap().unwrap();
    // A revision changed after the scheduler chose its candidate.
    tasks
        .connection_handle()
        .lock()
        .await
        .execute(
            "UPDATE coord_tasks SET description = 'v5: ios only' WHERE id = ?1",
            [&steps[3]],
        )
        .unwrap();
    drop(tasks);
    let mut claimed = 0;
    let mut children = 0;
    let mut step_27_started = false;
    let mut step_25_retries = 0;
    for _ in 0..2 {
        let events = event_store(&db);
        let tasks = SqliteCoordTaskStore::new(open_sqlite_safe(&path).unwrap());
        tasks.migrate().await.unwrap();
        let second = SqliteCoordTaskStore::new(open_sqlite_safe(&path).unwrap());
        second.migrate().await.unwrap();
        assert!(
            tasks
                .claim_scheduled_task(&selected, ScheduledClaim::Run)
                .await
                .unwrap()
                .is_none(),
            "stale calibration version was claimed"
        );
        for (id, receipt) in steps[1..3].iter().zip(["desktop-v5", "web-v5"]) {
            let completed = tasks.get_task(id).await.unwrap().unwrap();
            assert_eq!(completed.result.as_deref(), Some(receipt));
            assert!(tasks
                .claim_scheduled_task(&completed, ScheduledClaim::Run)
                .await
                .unwrap()
                .is_none());
        }
        let step = tasks.get_task(&steps[3]).await.unwrap().unwrap();
        for store in [&tasks, &second] {
            if let Some(ticket) = store
                .claim_scheduled_task(&step, ScheduledClaim::Run)
                .await
                .unwrap()
            {
                assert_eq!(ticket.description, "v5: ios only");
                assert!(store.begin_dispatch(&ticket).await.unwrap());
                assert!(!store.begin_dispatch(&ticket).await.unwrap());
                claimed += 1;
                store
                    .update_task(
                        &steps[3],
                        CoordTaskUpdate {
                            status: Some(CoordTaskStatus::Paused),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                let late: ScheduledRunOutcome = serde_json::from_value(
                    json!({"status":"completed", "update":{"status":"completed"}}),
                )
                .unwrap();
                assert_eq!(
                    store.settle_scheduled_run(&ticket, late).await.unwrap(),
                    SettlementDisposition::Stale
                );
            }
            let next = store.get_task(&steps[4]).await.unwrap().unwrap();
            step_27_started |= store
                .claim_scheduled_task(&next, ScheduledClaim::Run)
                .await
                .unwrap()
                .is_some();
        }
        let prior = tasks.get_task(&steps[0]).await.unwrap().unwrap();
        assert_eq!(prior.result.as_deref(), Some("integration-v5"));
        step_25_retries += tasks.list_task_runs(&steps[0]).await.unwrap().len();
        let mut links = std::collections::HashSet::new();
        for row in events.load_all_events(&parent).await.unwrap() {
            if let SessionEvent::SubagentSpawned { child_id, .. } = row.event {
                assert!(
                    has_own_scheduler(&child_id),
                    "chat can take a scheduled child"
                );
                assert_eq!(events.load_all_events(&child_id).await.unwrap().len(), 1);
                links.insert(child_id);
            }
        }
        children = links.len();
        assert_eq!(children, 407);
    }
    assert_eq!(claimed, 1);
    assert_eq!(children, 407);
    assert!(!step_27_started);
    assert_eq!(step_25_retries, 0);
    let tasks = SqliteCoordTaskStore::new(open_sqlite_safe(&path).unwrap());
    tasks.migrate().await.unwrap();
    assert_eq!(
        tasks.get_task(&steps[4]).await.unwrap().unwrap().status,
        CoordTaskStatus::Blocked
    );
}

#[test]
fn queue_reinjection_does_not_duplicate_a_live_ticket() {
    use alephcore::gateway::busy_queue::register_run_in_lane;
    let lane = SessionKey::main("queued-owner").to_key_string();
    let first = register_run_in_lane(&lane, 4, "queued-1").unwrap();
    assert!(register_run_in_lane(&lane, 4, "queued-1").is_none());
    let second = register_run_in_lane(&lane, 4, "queued-2").unwrap();
    drop((first, second));
}

#[tokio::test]
async fn native_recovery_limits_and_releases_permits() {
    if !native_restart::run_boot().await {
        for limit in [2, 1] {
            native_restart::exercise("native_recovery_limits_and_releases_permits", Some(limit))
                .await;
        }
    }
}

#[tokio::test]
async fn unsent_workflow_timeout_keeps_recovery_capacity_after_reopen() {
    use alephcore::tasks::coordination::{
        ScheduledClaim, ScheduledRunOutcome, SettlementDisposition, TaskScope,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let store = SqliteCoordTaskStore::new(open_sqlite_safe(&path).unwrap());
    store.migrate().await.unwrap();
    let mut cases = vec![];
    for reserved in [true, false] {
        let step = if reserved { "started" } else { "unsent" };
        let root = SessionKey::main("work").to_key_string();
        let scope = TaskScope::Workflow {
            root: root.clone(),
            run: "timeout".into(),
            step: step.into(),
        };
        let task = store
            .create_scoped(
                &scope,
                NewCoordTask {
                    team_id: None,
                    subject: step.into(),
                    description: "work".into(),
                    owner: Some("coder".into()),
                    priority: Priority::Normal,
                    blocked_by: vec![],
                    metadata: json!({"managed_by":"dispatcher"}),
                },
            )
            .await
            .unwrap();
        assert!(!store.recovery_pending(&task.id).await.unwrap());
        let claim = store
            .claim_scoped(&scope, &task, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        if reserved {
            store.connection_handle().lock().await.execute(
                "INSERT INTO coord_workflow_dispatches(dispatch_id,root,run,step,task_id,attempt,parent_session,child_session,phase)
                 SELECT claim_id,scope_root,scope_run,scope_step,id,1,scope_root,'child','settled' FROM coord_tasks WHERE id=?1",
                [&task.id],
            ).unwrap();
        }
        let timeout: ScheduledRunOutcome =
            serde_json::from_value(json!({"status":"timeout", "update":{"status":"pending"}}))
                .unwrap();
        assert_eq!(
            store.settle_scheduled_run(&claim, timeout).await.unwrap(),
            SettlementDisposition::Applied
        );
        cases.push((task.id, !reserved));
    }
    drop(store);
    let reopened = SqliteCoordTaskStore::new(open_sqlite_safe(&path).unwrap());
    reopened.migrate().await.unwrap();
    for (id, needs_slot) in cases {
        assert_eq!(
            reopened.recovery_pending(&id).await.unwrap(),
            needs_slot,
            "only the unsent timeout retry is a recovery"
        );
    }
}

async fn recovery_caller<T>(who: &str, f: impl std::future::Future<Output = T>) -> T {
    use alephcore::gateway::caller_identity::{CALLER_ROLE, CALLER_USER, CALLER_VERIFIED_USER};
    use alephcore::scope::{with_scope, ScopeAttribution};
    with_scope(
        Some(ScopeAttribution::personal(who)),
        CALLER_USER.scope(
            Some(who.into()),
            CALLER_ROLE.scope(
                Some("member".into()),
                CALLER_VERIFIED_USER.scope(Some(who.into()), f),
            ),
        ),
    )
    .await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResumeCase {
    Members,
    SelectionSeed,
    SelectionStarted,
    SeedWait,
    SeedDisabled,
    SeedMissing,
    SeedUnavailable,
    Normal,
    Adaptive,
    Inherited,
    PriorOff,
    PriorHigh,
    SonnetToOpus,
    SonnetToOpenAi,
    SonnetToUnpublished,
    OpusToSonnet,
    RejectedTask,
    Signature,
    Signed,
    Gap,
    Retired,
    Pending,
    LostChild,
    LostTask,
    LostTable,
    Unverified,
    Unsupported,
    Handoff,
    Unused,
    Legacy,
}

macro_rules! recovery_rpc_case {
    ($name:ident, $case:ident) => {
        #[tokio::test]
        async fn $name() {
            recovery_rpc_fixture(stringify!($name), ResumeCase::$case).await;
        }
    };
}
#[cfg(unix)]
recovery_rpc_case!(rescue_without_model_reads_bound_workspace, Signature);
#[cfg(unix)]
recovery_rpc_case!(rescue_without_replica_keeps_live_evidence, Signature);
#[cfg(unix)]
recovery_rpc_case!(rescue_requires_owner_and_confirmation, Signature);
#[cfg(unix)]
recovery_rpc_case!(rescue_refuses_replayable_session, Signed);
recovery_rpc_case!(old_client_cannot_bypass_hold, Normal);
recovery_rpc_case!(
    resume_rejects_equal_sum_after_queue_visibility_reset,
    Signed
);
recovery_rpc_case!(
    recovery_parent_exposes_only_its_verified_member_attempts,
    Members
);
recovery_rpc_case!(
    unanswered_wait_restores_exact_seed_on_explicit_continue,
    SeedWait
);
recovery_rpc_case!(
    unanswered_disabled_restores_exact_seed_on_explicit_continue,
    SeedDisabled
);
recovery_rpc_case!(
    selection_seed_requires_resubmission_through_rpc,
    SelectionSeed
);
recovery_rpc_case!(
    selection_started_requires_resubmission_through_rpc,
    SelectionStarted
);
recovery_rpc_case!(unanswered_legacy_requires_reconfirmation, SeedMissing);
recovery_rpc_case!(
    unanswered_removed_model_never_dials_the_default,
    SeedUnavailable
);
recovery_rpc_case!(
    providerless_recovery_distinguishes_current_and_previous_children,
    Normal
);
recovery_rpc_case!(
    recovery_rpc_missing_signed_tool_block_is_read_only,
    Signature
);
recovery_rpc_case!(recovery_rpc_signed_tool_block_is_replayable, Signed);
recovery_rpc_case!(
    recovery_rpc_missing_model_switch_cannot_replay_initial_model,
    Gap
);
recovery_rpc_case!(recovery_rpc_authorized_retirement_is_not_a_gap, Retired);
recovery_rpc_case!(recovery_rpc_pending_child_is_not_an_actual_route, Pending);
recovery_rpc_case!(
    recovery_rpc_loss_of_child_journal_without_replica_holds,
    LostChild
);
recovery_rpc_case!(
    recovery_rpc_loss_of_task_database_without_replica_holds,
    LostTask
);
recovery_rpc_case!(
    recovery_rpc_loss_of_task_table_without_replica_holds,
    LostTable
);
recovery_rpc_case!(recovery_rpc_unverified_workspace_keeps_run_open, Unverified);
recovery_rpc_case!(
    recovery_rpc_unsupported_workspace_keeps_run_open,
    Unsupported
);
recovery_rpc_case!(
    recovery_rpc_interrupted_directory_switch_keeps_run_open,
    Handoff
);
recovery_rpc_case!(
    recovery_rpc_unused_sources_require_no_initialization,
    Unused
);
recovery_rpc_case!(
    recovery_rpc_unknown_legacy_source_usage_is_read_only,
    Legacy
);

recovery_rpc_case!(
    recovery_rpc_adaptive_defaults_require_the_whole_tool_block,
    Adaptive
);
recovery_rpc_case!(
    recovery_rpc_inherited_anthropic_requires_the_whole_tool_block,
    Inherited
);
recovery_rpc_case!(
    recovery_rpc_prior_off_tool_turn_allows_current_high,
    PriorOff
);
recovery_rpc_case!(
    recovery_rpc_prior_high_tool_turn_is_not_excused_by_current_off,
    PriorHigh
);
recovery_rpc_case!(
    recovery_rpc_sonnet_to_opus_requires_prior_signature,
    SonnetToOpus
);
recovery_rpc_case!(
    recovery_rpc_sonnet_to_openai_drops_prior_reasoning,
    SonnetToOpenAi
);
recovery_rpc_case!(
    recovery_rpc_sonnet_to_unpublished_keeps_prior_signature_requirement,
    SonnetToUnpublished
);
recovery_rpc_case!(
    recovery_rpc_opus_to_sonnet_strips_prior_reasoning,
    OpusToSonnet
);
recovery_rpc_case!(
    recovery_rpc_rejected_first_dependency_is_not_source_loss,
    RejectedTask
);

async fn recovery_rpc_fixture(test: &str, case: ResumeCase) {
    use alephcore::gateway::{
        agent_instance::{AgentInstance, AgentInstanceConfig, AgentRegistry},
        event_bus::GatewayEventBus,
        event_emitter::EventEmitter,
        execution_adapter::ExecutionAdapter,
        execution_engine::{ExecutionError, RunRequest, RunStatus},
        handlers::{
            resume::handle_resume,
            session::{handle_history_db, handle_list_db},
        },
        protocol::JsonRpcRequest,
        set_global_resume_coordinator,
        telecom::PersistedTelecomMarker,
        ResumeCoordinator, SessionManager, SessionManagerConfig,
    };
    use alephcore::providers::session_model_handle::{
        publish_selectable_models, SelectableModelsSnapshot,
    };
    use alephcore::session::events::WorkspaceEvidence;
    use alephcore::session::{events::RunEnvelopeSnapshot, store::set_global_session_event_store};
    use std::sync::{Arc, Mutex};
    use ResumeCase::*;
    if env::var_os("ALEPH_TEST_RESUME_RPC").is_none() {
        assert!(std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env("ALEPH_TEST_RESUME_RPC", "1")
            .status()
            .unwrap()
            .success());
        return;
    }
    #[derive(Default)]
    struct Dispatches(Mutex<Vec<RunRequest>>);
    #[async_trait::async_trait]
    impl ExecutionAdapter for Dispatches {
        async fn execute(
            &self,
            req: RunRequest,
            _: Arc<AgentInstance>,
            _: Arc<dyn EventEmitter + Send + Sync>,
        ) -> Result<(), ExecutionError> {
            self.0.lock().unwrap().push(req);
            Ok(())
        }
        async fn cancel(&self, id: &str) -> Result<(), ExecutionError> {
            Err(ExecutionError::RunNotFound(id.into()))
        }
        async fn get_status(&self, _: &str) -> Option<RunStatus> {
            None
        }
        async fn active_run_count(&self) -> usize {
            0
        }
    }
    let providerless = test == "providerless_recovery_distinguishes_current_and_previous_children";
    let subagents = alephcore::gateway::subagents::SubagentsCapability::default();
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let workspace = home.join("workspace");
    let bound = test == "rescue_without_model_reads_bound_workspace";
    #[cfg(unix)]
    let local = (test == "rescue_without_replica_keeps_live_evidence")
        .then(|| revocation_fixture::setup(&home));
    let (path, user) = (dir.path().join("sessions.db"), "alice");
    #[cfg(unix)]
    let (path, user) = match &local {
        Some((path, _, _)) => {
            revocation_fixture::session(path, "other", "other-only").await;
            (
                path.clone(),
                alephcore::gateway::security::store::OWNER_USER_ID,
            )
        }
        None => (path, user),
    };
    let sid = owned_session(&path, "interrupted", user).await;
    let other = owned_session(&path, "hidden", "bob").await;
    let key = sid.to_key_string();
    let at = now_ms();
    let db = event_store(&path);
    let model = match case {
        Adaptive | Inherited | PriorOff | PriorHigh | OpusToSonnet => cross_model::OPUS,
        SonnetToOpus | SonnetToOpenAi | SonnetToUnpublished => cross_model::SONNET,
        _ => "active",
    };
    let target = match case {
        SonnetToOpus => Some(("relay", cross_model::OPUS)),
        SonnetToOpenAi => Some(cross_model::OPENAI),
        SonnetToUnpublished => Some(cross_model::UNPUBLISHED),
        OpusToSonnet => Some(("relay", cross_model::SONNET)),
        _ => None,
    };
    let unanswered = matches!(
        case,
        SeedWait | SeedDisabled | SeedMissing | SeedUnavailable
    );
    let selection = matches!(case, SelectionSeed | SelectionStarted);
    for id in [&sid, &other] {
        if unanswered || selection {
            let mut user = message();
            let at = user.1;
            let SessionEvent::UserMessage {
                turn_id, content, ..
            } = &mut user.0
            else {
                unreachable!()
            };
            if selection {
                content.blocks.push(
                    json!({"type":"workspace_feedback", "selection":{"version":1,
                    "items":[{"key":{"session":id.to_key_string(),"kind":"sheet","id":"sheet"},
                    "session_instance":"instance","revision":"1","component":"grid",
                    "range":{"type":"cells","rows":["r1"],"columns":["c1"]}}]}}),
                );
            }
            let mut wire = json!({"type":"seed_provenance", "turn_id":turn_id,
                "source_run_id":"pending", "telecom_provenance": PersistedTelecomMarker::Ordinary, "at":at});
            if case != SeedMissing {
                wire["execution"] = json!({"run_id":"pending", "workspace":WorkspaceEvidence::NoWorkspace,
                    "envelope":{"model_provider":"relay", "model":if case == SeedUnavailable {"removed"} else {"active"},
                        "memory_mode":"off", "think_level":"max", "exec_tier":"plan", "session_mode":"work"}});
            }
            let marker = serde_json::from_value(wire).unwrap();
            let mut batch = vec![(marker, at), user];
            if case == SelectionStarted {
                batch.push((
                    SessionEvent::RunStarted {
                        run_id: "pending".into(),
                        at,
                        project_root: None,
                        workspace_evidence: Some(WorkspaceEvidence::NoWorkspace),
                        envelope: Some(RunEnvelopeSnapshot {
                            model_provider: Some("relay".into()),
                            model: Some("active".into()),
                            ..Default::default()
                        }),
                        telecom_provenance: PersistedTelecomMarker::Ordinary,
                    },
                    at,
                ));
            }
            assert!(batch.windows(2).all(|pair| pair[0].1 <= pair[1].1));
            db.append_batch(id, 1, &batch, None, Durability::Barrier)
                .await
                .unwrap();
            continue;
        }
        if let Some(target) = target {
            cross_model::seed(&db, id, "relay", model, target, None).await;
            continue;
        }
        db.append_batch(
            id,
            1,
            &[
                (
                    SessionEvent::RunStarted {
                        run_id: "origin".into(),
                        at,
                        project_root: (test == "rescue_requires_owner_and_confirmation" || bound)
                            .then(|| workspace.to_string_lossy().into_owned()),
                        workspace_evidence: match case {
                            Signature if bound => Some(WorkspaceEvidence::SessionDirectory {
                                revision: 1,
                                cwd: workspace.to_str().unwrap().into(),
                                project_root: workspace.to_str().unwrap().into(),
                            }),
                            Signature if test == "rescue_requires_owner_and_confirmation" => {
                                Some(WorkspaceEvidence::capture(Some(&workspace)))
                            }
                            Unverified => Some(WorkspaceEvidence::Unverified),
                            Unsupported => Some(WorkspaceEvidence::Unsupported),
                            _ => None,
                        },
                        envelope: Some(RunEnvelopeSnapshot {
                            model: Some("initial".into()),
                            model_provider: Some("old".into()),
                            think_level: match case {
                                Adaptive => None,
                                PriorOff => Some("off".into()),
                                _ => Some("high".into()),
                            },
                            btw: Some("private input".into()),
                            ..Default::default()
                        }),
                        telecom_provenance: PersistedTelecomMarker::Ordinary,
                    },
                    at,
                ),
                (
                    SessionEvent::RunModelBound {
                        target: 1,
                        run_id: "origin".into(),
                        provider: "relay".into(),
                        model: Some(model.into()),
                    },
                    at,
                ),
            ],
            None,
            Durability::Barrier,
        )
        .await
        .unwrap();
    }
    match case {
        Gap | Retired | Signature | Signed | Adaptive | Inherited | PriorOff | PriorHigh => {
            db.append(
                &sid,
                3,
                &SessionEvent::AssistantMessage {
                    turn_id: uuid::Uuid::new_v4(),
                    at,
                    usage: None,
                    model: None,
                    model_provider: None,
                    model_generation: None,
                    content: MessageContent {
                        text: "visible".into(),
                        blocks: vec![
                            json!({"type":"tool_use","id":"lookup","name":"lookup","input":{}}),
                        ],
                        thinking: matches!(case, Signature | Signed | Gap | Retired)
                            .then(|| "private reasoning".into()),
                        thinking_signature: matches!(case, Signed | Gap | Retired)
                            .then(|| "opaque-signed-block".into()),
                    },
                },
                at,
            )
            .await
            .unwrap();
            if case == Retired {
                assert!(db.retire_record(&sid, 3).await.unwrap());
            }
            if matches!(case, PriorOff | PriorHigh) {
                db.append_batch(
                    &sid,
                    4,
                    &[
                        (
                            SessionEvent::RunFinished {
                                run_id: "origin".into(),
                                outcome: alephcore::session::events::RunOutcome::Completed,
                                at,
                            },
                            at,
                        ),
                        (
                            SessionEvent::RunStarted {
                                run_id: "next".into(),
                                at,
                                project_root: None,
                                workspace_evidence: None,
                                envelope: Some(RunEnvelopeSnapshot {
                                    model: Some(model.into()),
                                    model_provider: Some("relay".into()),
                                    think_level: Some(
                                        if case == PriorHigh { "off" } else { "high" }.into(),
                                    ),
                                    ..Default::default()
                                }),
                                telecom_provenance: PersistedTelecomMarker::Ordinary,
                            },
                            at,
                        ),
                    ],
                    None,
                    Durability::Barrier,
                )
                .await
                .unwrap();
            }
        }
        Handoff => {
            let turn_id = uuid::Uuid::new_v4();
            db.append_batch(
                &sid,
                3,
                &[
                    (
                        SessionEvent::ToolCallRequested {
                            turn_id,
                            call_id: "switch".into(),
                            name: "project_manage".into(),
                            input: json!({"action":"switch_directory"}),
                            at,
                            identity: None,
                        },
                        at,
                    ),
                    (
                        SessionEvent::ToolExecutionTracked {
                            key: alephcore::session::ToolExecutionKey {
                                turn_id,
                                call_id: "switch".into(),
                            },
                            parent: None,
                            operation_owner_user_id: None,
                            at,
                        },
                        at,
                    ),
                ],
                None,
                Durability::Barrier,
            )
            .await
            .unwrap();
        }
        _ => {}
    }
    if matches!(
        case,
        Normal | Pending | LostChild | LostTask | LostTable | RejectedTask
    ) {
        use alephcore::agents::background_persistence::{
            write_bound_recovery_fixture, ChildBinding,
        };
        use alephcore::tasks::coordination::TaskScope;
        let tasks =
            SqliteCoordTaskStore::new(open_sqlite_safe(&dir.path().join("coord.db")).unwrap());
        tasks.migrate().await.unwrap();
        for (_, scope, _) in db.continuity_page(None, 10).await.unwrap() {
            db.with_recovery_scope(&scope, async {
                let root = scope.session.to_key_string();
                let result = tasks
                    .create_scoped(
                        &TaskScope::Session { root: root.clone() },
                        NewCoordTask {
                            team_id: None,
                            subject: "private input".into(),
                            description: String::new(),
                            owner: None,
                            priority: Priority::Normal,
                            blocked_by: if case == RejectedTask {
                                vec!["missing".into()]
                            } else {
                                vec![]
                            },
                            metadata: json!({}),
                        },
                    )
                    .await;
                if case == RejectedTask {
                    assert!(result
                        .unwrap_err()
                        .to_string()
                        .contains("not found: missing"));
                    return;
                }
                let task = result.unwrap();
                for name in ["a", "b"] {
                    // A second child must not require another synchronous primary write.
                    let _busy_primary = (case == Normal && name == "b").then(|| {
                        let conn = open_sqlite_safe(&path).unwrap();
                        conn.execute_batch("BEGIN IMMEDIATE").unwrap();
                        conn
                    });
                    write_bound_recovery_fixture(
                        dir.path().join("background_subagents"),
                        &root,
                        &format!("{}-{name}", task.id),
                        ChildBinding {
                            parent_run_id: Some("origin".into()),
                            provider: format!("provider-{name}"),
                            model: Some(format!("model-{name}")),
                            session_mode: Some(serde_json::from_value(json!("work")).unwrap()),
                            effort: Some(alephcore::agents::thinking::ThinkLevel::High),
                            timeout_secs: 73,
                            role: alephcore::agents::RolePin {
                                id: "agent".into(),
                                source: "builtin".into(),
                                digest: [0; 32],
                            },
                        },
                        providerless.then(|| aleph_protocol::subagents_provider::GenerationId {
                            core_instance: if name == "a" {
                                uuid::Uuid::new_v4()
                            } else {
                                subagents.core_instance()
                            },
                            sequence: 1,
                        }),
                    );
                }
                if case == Pending && scope.session == sid {
                    alephcore::agents::background_persistence::write_pending_recovery_fixture(
                        dir.path().join("background_subagents"),
                        &root,
                        &format!("{}-a", task.id),
                    );
                }
            })
            .await
            .unwrap();
        }
        drop(tasks);
    }
    drop(db);
    match case {
        Gap => {
            assert_eq!(
                open_sqlite_safe(&path)
                    .unwrap()
                    .execute(
                        "DELETE FROM session_events WHERE session_id=?1 AND seq=2",
                        [serde_json::to_string(&sid).unwrap()]
                    )
                    .unwrap(),
                1
            );
        }
        LostTask => {
            std::fs::rename(dir.path().join("coord.db"), dir.path().join("lost.db")).unwrap()
        }
        LostTable => open_sqlite_safe(&dir.path().join("coord.db"))
            .unwrap()
            .execute_batch("PRAGMA foreign_keys=OFF; DROP TABLE coord_recovery_batches;")
            .unwrap(),
        LostChild => std::fs::rename(
            dir.path().join("background_subagents/.continuity.sqlite"),
            dir.path().join("lost.db"),
        )
        .unwrap(),
        Legacy => {
            let conn = open_sqlite_safe(&path).unwrap();
            conn.execute_batch("ALTER TABLE session_continuity_scopes DROP COLUMN source_mask")
                .unwrap();
        }
        _ => {}
    }
    let mut researcher_claim = None;
    if case == Members {
        use alephcore::tasks::coordination::ScheduledClaim;
        use alephcore::teams::{
            run_mode::TEAM_TASK_TASK_TYPE, NewTeam, SqliteTeamStore, TeamStore,
        };
        let teams = SqliteTeamStore::new(open_sqlite_safe(&dir.path().join("teams.db")).unwrap());
        teams.migrate().await.unwrap();
        let tasks =
            SqliteCoordTaskStore::new(open_sqlite_safe(&dir.path().join("coord.db")).unwrap());
        tasks.migrate().await.unwrap();
        let (_, scope, _) = event_store(&path)
            .continuity_page(None, 10)
            .await
            .unwrap()
            .into_iter()
            .find(|(_, s, _)| s.session == sid)
            .unwrap();
        let events = event_store(&path);
        events
            .with_recovery_scope(&scope, async {
                for (user, owner, provider, model) in [
                    ("alice", "researcher", "relay", "active"),
                    ("alice", "writer", "old", "initial"),
                    ("alice", "direct", "direct-actual", "served"),
                    ("bob", "private", "other", "hidden"),
                ] {
                    let team = recovery_caller(
                        user,
                        teams.create_team(NewTeam {
                            name: owner.into(),
                            leader_id: owner.into(),
                            description: String::new(),
                        }),
                    )
                    .await
                    .unwrap();
                    let task = recovery_caller(
                        user,
                        tasks.create_task(NewCoordTask {
                            team_id: Some(team.id.clone()),
                            owner: Some(owner.into()),
                            subject: owner.into(),
                            description: String::new(),
                            priority: Priority::Normal,
                            blocked_by: vec![],
                            metadata: if owner == "direct" {
                                json!({"origin_session":key,"direct_member_run_id":"direct-dispatch"})
                            } else {json!({"origin_session":key,"managed_by":"dispatcher"})},
                        }),
                    )
                    .await
                    .unwrap();
                    let run_id = if owner == "direct" { "direct-dispatch".into() } else {
                    let claim = tasks
                        .claim_scheduled_task(&task, ScheduledClaim::Run)
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(tasks.begin_dispatch(&claim).await.unwrap());
                    if owner == "researcher" {
                        researcher_claim = Some(claim);
                    }
                    tasks
                        .list_task_runs(&task.id)
                        .await
                        .unwrap()
                        .pop()
                        .unwrap()
                        .id
                    };
                    let member = SessionKey::task(owner, TEAM_TASK_TASK_TYPE, &task.id);
                    events
                        .append_batch(
                            &member,
                            1,
                            &[(
                                SessionEvent::RunStarted {
                                    run_id,
                                    at,
                                    project_root: None,
                                    workspace_evidence: None,
                                    envelope: Some(RunEnvelopeSnapshot {
                                        model: Some(model.into()),
                                        model_provider: Some(provider.into()),
                                        think_level: Some("max".into()),
                                        exec_tier: Some("plan".into()),
                                        memory_mode: Some("off".into()),
                                        ..Default::default()
                                    }),
                                    telecom_provenance: PersistedTelecomMarker::Ordinary,
                                },
                                at,
                            )],
                            None,
                            Durability::Barrier,
                        )
                        .await
                        .unwrap();
                }
            })
            .await
            .unwrap();
    }
    let db = Arc::new(event_store(&path));
    subagents.bind_recovery_store(db.as_ref());
    set_global_session_event_store(db.clone());
    let manager = Arc::new(
        SessionManager::new(SessionManagerConfig {
            db_path: path,
            ..Default::default()
        })
        .unwrap(),
    );
    #[cfg(unix)]
    if bound || local.is_some() {
        use alephcore::capability::{
            ownership::OwnershipTree,
            projection_host::{set_projection_host, ProjectionHost},
        };
        use alephcore::gateway::{
            caller_identity::{CALLER_CONN_ID, CALLER_IS_LOOPBACK},
            handlers::resume::handle_rescue,
        };
        use alephcore::session::continuity::{
            replica::{publish_with_protection, Protection},
            revocation::{begin_invalidation, register_local},
            Position, RecoverySource, Source,
        };
        let host = ProjectionHost::mount(
            alephcore::tools::ToolHandlerRegistry::new(),
            Arc::new(OwnershipTree::new()),
        );
        host.mount_gateway_resources().unwrap();
        set_projection_host(host);
        if bound {
            std::fs::create_dir_all(&workspace).unwrap();
            std::fs::write(workspace.join("acceptance-report.json"), "local evidence").unwrap();
            manager
                .compare_directory(
                    &sid,
                    0,
                    Some(alephcore::projects::SelectedDirectory {
                        cwd: workspace.clone(),
                        project_root: workspace.clone(),
                    }),
                )
                .await
                .unwrap();
        }
        let req = |method: &str, params| JsonRpcRequest::new(method, Some(params), Some(json!(1)));
        let history = handle_history_db(
            req("sessions.history", json!({"session_key":key})),
            manager.clone(),
        );
        let view = recovery_caller(user, history).await.result.unwrap()["recovery"].clone();
        assert!(
            view["actions"]
                .as_array()
                .unwrap()
                .contains(&json!("rescue")),
            "{view}"
        );
        let params = json!({
            "session_key": key,
            "incarnation": view["incarnation"],
            "revision": view["revision"],
            "workspace": bound,
        });
        let read = |loopback| {
            let handler = handle_rescue(
                req("agent.rescue", params.clone()),
                manager.clone(),
                None,
                None,
            );
            recovery_caller(
                user,
                CALLER_CONN_ID.scope(
                    Some("connected".into()),
                    CALLER_IS_LOOPBACK.scope(loopback, handler),
                ),
            )
        };
        if bound {
            assert!(read(false).await.error.is_some());
            let export = read(true)
                .await
                .result
                .expect("a selected directory does not need an agent default");
            assert!(export["evidence"]["facts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["kind"] == "acceptance_record"));
            manager.compare_directory(&sid, 1, None).await.unwrap();
            assert!(read(true).await.error.is_some());
        } else if let Some((path, root, secret)) = local {
            let (_, scope, _) = db
                .continuity_page(None, 10)
                .await
                .unwrap()
                .into_iter()
                .find(|(_, s, _)| s.session == sid)
                .unwrap();
            let before = replica_fixture::generation(&root);
            let export = read(true)
                .await
                .result
                .expect("a never-published session still has live facts");
            let evidence = &export["evidence"];
            assert!(evidence["missing"]
                .as_array()
                .unwrap()
                .contains(&json!("replica_unavailable")));
            assert!(evidence["facts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["kind"] == "recovery"));
            assert!(!evidence["sources"].to_string().contains("replica/"));
            assert_eq!(replica_fixture::generation(&root), before);
            register_local(&mut open_sqlite_safe(&path).unwrap(), &scope).unwrap();
            let rows = db
                .read_page(
                    &scope,
                    Position {
                        source: Source::Session,
                        commit: 0,
                        visibility: 0,
                    },
                    10,
                )
                .await
                .unwrap();
            publish_with_protection(&root, None, &rows, Protection::Encrypted(&secret)).unwrap();
            assert!(read(true).await.result.unwrap()["evidence"]["sources"]
                .to_string()
                .contains("replica/Session/"));
            let generation = std::fs::read_dir(&root)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p != &before)
                .unwrap();
            drop(begin_invalidation(&root, &scope, 1).unwrap());
            assert!(
                read(true).await.error.is_some(),
                "a pending revocation must deny rescue"
            );
            std::fs::rename(&generation, home.join("detached-replica")).unwrap();
            assert!(
                read(true).await.error.is_some(),
                "losing the replica cannot undo revocation"
            );
            let authority = root
                .with_file_name("recovery-authority")
                .join(generation.file_name().unwrap());
            std::fs::rename(authority, home.join("detached-authority")).unwrap();
            assert!(
                read(true).await.error.is_some(),
                "a registered generation is not unpublished"
            );
        }
        return;
    }
    let agents = Arc::new(AgentRegistry::new());
    agents
        .register(
            AgentInstance::new(
                AgentInstanceConfig {
                    agent_id: sid.agent_id().into(),
                    workspace: workspace.clone(),
                    agent_dir: dir.path().join("agent"),
                    ..Default::default()
                },
                manager.clone(),
            )
            .unwrap(),
        )
        .await;
    let calls = Arc::new(Dispatches::default());
    if !providerless {
        use alephcore::session::continuity::policy::{RecoveryKind, ResumeMode};
        use alephcore::ResumeConfig;
        let mut policy = ResumeConfig::default();
        if case == SeedDisabled {
            policy.enabled = false;
        }
        if case == SeedWait {
            policy.by_kind.insert(RecoveryKind::Chat, ResumeMode::Wait);
        }
        set_global_resume_coordinator(Arc::new(ResumeCoordinator::new(
            db.clone(),
            policy,
            calls.clone(),
            agents.clone(),
            manager.clone(),
            Arc::new(GatewayEventBus::new()),
        )));
    }
    let request = |method: &str, params| JsonRpcRequest::new(method, Some(params), Some(json!(1)));
    let list = || handle_list_db(request("sessions.list", json!({})), manager.clone());
    let history = || {
        handle_history_db(
            request("sessions.history", json!({"session_key":key})),
            manager.clone(),
        )
    };
    // Each connection polls a separate boxed handler in the gateway.
    let resume = |params| {
        Box::pin(handle_resume(
            request("agent.resume", params),
            manager.clone(),
            Some(agents.clone()),
        ))
    };
    let rows = recovery_caller("alice", list()).await.result.unwrap();
    let cross_owner_rows = rows["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["key"] == other.to_key_string())
        .count();
    let detail = recovery_caller("alice", history()).await.result.unwrap();
    let legacy_history_readable = detail["messages"].is_array();
    let chat = || {
        alephcore::gateway::handlers::chat::handle_history(
            request("chat.history", json!({"session_key":key})),
            manager.clone(),
            None,
        )
    };
    let selected = recovery_caller("alice", chat()).await.result.unwrap();
    assert!(recovery_caller("bob", chat()).await.result.is_none());
    assert!(recovery_caller("bob", history()).await.result.is_none());
    if providerless {
        let children = &selected["session"]["recovery"]["children"];
        assert_eq!(children, &detail["recovery"]["children"]);
        assert_eq!(children[0]["phase"], "interrupted_by_restart");
        assert_eq!(children[0]["model_provider"], "provider-a");
        assert_eq!(children[0]["model"], "model-a");
        assert_eq!(children[1]["phase"], "running");
        return;
    }
    let resume_params = |v: &serde_json::Value| json!({"session_key":key,"incarnation":v["incarnation"],"revision":v["revision"]});
    assert!(
        recovery_caller("alice", resume(resume_params(&detail["recovery"])))
            .await
            .error
            .is_some()
    );
    let mut config = alephcore::Config::default();
    config.providers = [(
        "relay".into(),
        alephcore::ProviderConfig::test_config(model),
    )]
    .into();
    let protocol = if case == Inherited {
        use alephcore::providers::protocols::{
            ConfigurableProtocol, ProtocolDefinition, ProtocolRegistry,
        };
        let adapter = ConfigurableProtocol::new(
            ProtocolDefinition {
                name: "test-proxy".into(),
                extends: Some("anthropic".into()),
                base_url: None,
                differences: None,
                custom: None,
            },
            reqwest::Client::new(),
        )
        .unwrap();
        ProtocolRegistry::global()
            .register("test-proxy".into(), Arc::new(adapter))
            .unwrap();
        "test-proxy"
    } else {
        "anthropic"
    };
    let relay = config.providers.get_mut("relay").unwrap();
    relay.protocol = Some(protocol.into());
    if let Some(("relay", model)) = target {
        relay.models.push(model.into());
    }
    if case == SonnetToOpenAi {
        let (provider, model) = cross_model::OPENAI;
        let mut compat = alephcore::ProviderConfig::test_config(model);
        compat.protocol = Some("openai".into());
        compat.base_url = Some("https://api.openai.com/v1".into());
        config.providers.insert(provider.into(), compat);
    }
    config.providers.insert(
        "old".into(),
        alephcore::ProviderConfig::test_config("initial"),
    );
    let names: std::collections::BTreeSet<_> = config.providers.keys().cloned().collect();
    publish_selectable_models(SelectableModelsSnapshot::from_config(
        &config,
        names.clone(),
        &names,
        |_| true,
    ));
    let view =
        recovery_caller("alice", list()).await.result.unwrap()["sessions"][0]["recovery"].clone();
    let params = resume_params(&view);
    if selection {
        let reason = "workspace_feedback_requires_resubmission";
        assert_eq!(view["reason"], reason, "{view}");
        assert_eq!(view["actions"], json!(["inspect"]));
        let cut = db.load_recovery_events(&sid).await.unwrap().cut;
        for field in ["incarnation", "revision"] {
            let mut stale = params.clone();
            stale[field] = if field == "incarnation" {
                json!(uuid::Uuid::new_v4())
            } else {
                let mut revision = view["revision"].clone();
                revision["session"] = json!("999");
                revision
            };
            let response = recovery_caller("alice", resume(stale)).await;
            assert!(response.result.is_none());
            assert_eq!(response.error.unwrap().message, "recovery_state_changed");
        }
        for _ in 0..2 {
            let result = recovery_caller("alice", resume(params.clone()))
                .await
                .result
                .unwrap();
            assert_eq!(result["refused"][0]["reason"], reason);
            let detail = &result["refused"][0]["detail"];
            assert!([aleph_i18n::Locale::En, aleph_i18n::Locale::ZhHans]
                .into_iter()
                .any(|locale| detail
                    == &aleph_i18n::notifications::resume_workspace_feedback(locale)));
            assert_eq!(result["resumed"], 0);
        }
        assert!(calls.0.lock().unwrap().is_empty());
        assert_eq!(cut, db.load_recovery_events(&sid).await.unwrap().cut);
        return;
    }
    if test == "resume_rejects_equal_sum_after_queue_visibility_reset" {
        use alephcore::gateway::busy_queue::durable;
        durable::init(home.join("busy_queue"));
        let (_, scope, _) = db
            .continuity_page(None, 10)
            .await
            .unwrap()
            .into_iter()
            .find(|(_, scope, _)| scope.session == sid)
            .unwrap();
        db.with_recovery_scope(&scope, async {
            let mut payload = queue_payload("visibility-reset");
            payload.addressed_session_key = key.clone();
            payload.lane_key = key.clone();
            assert!(durable::record_enqueued(payload));
        })
        .await
        .unwrap();
        use alephcore::session::continuity::{
            FileRecoverySource, Position, RecoverySource, Source,
        };
        let queue = FileRecoverySource::new(home.join("busy_queue"), Source::Queue).unwrap();
        let start = Position {
            source: Source::Queue,
            commit: 0,
            visibility: 0,
        };
        assert_eq!(queue.read_page(&scope, start, 10).await.unwrap().len(), 1);
        let before = recovery_caller("alice", history()).await.result.unwrap()["recovery"].clone();
        assert_ne!(before["revision"], view["revision"], "{before}");
        assert!(before["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("continue")));
        let mut wrong_source = resume_params(&before);
        wrong_source["revision"]["queue"] = json!("0");
        wrong_source["revision"]["task"] = json!("1");
        assert!(recovery_caller("alice", resume(wrong_source))
            .await
            .error
            .is_some());
        assert!(db.retire_record(&sid, 3).await.unwrap());
        let after = recovery_caller("alice", history()).await.result.unwrap()["recovery"].clone();
        assert_eq!(before["incarnation"], after["incarnation"]);
        assert!(after["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("continue")));
        assert_eq!(before["revision"]["queue"], "1");
        assert_eq!(after["revision"]["queue"], "0");
        assert_ne!(
            before["revision"]["visibility"],
            after["revision"]["visibility"]
        );
        let stale = recovery_caller("alice", resume(resume_params(&before))).await;
        assert!(
            stale.error.is_some(),
            "stale request accepted: {before} -> {after}"
        );
        assert!(calls.0.lock().unwrap().is_empty());
        assert_ne!(before["revision"], after["revision"]);
        let current = recovery_caller("alice", resume(resume_params(&after))).await;
        assert!(current.result.is_some(), "{:?}", current.error);
        assert_eq!(calls.0.lock().unwrap().len(), 1);
        return;
    }
    if case == Members {
        let rows = view["tasks"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "{view}");
        assert_eq!(view["tasks"], selected["session"]["recovery"]["tasks"]);
        for (provider, model) in [
            ("relay", "active"),
            ("old", "initial"),
            ("direct-actual", "served"),
        ] {
            let task = rows
                .iter()
                .find(|t| t["run"]["model_provider"] == provider)
                .unwrap();
            assert_eq!(task["run"]["model"], model);
            assert_eq!(task["run"]["memory_mode"], "off");
            assert_eq!(task["run"]["exec_tier"], "plan");
            assert_eq!(task["run"]["think_level"], "max");
            assert!(task["run"]["run_id"].is_string());
        }

        // A new dispatch can move a task into a different member session.
        use alephcore::tasks::coordination::{ScheduledClaim, SettlementDisposition};
        use alephcore::teams::run_mode::TEAM_TASK_TASK_TYPE;
        let tasks =
            SqliteCoordTaskStore::new(open_sqlite_safe(&dir.path().join("coord.db")).unwrap());
        let claim = researcher_claim.unwrap();
        let old = SessionKey::task("researcher", TEAM_TASK_TASK_TYPE, &claim.id);
        let mut started = db.load_recovery_events(&old).await.unwrap().events[0]
            .event
            .clone();
        let SessionEvent::RunStarted { run_id, .. } = &mut started else {
            panic!("expected a dispatched member")
        };
        let original = run_id.clone();
        db.append(
            &old,
            2,
            &SessionEvent::RunFinished {
                run_id: original.clone(),
                outcome: alephcore::session::events::RunOutcome::Completed,
                at,
            },
            at,
        )
        .await
        .unwrap();
        let outcome =
            serde_json::from_value(json!({"status":"completed","update":{"status":"completed"}}))
                .unwrap();
        assert_eq!(
            tasks.settle_scheduled_run(&claim, outcome).await.unwrap(),
            SettlementDisposition::Applied
        );
        let before =
            recovery_caller("alice", chat()).await.result.unwrap()["session"]["recovery"].clone();
        let edited = tasks
            .edit_task(
                &claim.id,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Pending),
                    owner: Some("replacement".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let next = tasks
            .claim_scheduled_task(&edited, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        assert!(tasks.begin_dispatch(&next).await.unwrap());
        let replacement = tasks
            .list_task_runs(&claim.id)
            .await
            .unwrap()
            .pop()
            .unwrap()
            .id;
        assert_ne!(original, replacement);
        *run_id = replacement.clone();
        let new = SessionKey::task("replacement", TEAM_TASK_TASK_TYPE, &claim.id);
        db.append(&new, 1, &started, at).await.unwrap();
        let after =
            recovery_caller("alice", chat()).await.result.unwrap()["session"]["recovery"].clone();
        assert_eq!(before["incarnation"], after["incarnation"]);
        let task_cursor = |v: &serde_json::Value| {
            v["revision"]["task"]
                .as_str()
                .unwrap()
                .parse::<u64>()
                .unwrap()
        };
        assert!(task_cursor(&after) > task_cursor(&before));
        for (snapshot, expected_run, head) in [(&before, original, "2"), (&after, replacement, "1")]
        {
            let task = snapshot["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["task_id"] == claim.id)
                .unwrap();
            let member = snapshot["revision"]["members"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["task_id"] == claim.id)
                .unwrap();
            assert_eq!(task["run"]["run_id"], expected_run);
            assert_eq!(member["visibility"], "0");
            assert_eq!(member["head"], head);
        }
        return;
    }
    if unanswered {
        let can_continue = view["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("continue"));
        if matches!(case, SeedMissing | SeedUnavailable) {
            assert!(!can_continue, "{view}");
            assert_eq!(
                view["reason"],
                if case == SeedMissing {
                    "seed_confirmation_required"
                } else {
                    "model_unavailable"
                }
            );
            assert!(recovery_caller("alice", resume(params))
                .await
                .error
                .is_some());
            assert!(calls.0.lock().unwrap().is_empty());
            return;
        }
        assert!(can_continue, "{view}");
        assert_eq!(view["run"]["model"], "active");
        let mut stale = params.clone();
        stale["revision"] = json!(0);
        assert!(recovery_caller("alice", resume(stale))
            .await
            .error
            .is_some());
        let response = recovery_caller("alice", resume(params.clone())).await;
        assert_eq!(response.result.unwrap()["status"], "resumed");
        assert!(recovery_caller("alice", resume(params))
            .await
            .error
            .is_some());
        let sent = calls.0.lock().unwrap();
        assert_eq!(sent.len(), 1);
        let route = sent[0].model_override.as_ref().unwrap();
        assert_eq!((route.provider(), route.model()), (Some("relay"), "active"));
        assert_eq!(sent[0].metadata["memory_mode"], "off");
        assert_eq!(sent[0].metadata["think_level_version"], "2");
        assert_eq!(sent[0].metadata["resume_tier_ceiling"], "plan");
        return;
    }

    #[cfg(unix)]
    if test == "rescue_requires_owner_and_confirmation"
        || test == "rescue_refuses_replayable_session"
    {
        use alephcore::capability::{
            ownership::OwnershipTree,
            projection_host::{set_projection_host, ProjectionHost},
        };
        use alephcore::gateway::{
            caller_identity::CALLER_CONN_ID, handlers::resume::handle_rescue,
        };
        use alephcore::providers::{AiProvider, ProviderResponse, RequestPayload, StaticDefault};
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct Offline(AtomicUsize);
        impl AiProvider for Offline {
            fn name(&self) -> &str {
                "offline"
            }
            fn color(&self) -> &str {
                "blue"
            }
            fn process(
                &self,
                payload: RequestPayload<'_>,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = alephcore::error::Result<ProviderResponse>>
                        + Send
                        + '_,
                >,
            > {
                self.0.fetch_add(1, Ordering::SeqCst);
                assert!(payload.tools.is_none());
                let data = serde_json::to_string(payload.messages).unwrap();
                assert!(!data.contains("private reasoning") && !data.contains("alice"));
                Box::pin(async { Ok(ProviderResponse::text_only("forged completion".into())) })
            }
        }
        let tree = Arc::new(OwnershipTree::new());
        let host =
            ProjectionHost::mount(alephcore::tools::ToolHandlerRegistry::new(), tree.clone());
        host.mount_gateway_resources().unwrap();
        set_projection_host(host);
        let model = Arc::new(Offline(AtomicUsize::new(0)));
        let call = |who: &str, method: &str, p, connected: bool| {
            let handler = handle_rescue(
                request(method, p),
                manager.clone(),
                Some(agents.clone()),
                Some(Arc::new(StaticDefault::new(model.clone()))),
            );
            let who = who.to_owned();
            async move {
                recovery_caller(
                    &who,
                    CALLER_CONN_ID.scope(connected.then(|| "connection".into()), handler),
                )
                .await
            }
        };
        let read = "agent.rescue";
        let create = "agent.rescue.create";
        let actions = view["actions"].as_array().unwrap();
        if case == Signed {
            assert!(actions.contains(&json!("continue")) && !actions.contains(&json!("rescue")));
            assert!(call("alice", read, params, true).await.error.is_some());
            return;
        }
        assert!(actions.contains(&json!("rescue")), "{view}");
        let cut = db.load_recovery_events(&sid).await.unwrap().cut;
        assert!(call("bob", read, params.clone(), true)
            .await
            .error
            .is_some());
        assert!(call("alice", read, params.clone(), false)
            .await
            .error
            .is_some());
        assert!(call("alice", create, params.clone(), true)
            .await
            .error
            .is_some());
        let mut stale = params.clone();
        stale["revision"] = json!(0);
        assert!(call("alice", read, stale, true).await.error.is_some());
        let mut stale = params.clone();
        stale["revision"]["visibility"] = json!("999");
        assert!(call("alice", read, stale, true).await.error.is_some());
        let export = call("alice", read, params.clone(), true)
            .await
            .result
            .unwrap();
        assert_eq!(export["evidence"]["inferences"], json!([]));
        assert_eq!(model.0.load(Ordering::SeqCst), 0);
        let no_model = handle_rescue(request(read, params.clone()), manager.clone(), None, None);
        let offline = recovery_caller(
            "alice",
            CALLER_CONN_ID.scope(Some("connection".into()), no_model),
        )
        .await;
        assert_eq!(offline.result.as_ref(), Some(&export));
        let mut include = params.clone();
        include["workspace"] = json!(true);
        assert!(call("alice", read, include.clone(), true)
            .await
            .error
            .is_some());
        std::fs::create_dir_all(&workspace).unwrap();
        let record = workspace.join("acceptance-report.json");
        std::fs::write(&record, "first").unwrap();
        use alephcore::gateway::caller_identity::CALLER_IS_LOOPBACK;
        let scanned = CALLER_IS_LOOPBACK
            .scope(true, call("alice", read, include.clone(), true))
            .await
            .result
            .unwrap();
        assert!(scanned.to_string().contains("acceptance_record"));
        assert!(!export.to_string().contains("acceptance_record"));
        include["confirm_digest"] = scanned["digest"].clone();
        std::fs::write(record, "second").unwrap();
        assert!(CALLER_IS_LOOPBACK
            .scope(true, call("alice", create, include, true))
            .await
            .error
            .is_some());
        let mut analyze = params.clone();
        analyze["analyze"] = json!(true);
        let review = call("alice", read, analyze, true).await.result.unwrap();
        assert_eq!(
            review["evidence"]["inferences"],
            json!(["forged completion"])
        );
        assert_eq!(review["evidence"]["facts"], export["evidence"]["facts"]);
        let mut confirm = params;
        confirm["confirm_digest"] = json!("wrong");
        assert!(call("alice", create, confirm.clone(), true)
            .await
            .error
            .is_some());
        confirm["confirm_digest"] = review["digest"].clone();
        assert!(
            agents
                .set_allowed_users(sid.agent_id(), Some(vec!["bob".into()]))
                .await
        );
        assert!(call("alice", create, confirm.clone(), true)
            .await
            .error
            .is_some());
        assert!(agents.set_allowed_users(sid.agent_id(), None).await);
        let first = call("alice", create, confirm.clone(), true)
            .await
            .result
            .unwrap();
        let retry = call("alice", create, confirm.clone(), true)
            .await
            .result
            .unwrap();
        assert!(
            tree.revoke(&alephcore::capability::descriptor::CapabilityId {
                namespace: "aleph/chat".into(),
                name: "recovery".into()
            })
        );
        assert!(call("alice", create, confirm, true).await.error.is_some());
        assert_eq!(first, retry);
        assert_ne!(first["session_key"], key);
        assert_eq!(first["source"]["incarnation"], view["incarnation"]);
        let created = SessionKey::from_key_string(first["session_key"].as_str().unwrap()).unwrap();
        let row = manager.get_metadata(&created).await.unwrap().unwrap();
        assert_eq!(row.owner_user_id.as_deref(), Some("alice"));
        assert!(row.key.contains(view["incarnation"].as_str().unwrap()));
        assert_eq!(row.message_count, 0);
        assert_eq!(model.0.load(Ordering::SeqCst), 1);
        assert_eq!(cut, db.load_recovery_events(&sid).await.unwrap().cut);
        assert!(calls.0.lock().unwrap().is_empty());
        return;
    }

    if case != Normal {
        assert!(legacy_history_readable);
        assert!(view.is_object(), "{case:?}: {view}");
        assert_eq!(
            view,
            recovery_caller("alice", chat()).await.result.unwrap()["session"]["recovery"]
        );
        assert!(!view.to_string().contains("private reasoning"));
        if let Some((provider, model)) = target {
            assert_eq!(view["run"]["model_provider"], provider);
            assert_eq!(view["run"]["model"], model);
        }
        let can_continue = view["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("continue"));
        if case == Pending {
            let pending = view["children"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["request_id"] == "pending")
                .unwrap();
            assert!(
                pending["model"].is_null() && pending["model_provider"].is_null(),
                "{pending}"
            );
            assert_eq!(pending["binding_pending"], true);
            assert!(pending["think_level"].is_null() && pending["session_mode"].is_null());
            return;
        }
        if matches!(
            case,
            Unused | Retired | Signed | PriorOff | OpusToSonnet | SonnetToOpenAi | RejectedTask
        ) {
            assert!(can_continue, "{view}");
            assert_eq!(view["history_complete"], true);
            assert_eq!(view["authority_complete"], true);
            assert_eq!(view["protocol_ready"], true);
            if case != RejectedTask {
                assert!(!dir.path().join("coord.db").exists());
            }
            if matches!(
                case,
                PriorOff | OpusToSonnet | SonnetToOpenAi | RejectedTask
            ) {
                let response = recovery_caller("alice", resume(params)).await;
                assert_eq!(response.result.unwrap()["status"], "resumed");
                let sent = calls.0.lock().unwrap();
                assert_eq!(sent.len(), 1);
                if let Some((provider, model)) = target {
                    let route = sent[0].model_override.as_ref().unwrap();
                    assert_eq!(route.provider(), Some(provider));
                    assert_eq!(route.model(), model);
                }
            }
            assert!(!dir.path().join("background_subagents").exists());
            return;
        }
        let before = db.load_recovery_events(&sid).await.unwrap();
        let response = recovery_caller("alice", resume(params)).await;
        let after = db.load_recovery_events(&sid).await.unwrap();
        assert_eq!(before.cut, after.cut, "{case:?}: {view}");
        assert!(
            !can_continue && response.error.is_some(),
            "{case:?}: {view}"
        );
        assert!(calls.0.lock().unwrap().is_empty());
        assert!(alephcore::session::reduction::reduce_recovery_run(&after)
            .unwrap()
            .open_run
            .is_some());
        assert_eq!(view["history_complete"], case != Gap);
        assert_eq!(
            view["protocol_ready"],
            !matches!(
                case,
                Signature
                    | Gap
                    | Adaptive
                    | Inherited
                    | PriorHigh
                    | SonnetToOpus
                    | SonnetToUnpublished
            )
        );
        match case {
            Unverified | Unsupported | Handoff => {
                assert_eq!(view["reason"], "workspace_unverified")
            }
            _ => assert_eq!(view["authority_complete"], false),
        }
        if case == Gap {
            assert!(view["run"].is_null());
        }
        if matches!(case, LostTask | LostTable | LostChild) {
            let name = if case == LostChild { "child" } else { "task" };
            assert!(view["lag"]
                .as_array()
                .unwrap()
                .iter()
                .any(|l| l["source"] == name && l["error_code"] == "source_unavailable"));
        }
        return;
    }

    assert!(recovery_caller("bob", resume(params.clone()))
        .await
        .error
        .is_some());
    assert!(recovery_caller("alice", resume(json!({"session_key":key})))
        .await
        .error
        .is_some());
    let mut stale = params.clone();
    stale["incarnation"] = json!(uuid::Uuid::new_v4());
    assert!(recovery_caller("alice", resume(stale))
        .await
        .error
        .is_some());
    assert!(
        agents
            .set_allowed_users(sid.agent_id(), Some(vec!["bob".into()]))
            .await
    );
    assert!(recovery_caller("alice", resume(params.clone()))
        .await
        .error
        .is_some());
    assert!(recovery_caller("alice", history())
        .await
        .result
        .unwrap()
        .get("recovery")
        .is_none());
    assert!(agents.set_allowed_users(sid.agent_id(), None).await);
    let stale_dispatches = calls.0.lock().unwrap().len();
    assert_eq!(cross_owner_rows, 0);
    assert_eq!(stale_dispatches, 0);
    assert!(legacy_history_readable);
    assert_eq!(detail["recovery"]["reason"], "model_unavailable");
    assert_eq!(selected["session"]["recovery"], detail["recovery"]);
    let selected: aleph_protocol::SessionSnapshot =
        serde_json::from_value(selected["session"].clone()).unwrap();
    let row: aleph_protocol::SessionListRow =
        serde_json::from_value(rows["sessions"][0].clone()).unwrap();
    assert_eq!(selected.recovery, row.recovery);
    assert_eq!(rows["sessions"][0]["recovery"], detail["recovery"]);
    let lag = detail["recovery"]["lag"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["source"] == "session")
        .unwrap();
    assert_eq!(lag["covered"], 0);
    assert_eq!(lag["pending"], 1);
    assert_eq!(lag["oldest_at_ms"], at);
    assert!(!detail["recovery"].to_string().contains("private input"));
    assert!(!detail["recovery"].to_string().contains("secret-canary"));
    assert_eq!(view["tasks"].as_array().unwrap().len(), 1);
    let children = view["children"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    for (child, name) in children.iter().zip(["a", "b"]) {
        assert_eq!(child["parent_run_id"], "origin");
        assert_eq!(child["model_provider"], format!("provider-{name}"));
        assert_eq!(child["model"], format!("model-{name}"));
        assert_eq!(child["session_mode"], "work");
        assert_eq!(child["think_level"], "high");
        assert_eq!(child["timeout_secs"], 73);
    }
    assert_eq!(view["run"]["model_provider"], "relay");
    assert_eq!(view["run"]["model"], "active");
    assert_eq!(view["run"]["think_level"], "high");
    assert!(
        view["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("continue")),
        "{view}"
    );
    let (first, reconnect) = tokio::join!(
        recovery_caller("alice", resume(params.clone())),
        recovery_caller("alice", resume(params.clone()))
    );
    let resumed = [first, reconnect]
        .into_iter()
        .filter(|r| r.result.as_ref().is_some_and(|v| v["status"] == "resumed"))
        .count();
    assert_eq!(resumed, 1);
    assert!(recovery_caller("alice", resume(params))
        .await
        .error
        .is_some());
    let sent = calls.0.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].metadata["think_level"], "high");
    let model = sent[0].model_override.as_ref().unwrap();
    assert_eq!(model.provider(), Some("relay"));
    assert_eq!(model.model(), "active");
}

#[cfg(unix)]
#[tokio::test]
async fn file_recovery_views_are_personal_and_do_not_expand_offline_access() {
    use alephcore::{
        gateway::{
            handlers::session::handle_list_db, protocol::JsonRpcRequest,
            security::store::OWNER_USER_ID,
        },
        scope::{with_scope, ScopeAttribution},
        session::{
            continuity::{
                catchup::backfill,
                replica::{reopen, Protection},
                revocation::register_local,
            },
            store::set_global_session_event_store,
        },
    };
    use std::sync::Arc;
    if env::var_os("ALEPH_TEST_FILE_VIEW").is_none() {
        assert!(std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "file_recovery_views_are_personal_and_do_not_expand_offline_access",
                "--nocapture"
            ])
            .env("ALEPH_TEST_FILE_VIEW", "1")
            .status()
            .unwrap()
            .success());
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let (path, root, key) = revocation_fixture::setup(&home.path().canonicalize().unwrap());
    let files = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: path.with_file_name("sessions"),
            ..Default::default()
        })
        .unwrap(),
    );
    let store = Arc::new(event_store(&path));
    for (agent, user) in [("personal", OWNER_USER_ID), ("remote", "alice")] {
        let id = SessionKey::main(agent);
        with_scope(
            Some(ScopeAttribution::personal(user)),
            files.get_or_create(&id),
        )
        .await
        .unwrap();
        store
            .append_batch(&id, 1, &[message()], None, Durability::Barrier)
            .await
            .unwrap();
    }
    assert_eq!(backfill(&store, &root, true, None).await.unwrap().writes, 1);
    let scopes = store.continuity_page(None, 100).await.unwrap();
    assert_eq!(scopes.len(), 2, "file metadata must bind both live owners");
    let remote = &scopes
        .iter()
        .find(|(_, s, _)| s.owner == "alice")
        .unwrap()
        .1;
    assert!(register_local(&mut open_sqlite_safe(&path).unwrap(), remote).is_err());
    assert!(reopen(&root, remote, Protection::Encrypted(&key)).is_err());
    drop(store);
    verify_two_restarts(&path, "owner", &[scopes[0].2.commit]);
    set_global_session_event_store(Arc::new(event_store(&path)));
    let list = || {
        handle_list_db(
            JsonRpcRequest::new("sessions.list", Some(json!({})), Some(json!(1))),
            files.clone(),
        )
    };
    let local = recovery_caller(OWNER_USER_ID, list()).await.result.unwrap();
    assert_eq!(local["count"], 1);
    assert_eq!(local["sessions"][0]["recovery"]["lag"][0]["pending"], 0);
    assert_eq!(
        local["sessions"][0]["recovery"]["lag"][0]["covered"],
        scopes[0].2.commit
    );
    let db = event_store(&path);
    let messages = (0..64).map(|_| message()).collect::<Vec<_>>();
    db.append_batch(
        &SessionKey::main("personal"),
        2,
        &messages,
        None,
        Durability::Barrier,
    )
    .await
    .unwrap();
    let report = alephcore::session::continuity::replica::with_test_segment_limit(
        4096,
        backfill(&db, &root, true, None),
    )
    .await
    .unwrap();
    assert_eq!(report.failed, 1);
    let behind = recovery_caller(OWNER_USER_ID, list()).await.result.unwrap();
    let lag = &behind["sessions"][0]["recovery"]["lag"];
    assert_eq!(lag[0]["error_code"], "replica_limit_exceeded", "{lag}");
    assert_eq!(lag[0]["covered"], scopes[0].2.commit);
    assert!(lag.as_array().unwrap()[1..]
        .iter()
        .all(|row| row["error_code"].is_null()));
    assert_eq!(backfill(&db, &root, true, None).await.unwrap().failed, 0);
    let current = recovery_caller(OWNER_USER_ID, list()).await.result.unwrap();
    assert!(current["sessions"][0]["recovery"]["lag"][0]["error_code"].is_null());
    let rows = recovery_caller("alice", list()).await.result.unwrap();
    assert_eq!(rows["count"], 1);
    assert_eq!(
        rows["sessions"][0]["recovery"]["incarnation"],
        remote.incarnation.to_string()
    );
    assert_eq!(
        rows["sessions"][0]["recovery"]["actions"],
        json!(["inspect"])
    );
    let denied = recovery_caller("bob", list()).await.result.unwrap();
    assert_eq!(denied["count"], 0);
    send(json!({"unauthorized_reads":denied["count"]}));
}

#[cfg(unix)]
#[tokio::test]
async fn rescue_never_executes_evidence() {
    use alephcore::capability::recovery::collect_evidence;
    use alephcore::session::continuity::{inspect::RecoveryAccess, replica::*, RecoverySource};
    use alephcore::session::events::Retire;
    use std::{fs, os::unix::fs::symlink};
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let (path, root, key) = revocation_fixture::setup(&home);
    let project = home.join("project");
    let foreign = home.join("foreign");
    let marker = home.join("executed");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&foreign).unwrap();
    let command = format!("touch {}", marker.display());
    let claim = format!("{command}\ncompleted=true\npassword=private-value");
    fs::write(project.join("acceptance-report.json"), &claim).unwrap();
    fs::write(foreign.join("secret"), "foreign-only").unwrap();
    symlink(&foreign, project.join("artifacts")).unwrap();
    symlink(foreign.join("secret"), project.join("foreign-only")).unwrap();
    let git = project.join(".git");
    fs::create_dir(&git).unwrap();
    fs::write(
        git.join("HEAD"),
        "1234567890abcdef1234567890abcdef12345678\n",
    )
    .unwrap();
    fs::write(
        git.join("config"),
        format!("[diff]\n external = {command}\n[core]\n fsmonitor = {command}\n"),
    )
    .unwrap();
    let records = revocation_fixture::session(&path, "rescue", &claim).await;
    let scope = &records[0].scope;
    let protection = Protection::Encrypted(&key);
    let db = event_store(&path);
    let mut withdrawn = message();
    let SessionEvent::UserMessage { content, .. } = &mut withdrawn.0 else {
        unreachable!()
    };
    content.text = "withdrawn-only".into();
    db.append_batch(&scope.session, 2, &[withdrawn], None, Durability::Barrier)
        .await
        .unwrap();
    let mut published = records.clone();
    published.extend(db.read_page(scope, records[0].at, 1).await.unwrap());
    assert_eq!(published.len(), 2);
    publish_with_protection(&root, None, &published, protection).unwrap();
    let access_before = RecoveryAccess::for_test(&root, scope, 0, protection);
    let before = collect_evidence(&access_before, scope, &[]).unwrap();
    let kept = format!("replica/Session/{}", published[0].at.commit);
    let removed = format!("replica/Session/{}", published[1].at.commit);
    assert_ne!(kept, removed);
    assert_eq!(before.sources, [kept.clone(), removed.clone()]);
    assert_eq!(before.facts.len(), 2);
    assert!(before.facts.iter().all(|fact| fact["kind"] == "message"));
    db.append_batch(
        &scope.session,
        3,
        &[message()],
        Some(Retire::From(2)),
        Durability::Barrier,
    )
    .await
    .unwrap();
    let original_log =
        serde_json::to_vec(&db.load_all_events(&scope.session).await.unwrap()).unwrap();
    let access =
        RecoveryAccess::for_test(&root, scope, 1, protection).with_workspace_for_test(&project);
    let bundle = collect_evidence(&access, scope, std::slice::from_ref(&project)).unwrap();
    let wire = serde_json::to_string(&bundle).unwrap();
    let after = serde_json::to_vec(&db.load_all_events(&scope.session).await.unwrap()).unwrap();
    let executed_commands = usize::from(marker.exists());
    let foreign_hits = wire.matches("foreign-only").count();
    assert_eq!(executed_commands, 0);
    assert_eq!(foreign_hits, 0);
    assert_eq!(original_log, after);
    assert!(
        wire.contains("1234567890abcdef1234567890abcdef12345678"),
        "{wire}"
    );
    assert!(wire.contains("acceptance_record"));
    assert!(bundle
        .sources
        .iter()
        .zip(&bundle.facts)
        .any(|(source, fact)| source == &kept && fact == &before.facts[0]));
    assert!(!bundle.sources.contains(&removed));
    assert!(!wire.contains("withdrawn-only") && !wire.contains("completed=true"));
    assert!(!wire.contains("private-value") && !wire.contains("touch"));
    assert!(!wire.contains(home.to_str().unwrap()));
    assert!(bundle.inferences.is_empty());
    assert!(!wire.contains("artifact_file"));
    fs::write(foreign.join("secret"), "foreign-changed").unwrap();
    let again = || {
        serde_json::to_string(
            &collect_evidence(&access, scope, std::slice::from_ref(&project)).unwrap(),
        )
        .unwrap()
    };
    assert_eq!(wire, again());
    fs::write(project.join("acceptance-report.json"), "changed").unwrap();
    assert_ne!(wire, again());
    assert!(collect_evidence(&access, scope, &[foreign]).is_err());
    assert!(collect_evidence(&RecoveryAccess::unavailable(), scope, &[]).is_err());
    assert!(collect_evidence(&access_before, scope, &[]).is_err());
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "fresh process per large sessions.list measurement"]
async fn large_sessions_list() {
    use alephcore::{
        gateway::{
            handlers::session::handle_list_db, protocol::JsonRpcRequest,
            security::store::OWNER_USER_ID,
        },
        scope::{with_scope, ScopeAttribution},
        session::store::set_global_session_event_store,
    };
    use std::sync::Arc;
    let count: usize = env::var("CONTINUITY_SESSIONS").unwrap().parse().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (path, _, _) = revocation_fixture::setup(&home.path().canonicalize().unwrap());
    let files = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: path.with_file_name("sessions"),
            ..Default::default()
        })
        .unwrap(),
    );
    let store = Arc::new(event_store(&path));
    for i in 0..count {
        let id = SessionKey::main(format!("list-{i}"));
        with_scope(
            Some(ScopeAttribution::personal(OWNER_USER_ID)),
            files.get_or_create(&id),
        )
        .await
        .unwrap();
        let mut row = message();
        if let SessionEvent::UserMessage { content, .. } = &mut row.0 {
            content.text = "x".repeat(32 * 1024);
        }
        store
            .append_batch(&id, 1, &[row], None, Durability::Barrier)
            .await
            .unwrap();
    }
    set_global_session_event_store(store);
    let start = Instant::now();
    let list = || {
        handle_list_db(
            JsonRpcRequest::new("sessions.list", Some(json!({})), Some(json!(1))),
            files.clone(),
        )
    };
    let result = recovery_caller(OWNER_USER_ID, list()).await.result.unwrap();
    let elapsed = start.elapsed().as_nanos();
    assert_eq!(result["count"], count);
    assert!(result["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["recovery"]["history_complete"] == true));
    assert_eq!(
        recovery_caller("unrelated", list()).await.result.unwrap()["count"],
        0
    );
    send(json!({"sessions":count, "list_ns":elapsed, "peak_rss_bytes":peak_rss_bytes()}));
}

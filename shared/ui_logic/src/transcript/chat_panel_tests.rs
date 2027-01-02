use super::{ChatState, GroupChanges, GroupEntry, GroupProjection};
use serde_json::{json, Value};

fn text(run: &str, seq: u64, content: &str) -> Value {
    json!({"topic":"stream.response_chunk", "nowMs":1, "data":{"run_id":run, "seq":seq, "content":content}})
}

fn tool(run: &str, seq: u64, change: Value) -> Value {
    json!({"topic":"stream.chat_tool", "nowMs":1, "data":{"type":"chat_tool", "run_id":run, "seq":seq, "tool_call_id":"edit-1", "change":change}})
}

fn end(run: &str, seq: u64) -> Value {
    json!({"topic":"stream.run_complete", "nowMs":1, "data":{"run_id":run, "seq":seq, "summary":{"tool_summaries":["must not appear"]}}})
}

fn history(active: Option<&str>, messages: Value) -> Value {
    json!({"session_key":"s-1", "active_run":active, "messages":messages})
}

fn scratchpad(run: &str, seq: u64, completion: u64, title: &str, success: bool) -> Value {
    let result = if success {
        json!({"Success": {"output": {"snapshot": {"objective": title}}}})
    } else {
        json!({"Error": {"error": title, "retryable": false}})
    };
    json!({"topic":"stream.agent_trace", "nowMs":1, "data":{
        "run_id":run, "seq":seq,
        "event":{"kind":"tool_call_completed", "iteration":0,
            "call":{"tool_id":"plan-1", "tool_name":"scratchpad", "input":null,
                "duration_ms":1, "scratchpad_completion_seq":completion}, "result":result}}})
}

#[test]
fn plan_binding_hydrates_buffered_changes_and_rejects_stale_callbacks() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let binding = json!({"kind":"bind", "session_key":"s-1", "live":true});
    let read = model.accept_plan_event(3, binding.clone());
    assert_eq!(read["planRequest"], 1);
    let change = json!({"kind":"change", "data": {"session_key":"s-1",
    "plan_stamp":{"instance_id":"core","revision":"9007199254740993"},
    "plan":{"items":[
        {"number":8,"status":"completed","text":"Done"},
        {"number":2,"status":"pending","text":"Next"},
        {"number":9,"status":"in_progress","text":"Now"},
        {"number":3,"status":"pending","text":"After"},
        {"number":7,"status":"pending","text":"Last"}
    ]}}});
    assert!(model.accept_plan_event(3, change.clone()).is_null());
    let baseline = json!({"kind":"history", "request":1,"data":{"session_key":"s-1",
        "plan_stamp":{"instance_id":"core","revision":"9007199254740992"},"plan":null}});
    let patch = model.accept_plan_event(3, baseline.clone());
    assert_eq!(patch["planIndices"], json!([1, 3, 4, 0, 2]));
    assert_eq!(patch["planActive"], 2);
    assert_eq!(patch["planTotal"], 5);
    assert_eq!(patch["planCompleted"], 1);
    assert_eq!(patch["plan"]["items"][2]["number"], 9);
    assert_eq!(patch["planRetry"], false);
    assert!(model.accept_plan_event(3, change.clone()).is_null());
    model.begin_send("request".into(), 1);
    model.resolve_send("s-1".into(), Some("own".into()), 2);
    assert!(model
        .accept(scratchpad("own", 1, 1, "legacy", true))
        .get("plan")
        .is_none());
    let mut terminal = end("own", 2);
    terminal["data"]["summary"]["plan"] = json!({"objective":"stale"});
    assert_eq!(model.accept(terminal)["planRequest"], 2);
    assert!(model.accept_plan_event(3, json!({"kind":"lost"})).is_null());
    let retry = model.accept_plan_event(3, json!({"kind":"failed","request":2}));
    assert_eq!(retry["planRetry"], true);
    assert_eq!(retry["planTotal"], 5);
    model.reset("s-2".into());
    model.reset("s-1".into());
    model.accept_plan_event(5, binding);
    assert!(model.accept_plan_event(3, change).is_null());
    assert!(model.accept_plan_event(3, baseline).is_null());
}

#[test]
fn scratchpad_plan_follows_admitted_run_and_completion_order() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.begin_send("plan".into(), 1);
    model.accept(scratchpad("foreign", 100, 100, "foreign", true));
    model.accept(scratchpad("own", 2, 2, "live", true));
    let reply = model.resolve_send("s-1".into(), Some("own".into()), 2);
    assert_eq!(reply["plan"]["objective"], "live");
    for frame in [
        scratchpad("own", 1, 1, "old frame", true),
        scratchpad("own", 3, 1, "old completion", true),
        scratchpad("own", 4, 2, "duplicate", true),
        scratchpad("own", 5, 3, "failed", false),
        scratchpad("foreign", 6, 4, "foreign", true),
    ] {
        assert!(model.accept(frame).get("plan").is_none());
    }
    let mut terminal = end("own", 7);
    terminal["data"]["summary"]["plan"] = json!({"objective":"settled"});
    assert_eq!(model.accept(terminal)["plan"]["objective"], "settled");
    let tail = model.replace_history(history(None, json!([])), Value::Null);
    assert_eq!(tail["plan"]["objective"], "settled");
}

#[test]
fn full_history_supersedes_a_plan_read_without_losing_the_terminal_revision() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let first = model.accept_plan_event(1, json!({"kind":"bind","session_key":"s-1","live":true}));
    let snapshot = |request: &Value, revision: &str| {
        json!({"kind":"history", "request":request, "data":{
            "session_key":"s-1", "plan_stamp":{"instance_id":"core","revision":revision},
            "plan":{"objective":revision}
        }})
    };
    model.accept_plan_event(1, snapshot(&first["planRequest"], "1"));
    model.replace_history(history(Some("own"), json!([])), Value::Null);
    let old = model.accept_plan_event(1, json!({"kind":"lost"}));
    let mut terminal = end("own", 1);
    terminal["data"]["plan_stamp"] = json!({"instance_id":"core","revision":"3"});
    assert_eq!(model.accept(terminal)["reconcile"], true);
    let full = model.accept_plan_event(1, json!({"kind":"read"}));
    assert!(model
        .accept_plan_event(1, snapshot(&old["planRequest"], "4"))
        .is_null());
    let retry = model.accept_plan_event(1, snapshot(&full["planRequest"], "2"));
    assert!(retry["planRequest"].is_u64());
    let settled = model.accept_plan_event(1, snapshot(&retry["planRequest"], "3"));
    assert_eq!(settled["plan"]["objective"], "3");
    assert_eq!(settled["planRetry"], false);
}

#[test]
fn late_history_cannot_replace_a_live_plan() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.accept_plan_event(1, json!({"kind":"bind","session_key":"s-1","live":true}));
    let mut tail = history(Some("own"), json!([]));
    tail["plan"] = json!({"objective":"history"});
    model.replace_history(tail.clone(), Value::Null);
    let initial = model.accept_plan_event(1, json!({"kind":"history","request":1,"data":tail}));
    assert_eq!(initial["plan"]["objective"], "history");
    let pending = model.accept_plan_event(1, json!({"kind":"lost"}));
    assert_eq!(pending["planRequest"], 2);
    assert_eq!(
        model.accept(scratchpad("own", 1, 1, "live", true))["plan"]["objective"],
        "live"
    );
    assert!(model
        .accept_plan_event(1, json!({"kind":"history","request":2,"data":tail}))
        .is_null());
    tail["plan"] = Value::Null;
    assert!(model
        .accept_plan_event(1, json!({"kind":"history","request":2,"data":tail}))
        .is_null());
    assert_eq!(
        model.replace_history(tail.clone(), Value::Null)["plan"]["objective"],
        "live"
    );
    model.accept_plan_event(1, json!({"kind":"lost"}));
    let cleared = model.accept_plan_event(1, json!({"kind":"history","request":3,"data":tail}));
    assert_eq!(cleared["plan"], Value::Null);
    assert_eq!(cleared["planTotal"], 0);
    model.accept(scratchpad("own", 2, 2, "new", true));
    model.reset("s-2".into());
    let mut other = history(None, json!([]));
    other["session_key"] = json!("s-2");
    assert!(model.replace_history(other, Value::Null)["plan"].is_null());
}

fn paged_history(
    active: Option<&str>,
    messages: Value,
    requested: Option<&str>,
    next: Option<&str>,
    status: &str,
) -> Value {
    let mut page = history(active, messages);
    page["scrollback"] =
        json!({"requested_before": requested, "next_before": next, "status": status});
    page
}

#[test]
fn older_page_preserves_live_run_and_deduplicates_split_run() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let tail = model.replace_history(
        paged_history(
            Some("live"),
            json!([
                {"message_id":"2", "role":"assistant", "content":"answer", "run_id":"finished"}
            ]),
            None,
            Some("boundary"),
            "ready",
        ),
        Value::Null,
    );
    assert_eq!(tail["nextBefore"], "boundary");
    model.accept(text("live", 1, "streaming"));
    let older = model.prepend_history(paged_history(Some("not-live"), json!([
        {"message_id":"1", "role":"user", "content":"older prompt", "run_id":"finished"},
        {"message_id":"2", "role":"assistant", "content":"overlapping copy", "run_id":"finished"}
    ]), Some("boundary"), None, "ready"), "boundary".into());
    let rows = older["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["text"], "older prompt");
    assert_eq!(rows[1]["key"], tail["rows"][0]["key"]);
    assert_eq!(rows[1]["text"], "answer");
    assert_eq!(rows[2]["text"], "streaming");
    assert_eq!(older["activeRun"], "live");
    assert_eq!(older["nextBefore"], Value::Null);
    let details = json!({"runs":[{"run_id":"finished", "limited":false, "tools":[
        {"tool_call_id":"edit-1", "change":start_tool()}, {"tool_call_id":"edit-1", "change":finish_tool()}
    ]}], "limited":false});
    model.apply_history_details(vec!["finished".into()], details.clone());
    let joined = model.apply_history_details(vec!["finished".into()], details);
    assert_eq!(joined["activeRun"], "live");
    assert_eq!(
        joined["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "tool")
            .count(),
        1
    );
    assert_eq!(joined["rows"][2]["text"], "answer");
    let unavailable = model.apply_history_details(vec!["finished".into()], Value::Null);
    assert_eq!(unavailable["limited"], true);
    assert_eq!(unavailable["rows"][1]["text"], "answer");
    let none_admitted = model.apply_history_details(
        vec!["finished".into()],
        json!({"runs": [], "limited": false}),
    );
    assert_eq!(none_admitted["limited"], true);
    let confirmed_empty = model.apply_history_details(
        vec!["finished".into()],
        json!({"runs": [{"run_id": "finished", "tools": [], "limited": false}], "limited": false}),
    );
    assert_eq!(confirmed_empty["limited"], false);
    assert_eq!(confirmed_empty["rows"][1]["text"], "answer");
}

#[test]
fn tail_refresh_keeps_confirmed_prefix_or_reports_reset() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.replace_history(
        paged_history(
            None,
            json!([
                {"message_id":"2", "role":"assistant", "content":"second"}
            ]),
            None,
            Some("two"),
            "ready",
        ),
        Value::Null,
    );
    model.prepend_history(
        paged_history(
            None,
            json!([
                {"message_id":"1", "role":"assistant", "content":"first"}
            ]),
            Some("two"),
            Some("one"),
            "ready",
        ),
        "two".into(),
    );
    let refreshed = model.replace_history(
        paged_history(
            None,
            json!([
                {"message_id":"2", "role":"assistant", "content":"second"},
                {"message_id":"3", "role":"assistant", "content":"third"}
            ]),
            None,
            Some("two"),
            "ready",
        ),
        Value::Null,
    );
    assert_eq!(refreshed["rows"][0]["text"], "first");
    assert_eq!(refreshed["nextBefore"], "one");
    let reset = model.replace_history(
        paged_history(
            None,
            json!([
                {"message_id":"4", "role":"assistant", "content":"only this"}
            ]),
            None,
            Some("four"),
            "ready",
        ),
        Value::Null,
    );
    assert_eq!(reset["scrollbackReset"], true);
    assert_eq!(reset["rows"].as_array().unwrap().len(), 1);
    assert!(model
        .prepend_history(
            paged_history(None, json!([]), Some("one"), None, "ready"),
            "one".into()
        )
        .is_null());
}

#[test]
fn older_pages_require_support_exact_echo_and_stable_ids() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let legacy = history(None, json!([{"role":"assistant", "content":"legacy"}]));
    assert!(model.replace_history(legacy.clone(), Value::Null)["nextBefore"].is_null());
    assert!(model.prepend_history(legacy, "two".into()).is_null());
    model.replace_history(
        paged_history(
            None,
            json!([
                {"message_id":"2", "role":"assistant", "content":"second"}
            ]),
            None,
            Some("two"),
            "ready",
        ),
        Value::Null,
    );
    assert!(model
        .prepend_history(
            paged_history(None, json!([]), Some("wrong"), None, "ready"),
            "two".into()
        )
        .is_null());
    assert!(model
        .prepend_history(
            paged_history(
                None,
                json!([
                    {"role":"assistant", "content":"ambiguous"}
                ]),
                Some("two"),
                None,
                "ready"
            ),
            "two".into()
        )
        .is_null());
    let unavailable = model.prepend_history(
        paged_history(
            None,
            json!([
                {"message_id":"1", "role":"assistant", "content":"first"}
            ]),
            Some("two"),
            None,
            "continuation_unavailable",
        ),
        "two".into(),
    );
    assert_eq!(unavailable["continuationUnavailable"], true);
    assert!(unavailable["nextBefore"].is_null());
    assert_eq!(unavailable["rows"][0]["text"], "first");
}

fn start_tool() -> Value {
    json!({"kind":"started", "display_name":"Edit", "args_text":"src/lib.rs"})
}

fn finish_tool() -> Value {
    json!({"kind":"finished", "success":true, "duration_ms":16, "presentation_omitted":false})
}

#[test]
fn early_frames_keep_source_order_and_do_not_adopt_another_run() {
    let mut model = ChatState::default();
    model.begin_send("hello".into(), 0);
    model.accept(text("other", 1, "FOREIGN"));
    model.accept(text("r-1", 5, "Before"));
    model.accept(tool("r-1", 8, start_tool()));
    model.accept(text("r-1", 10, "After"));
    let patch = model.resolve_send("s-1".into(), Some("r-1".into()), 2);
    assert_eq!(
        patch["appendOrder"],
        json!(["text/r-1/5", "tool/r-1/edit-1", "text/r-1/10"])
    );
    assert!(!patch.to_string().contains("FOREIGN"));
    assert_eq!(patch["missingPrefix"], false);
    let patch = model.accept(tool("r-1", 13, finish_tool()));
    assert_eq!(patch["upsert"][0]["key"], "tool/r-1/edit-1");
    assert_eq!(patch["upsert"][0]["status"], "ok");
    assert_eq!(patch["appendOrder"], json!([]));
    assert_eq!(model.accept(text("r-1", 10, "After"))["upsert"], json!([]));
    let patch = model.accept(text("r-1", 21, " more"));
    assert_eq!(patch["upsert"][0]["text"], "After more");
    assert_eq!(patch["upsert"][0]["key"], "text/r-1/10");
}

#[test]
fn history_does_not_erase_the_live_suffix_and_replaces_it_only_when_committed() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let initial = model.replace_history(history(Some("r-1"), json!([])), Value::Null);
    assert_eq!(initial["missingPrefix"], true);
    model.accept(text("r-1", 5, "live suffix"));
    let snapshot = model.replace_history(history(Some("r-1"), json!([])), Value::Null);
    assert_eq!(snapshot["rows"][0]["text"], "live suffix");
    let patch = model.accept(end("r-1", 6));
    assert_eq!(patch["reconcile"], true);
    assert_eq!(patch["activeRun"], Value::Null);
    assert_eq!(patch["upsert"][0]["streaming"], false);
    assert!(!patch.to_string().contains("must not appear"));
    let stale = model.replace_history(history(Some("r-1"), json!([])), Value::Null);
    assert_eq!(stale["activeRun"], Value::Null);
    assert_eq!(stale["rows"][0]["text"], "Unconfirmed turn");
    assert_eq!(stale["rows"][1]["text"], "live suffix");
    let details = json!({"runs":[{"run_id":"r-1", "limited":false, "tools":[
        {"tool_call_id":"edit-1", "change":start_tool()}, {"tool_call_id":"edit-1", "change":finish_tool()}
    ]}], "limited":false});
    let committed = model.replace_history(
        history(
            None,
            json!([
                {"role":"user", "content":"hello", "timestamp":"t1", "run_id":"r-1"},
                {"role":"assistant", "content":"committed result", "timestamp":"t2", "run_id":"r-1"}
            ]),
        ),
        details,
    );
    let rows = committed["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["text"], "hello");
    assert_eq!(rows[1]["key"], "tool/r-1/edit-1");
    assert_eq!(rows[2]["text"], "committed result");
    assert_eq!(model.accept(text("r-1", 99, "late"))["upsert"], json!([]));
}

#[test]
fn early_event_capacity_and_age_mark_the_suffix_incomplete() {
    let mut crowded = ChatState::default();
    crowded.begin_send("hello".into(), 0);
    for seq in 1..=65 {
        crowded.accept(text("r-1", seq, if seq == 65 { "LOST" } else { "a" }));
    }
    let patch = crowded.resolve_send("s-1".into(), Some("r-1".into()), 2);
    assert_eq!(patch["upsert"][0]["text"], "a".repeat(64));
    assert!(!patch.to_string().contains("LOST"));
    assert_eq!(patch["missingPrefix"], true);
    assert_eq!(patch["reconcile"], true);

    let mut expired = ChatState::default();
    expired.begin_send("hello".into(), 0);
    expired.accept(text("r-2", 1, "OLD"));
    let patch = expired.resolve_send("s-1".into(), Some("r-2".into()), 10_001);
    assert_eq!(patch["upsert"], json!([]));
    assert_eq!(patch["missingPrefix"], true);
    assert_eq!(patch["reconcile"], true);
}

#[test]
fn a_foreign_snapshot_never_changes_the_live_fold() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.replace_history(history(Some("r-1"), json!([])), Value::Null);
    let mut foreign = history(Some("r-2"), json!([]));
    foreign["session_key"] = json!("s-2");
    assert_eq!(model.replace_history(foreign, Value::Null), Value::Null);
    assert_eq!(
        model.accept(text("r-2", 1, "not ours"))["upsert"],
        json!([])
    );
    assert_eq!(
        model.accept(text("r-1", 1, "ours"))["upsert"][0]["text"],
        "ours"
    );
}

#[test]
fn a_history_read_before_execution_admission_keeps_stop_and_accepts_frames() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.begin_send("hello".into(), 0);
    model.resolve_send("s-1".into(), Some("r-1".into()), 0);
    let snapshot = model.replace_history(history(None, json!([])), Value::Null);
    assert_eq!(snapshot["activeRun"], "r-1");
    assert_eq!(
        model.accept(text("r-1", 1, "arrived"))["upsert"][0]["text"],
        "arrived"
    );
}

#[test]
fn continuity_loss_discards_held_terminal_and_keeps_unconfirmed_runs_separately() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.begin_send("first".into(), 0);
    model.accept(text("r-1", 1, "pre-interruption"));
    model.accept(end("r-1", 2));
    model.interrupt();
    model.accept(text("r-1", 3, "current suffix"));
    let ack = model.resolve_send("s-1".into(), Some("r-1".into()), 2);
    assert_eq!(ack["activeRun"], "r-1");
    assert_eq!(ack["upsert"][0]["text"], "current suffix");
    assert_eq!(ack["reconcile"], true);
    assert!(ack.get("terminalRun").is_none());
    let sealed = model.accept(end("r-1", 4));
    assert_eq!(sealed["terminalRun"], "r-1");
    assert_eq!(sealed["missingPrefix"], true);
    assert_eq!(sealed["unconfirmed"], true);

    let next = model.begin_send("second".into(), 0);
    assert_eq!(next["remove"], json!([]));
    model.resolve_send("s-1".into(), Some("r-2".into()), 0);
    model.accept(text("r-2", 1, "second suffix"));
    model.accept(end("r-2", 2));
    let snapshot = model.replace_history(history(None, json!([])), Value::Null);
    let texts = |snapshot: &Value| {
        snapshot["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["text"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        texts(&snapshot),
        [
            "Unconfirmed turn",
            "first",
            "current suffix",
            "Unconfirmed turn",
            "second",
            "second suffix"
        ]
    );
    let committed = model.replace_history(
        history(
            None,
            json!([
                {"role":"user", "content":"first committed prompt", "run_id":"r-1"},
                {"role":"tool", "content":"RAW TOOL BODY", "run_id":"r-1"},
                {"role":"assistant", "content":"first committed", "run_id":"r-1"}
            ]),
        ),
        Value::Null,
    );
    assert_eq!(committed["missingPrefix"], false);
    assert_eq!(committed["unconfirmed"], true);
    assert_eq!(
        texts(&committed),
        [
            "first committed prompt",
            "first committed",
            "Unconfirmed turn",
            "second",
            "second suffix"
        ]
    );
}

#[test]
fn graceful_final_response_seals_the_run_without_a_run_complete_frame() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.begin_send("hello".into(), 0);
    let mut intermediate = text("r-1", 1, "progress");
    intermediate["data"]["is_final"] = json!(true);
    intermediate["data"]["is_intermediate"] = json!(true);
    assert!(model.accept(intermediate).get("terminalRun").is_none());
    let mut final_chunk = text("r-1", 2, "Stopped by hook");
    final_chunk["data"]["is_final"] = json!(true);
    assert!(model.accept(final_chunk).get("terminalRun").is_none());
    let patch = model.resolve_send("s-1".into(), Some("r-1".into()), 0);
    assert!(patch["activeRun"].is_null());
    assert_eq!(patch["reconcile"], true);
    assert_eq!(patch["terminalRun"], "r-1");
    assert_eq!(patch["upsert"][0]["streaming"], false);
    assert!(patch["upsert"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Stopped by hook"));
    assert_eq!(model.accept(end("r-1", 3))["reconcile"], false);
}

#[test]
fn an_interrupted_unconfirmed_run_requires_an_idle_read_and_explicit_resume() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.begin_send("keep this prompt".into(), 0);
    model.resolve_send("s-1".into(), Some("r-1".into()), 0);
    assert_eq!(
        model.replace_history(history(None, json!([])), Value::Null)["canResume"],
        false
    );
    model.interrupt();
    assert_eq!(
        model.replace_history(history(Some("r-1"), json!([])), Value::Null)["canResume"],
        false
    );
    let idle = model.replace_history(history(None, json!([])), Value::Null);
    assert_eq!(idle["canResume"], true);
    assert_eq!(idle["activeRun"], "r-1");
    let late_text = model.accept(text("r-1", 1, "still arriving"));
    assert_eq!(late_text["canResume"], false);
    let mut stale = history(None, json!([]));
    stale["live_status_stale"] = json!(true);
    assert_eq!(
        model.replace_history(stale, Value::Null)["canResume"],
        false
    );
    assert_eq!(model.resume_composing()["activeRun"], "r-1");
    model.replace_history(history(None, json!([])), Value::Null);
    let preview = model.resume_composing();
    assert!(preview["activeRun"].is_null());
    assert_eq!(preview["missingPrefix"], true);
    assert_eq!(preview["unconfirmed"], true);
    assert!(preview["error"].is_null());
    let snapshot = model.replace_history(history(None, json!([])), Value::Null);
    assert_eq!(snapshot["rows"][0]["text"], "Unconfirmed turn");
    assert_eq!(snapshot["rows"][1]["text"], "keep this prompt");
    let detached = model.accept(text("r-1", 2, " later"));
    assert!(detached["activeRun"].is_null());
    assert_eq!(detached["upsert"][0]["text"], "still arriving later");
    let attached = model.replace_history(history(Some("r-1"), json!([])), Value::Null);
    assert_eq!(attached["activeRun"], "r-1");
    assert_eq!(attached["rows"][1]["text"], "still arriving later");
    assert_eq!(model.accept(end("r-1", 3))["reconcile"], true);
}

#[test]
fn detached_frames_patch_the_labelled_preview_while_a_new_run_is_active() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.begin_send("earlier prompt".into(), 0);
    model.resolve_send("s-1".into(), Some("r-1".into()), 0);
    model.interrupt();
    model.replace_history(history(None, json!([])), Value::Null);
    model.resume_composing();
    model.begin_send("new prompt".into(), 0);
    model.resolve_send("s-1".into(), Some("r-2".into()), 0);
    let snapshot = model.replace_history(history(Some("r-2"), json!([])), Value::Null);
    assert_eq!(snapshot["rows"][0]["text"], "Unconfirmed turn");
    assert_eq!(snapshot["rows"][1]["text"], "earlier prompt");
    assert_eq!(snapshot["rows"][2]["text"], "new prompt");
    let old = model.accept(text("r-1", 1, "late reply"));
    assert_eq!(old["activeRun"], "r-2");
    assert_eq!(old["insertAfter"], snapshot["rows"][1]["key"]);
    assert_eq!(old["upsert"][0]["text"], "late reply");
    assert_eq!(model.accept(end("r-1", 2))["activeRun"], "r-2");
    model.accept(end("r-2", 1));
    let snapshot = model.replace_history(
        history(
            None,
            json!([
                {"role":"assistant", "content":"new committed reply", "run_id":"r-2"}
            ]),
        ),
        Value::Null,
    );
    assert_eq!(snapshot["rows"][0]["text"], "new committed reply");
    assert_eq!(snapshot["rows"][1]["text"], "Unconfirmed turn");
    assert_eq!(snapshot["rows"][2]["text"], "earlier prompt");
    assert_eq!(snapshot["rows"][3]["text"], "late reply");
}

#[test]
fn resume_inserts_a_label_for_late_first_frame_without_a_history_reload() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.replace_history(history(Some("r-1"), json!([])), Value::Null);
    model.interrupt();
    model.replace_history(history(None, json!([])), Value::Null);
    let parked = model.resume_composing();
    assert_eq!(parked["upsert"][0]["text"], "Unconfirmed turn");
    assert_eq!(parked["appendOrder"], json!(["unconfirmed/r-1"]));
    model.begin_send("new prompt".into(), 0);
    model.resolve_send("s-1".into(), Some("r-2".into()), 0);
    let late = model.accept(text("r-1", 1, "late first reply"));
    assert_eq!(late["insertAfter"], "unconfirmed/r-1");
    assert_eq!(late["activeRun"], "r-2");
}

#[test]
fn panel_groups_match_rebuild_after_live_and_prepend() {
    let mut projection = GroupProjection::default();
    let row = |key: &str, run: Option<&str>| GroupEntry {
        key: key.to_owned(),
        run: run.map(str::to_owned),
    };
    let mut raw = vec![
        row("a", Some("r")),
        row("b", Some("r")),
        row("note", None),
        row("c", Some("r")),
    ];
    projection.rebuild(raw.clone());
    assert_eq!(projection.layout().0, ["a", "note", "c"]);
    let mut changes = GroupChanges::default();
    projection.replace(2..3, [], &mut changes);
    raw.remove(2);
    assert_eq!(projection.layout().1["a"], ["a", "b", "c"]);
    let unchanged = row("b", Some("r"));
    projection.update(unchanged, &mut changes);
    assert_eq!(changes.splices.len(), 1);
    let prepended = row("older", Some("r"));
    projection.replace(0..0, [prepended.clone()], &mut changes);
    raw.insert(0, prepended);
    let edit = row("b", None);
    projection.update(edit.clone(), &mut changes);
    raw[2] = edit;
    let mut full = GroupProjection::default();
    full.rebuild(raw);
    assert_eq!(projection.layout(), full.layout());
    assert_eq!(projection.layout().1["older"], ["older", "a"]);
    assert_eq!(projection.layout().0, ["older", "b", "c"]);
}

#[test]
fn one_new_chunk_patch_has_constant_size_at_10_or_500_history_rows() {
    let patch_size = |num| {
        let mut model = ChatState::default();
        model.reset("s-1".into());
        let messages: Vec<_> = (0..num).map(|index| json!({"role":"assistant", "content":"a".repeat(100), "timestamp":index.to_string()})).collect();
        model.replace_history(history(Some("r-1"), json!(messages)), Value::Null);
        let patch = model.accept(text("r-1", 7, "chunk"));
        assert_eq!(patch["upsert"].as_array().unwrap().len(), 1);
        serde_json::to_vec(&patch).unwrap().len()
    };
    let (small, large) = (patch_size(10), patch_size(500));
    println!("one upsert: {small} serialized bytes at 10 rows; {large} at 500 rows");
    assert_eq!(small, large);
}

fn joined(run: &str, live: &str) -> Value {
    json!({"topic":"stream.run_joined", "nowMs":1, "data":{"run_id":run, "session_key":"s-1", "joined_run_id":live}})
}

#[test]
fn a_send_folded_into_the_live_run_follows_that_run_instead_of_waiting_forever() {
    // After the send reply: the id was handed out, then folded.
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.begin_send("same text".into(), 0);
    let sent = model.resolve_send("s-1".into(), Some("r-folded".into()), 0);
    assert_eq!(sent["activeRun"], "r-folded");
    let patch = model.accept(joined("r-folded", "r-live"));
    assert_eq!(
        patch["activeRun"], "r-live",
        "Stop follows the run the message joined at once, not after a reload"
    );
    assert_eq!(patch["reconcile"], true);
    assert_eq!(
        patch["unconfirmed"], false,
        "a folded send is not an unconfirmed turn"
    );
    assert_eq!(
        patch["remove"].as_array().unwrap().len(),
        1,
        "its prompt row goes"
    );
    let reload = model.replace_history(
        history(
            Some("r-live"),
            json!([{"role":"user", "content":"same text", "timestamp":"t1", "run_id":"r-live"}]),
        ),
        Value::Null,
    );
    assert_eq!(
        reload["activeRun"], "r-live",
        "Stop now tracks the run that answers"
    );
    assert_eq!(
        model.accept(text("r-live", 1, "answer"))["upsert"][0]["text"],
        "answer"
    );

    // Before the send reply: the frame is held and applied on resolve.
    let mut early = ChatState::default();
    early.reset("s-1".into());
    early.begin_send("same text".into(), 0);
    early.accept(joined("r-folded", "r-live"));
    early.accept(text("r-live", 1, "held answer"));
    let patch = early.resolve_send("s-1".into(), Some("r-folded".into()), 1);
    assert_eq!(patch["activeRun"], "r-live");
    assert_eq!(patch["reconcile"], true);
    assert!(
        patch.to_string().contains("held answer"),
        "the joined run's frames held after the handoff are applied too"
    );
}

/// The joined run can finish while the reload the handoff asked for is still
/// in flight. Its terminal frame ends it, and a snapshot read before that end
/// must not bring it back as live.
#[test]
fn the_joined_run_ending_before_the_reload_returns_stays_ended() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.begin_send("same text".into(), 0);
    model.resolve_send("s-1".into(), Some("r-folded".into()), 0);
    model.accept(joined("r-folded", "r-live"));
    model.accept(text("r-live", 1, "answer"));
    let ended = model.accept(end("r-live", 2));
    assert_eq!(ended["activeRun"], Value::Null);
    assert_eq!(ended["terminalRun"], "r-live");

    // The reload was read before the end landed: it still names r-live.
    let reload = model.replace_history(
        history(
            Some("r-live"),
            json!([{"role":"user", "content":"same text", "timestamp":"t1", "run_id":"r-live"}]),
        ),
        Value::Null,
    );
    assert_eq!(
        reload["activeRun"],
        Value::Null,
        "a run already seen ending is not adopted again"
    );
}

/// The handoff is the only frame a folded send ever gets, so a full or
/// expired early buffer must not lose it.
#[test]
fn an_early_handoff_survives_a_full_or_expired_buffer() {
    let mut crowded = ChatState::default();
    crowded.reset("s-1".into());
    crowded.begin_send("same text".into(), 0);
    for seq in 1..=70 {
        crowded.accept(text("r-other", seq, "noise"));
    }
    crowded.accept(joined("r-folded", "r-live"));
    let patch = crowded.resolve_send("s-1".into(), Some("r-folded".into()), 1);
    assert_eq!(patch["activeRun"], "r-live");
    assert_eq!(patch["reconcile"], true);

    let mut expired = ChatState::default();
    expired.reset("s-1".into());
    expired.begin_send("same text".into(), 0);
    expired.accept(joined("r-folded", "r-live"));
    let patch = expired.resolve_send("s-1".into(), Some("r-folded".into()), 20_000);
    assert_eq!(patch["activeRun"], "r-live");
    assert_eq!(patch["reconcile"], true);
}

fn presented(rev: &str, complete: bool) -> Value {
    json!({"session_instance":"one","run_id":"r","revision":rev,"block":{
        "catalog_version":2,"id":"estimate","fallback":"fallback","complete":complete,
        "layout":[{"id":"count"}],"components":[{"type":"input","id":"count","label":"Quantity"}],
        "inputs":{"count":"2"},"series":[]}})
}

fn answer_event(rev: &str, complete: bool) -> Value {
    let mut data = presented(rev, complete);
    data["type"] = json!("chat_answer");
    data["session_key"] = json!("s-1");
    json!({"topic":"stream.chat_answer","data":data})
}

fn answer_history(active: Option<&str>, messages: Value) -> Value {
    let mut page = history(active, messages);
    page["session_instance"] = json!("one");
    page
}

fn stamped() -> Value {
    json!({"role":"assistant","content":"fallback","run_id":"r","source_seq":42,"answer":presented("2",true)})
}

#[test]
fn chat_answer_sealed_preview_only_bridges_the_terminal_commit_read() {
    for case in [
        "stamp",
        "missing",
        "active stamp",
        "active missing",
        "plain",
        "other",
        "revoked",
        "stale",
        "active",
        "ordinary",
        "wrong run",
        "next",
        "admitted",
        "interrupted",
        "hook",
    ] {
        let mut model = ChatState::default();
        model.reset("s-1".into());
        model.replace_history(answer_history(Some("r"), json!([])), Value::Null);
        let first = model.accept(answer_event("2", true));
        let key = &first["upsert"][0]["key"];
        if case == "hook" {
            model.accept(json!({"topic":"stream.response_chunk","data":{"run_id":"r","seq":1,"is_final":true,"content":"stopped"}}));
        } else {
            model.accept(end("r", 1));
        }
        let mut page = answer_history(
            None,
            json!([{"role":"assistant","content":"different","source_seq":42}]),
        );
        page["terminal_run"] = json!("r");
        match case {
            "plain" => page["messages"][0]["run_id"] = json!("r"),
            "other" => page["session_instance"] = json!("two"),
            "revoked" => page["session_instance"] = Value::Null,
            "stale" => page["live_status_stale"] = json!(true),
            "active stamp" | "active missing" => page["active_run"] = json!("r"),
            "active" => page["active_run"] = json!("next"),
            "ordinary" => page["terminal_run"] = Value::Null,
            "wrong run" => page["terminal_run"] = json!("other"),
            _ => {}
        }
        let snapshot = model.replace_history(page.clone(), Value::Null);
        let rows: Vec<_> = snapshot["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["kind"] == "answer")
            .collect();
        if !matches!(
            case,
            "stamp"
                | "missing"
                | "active stamp"
                | "active missing"
                | "next"
                | "admitted"
                | "interrupted"
        ) {
            assert!(rows.is_empty(), "{case}");
            continue;
        }
        assert_eq!(rows.len(), 1, "{case}");
        assert_eq!(rows[0]["key"], *key);
        assert!(rows[0]["source_seq"].is_null());
        assert!(snapshot["activeRun"].is_null());
        assert_eq!(snapshot["unconfirmedRuns"], json!(["r"]));
        if matches!(case, "next" | "admitted" | "interrupted") {
            let patch = match case {
                "next" => model.begin_send("next".into(), 2),
                "admitted" => model.accept(json!({"topic":"stream.run_accepted","data":{"run_id":"new","session_key":"s-1"}})),
                _ => model.interrupt(),
            };
            assert_eq!(patch["remove"], json!([key]));
            continue;
        }
        let stamped_on_reread = matches!(case, "stamp" | "active stamp");
        if stamped_on_reread {
            page["active_run"] = Value::Null;
            page["messages"] = json!([stamped()]);
        }
        let confirmed = model.replace_history(page, Value::Null);
        let rows: Vec<_> = confirmed["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["kind"] == "answer")
            .collect();
        assert_eq!(rows.len(), usize::from(stamped_on_reread));
        if stamped_on_reread {
            assert_eq!(rows[0]["key"], *key);
            assert_eq!(rows[0]["source_seq"], "42");
        }
    }
}

#[test]
fn chat_answer_has_one_key_across_tool_text_revision_and_history() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.replace_history(answer_history(Some("r"), json!([])), Value::Null);
    model.accept(tool("r", 1, start_tool()));
    let first = model.accept(answer_event("1", false));
    let key = &first["upsert"][0]["key"];
    assert_eq!(first["upsert"][0]["kind"], "answer");
    assert_eq!(first["appendOrder"], json!([key]));
    for (seq, token) in [(2, "a"), (3, "b")] {
        let patch = model.accept(text("r", seq, token));
        assert_eq!(patch["upsert"][0]["kind"], "text");
        assert_eq!(patch["upsert"][0]["assistant_run_id"], "r");
        assert!(patch["upsert"][0].get("settled_run_id").is_none());
        assert!(!patch.to_string().contains("estimate"));
    }
    let next = model.accept(answer_event("2", true));
    assert_eq!(next["upsert"][0]["key"], *key);
    assert_eq!(next["appendOrder"], json!([]));
    for rev in ["2", "1", "3"] {
        assert_eq!(model.accept(answer_event(rev, true))["upsert"], json!([]));
    }
    model.accept(end("r", 4));
    for _ in 0..2 {
        let snapshot = model.replace_history(answer_history(None, json!([stamped()])), Value::Null);
        let answers: Vec<_> = snapshot["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["kind"] == "answer")
            .collect();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0]["key"], *key);
        let prose = snapshot["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["role"] == "assistant")
            .unwrap();
        assert_eq!(prose["assistant_run_id"], "r");
        assert_eq!(answers[0]["source_seq"], "42");
    }
}

#[test]
fn chat_answer_waits_for_first_authorized_active_history_once() {
    let mut model = ChatState::default();
    model.begin_send("q".into(), 0);
    model.accept(answer_event("1", false));
    let ack = model.resolve_send("s-1".into(), Some("r".into()), 1);
    assert_eq!(ack["requestAnswerHistory"], true);
    assert_eq!(ack["upsert"], json!([]));
    let newer = model.accept(answer_event("2", true));
    assert!(newer["requestAnswerHistory"].is_null());
    assert_eq!(newer["upsert"], json!([]));
    let snapshot = model.replace_history(answer_history(Some("r"), json!([])), Value::Null);
    assert_eq!(snapshot["rows"][1]["answer"], presented("2", true));
    let empty = model.replace_history(history(None, json!([])), Value::Null);
    assert!(!empty.to_string().contains("estimate"));
    assert_eq!(model.accept(answer_event("3", true))["upsert"], json!([]));
}

#[test]
fn chat_answer_checks_topic_type_scope_run_and_block_before_folding() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.replace_history(answer_history(Some("r"), json!([])), Value::Null);
    for (at, value) in [
        ("/topic", json!("stream.unknown")),
        ("/data/type", json!("response_chunk")),
        ("/data/session_key", json!("other")),
        ("/data/run_id", json!("other")),
        ("/data/session_instance", json!("other")),
        ("/data/block/catalog_version", json!(5)),
        ("/data/revision", json!("0")),
        ("/data/block/components", json!([])),
    ] {
        let mut event = answer_event("1", false);
        *event.pointer_mut(at).unwrap() = value;
        let patch = model.accept(event);
        assert_eq!(patch["upsert"], json!([]), "{at}");
        assert!(patch["requestAnswerHistory"].is_null());
    }
    let first = model.accept(answer_event("1", false));
    assert_eq!(first["upsert"][0]["kind"], "answer");
    let mut renamed = answer_event("2", true);
    renamed["data"]["block"]["id"] = json!("other");
    assert_eq!(model.accept(renamed)["upsert"], json!([]));
    let mut next = answer_history(Some("r"), json!([]));
    next["session_instance"] = json!("other");
    let snapshot = model.replace_history(next, Value::Null);
    assert!(!snapshot.to_string().contains("estimate"));
    assert_eq!(model.accept(answer_event("2", true))["upsert"], json!([]));
}

#[test]
fn chat_answer_history_requires_a_complete_final_assistant_stamp_and_falls_back_per_row() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    for (at, value) in [
        ("/role", json!("user")),
        ("/role", json!("tool")),
        ("/source_seq", Value::Null),
        ("/source_seq", json!("42")),
        ("/run_id", json!("another")),
        ("/answer/session_instance", json!("other")),
        ("/answer/block/complete", json!(false)),
        ("/answer/block/catalog_version", json!(1)),
        ("/answer/block/components", json!([{"type":"unknown"}])),
    ] {
        let mut message = stamped();
        *message.pointer_mut(at).unwrap() = value;
        let snapshot = model.replace_history(
            answer_history(None, json!([{"role":"user","content":"q"},message])),
            Value::Null,
        );
        assert_eq!(snapshot["rows"][0]["text"], "q", "{at}");
        assert!(!snapshot.to_string().contains("estimate"), "{at}");
        if message["role"] != "tool" {
            assert_eq!(snapshot["rows"][1]["text"], "fallback");
        }
    }
    let snapshot = model.replace_history(
        answer_history(
            None,
            json!([stamped(),{"role":"assistant","run_id":"r","content":"last"}]),
        ),
        Value::Null,
    );
    assert!(!snapshot.to_string().contains("estimate"));
    let snapshot = model.replace_history(history(None, json!([stamped()])), Value::Null);
    assert_eq!(snapshot["rows"][0]["text"], "fallback");
    assert!(!snapshot.to_string().contains("estimate"));
}

#[test]
fn chat_answer_prepend_keeps_the_original_sequence_and_rejects_a_foreign_instance() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let mut tail = paged_history(
        None,
        json!([{"message_id":"50","role":"user","content":"q"}]),
        None,
        Some("b"),
        "ready",
    );
    tail["session_instance"] = json!("one");
    model.replace_history(tail.clone(), Value::Null);
    let mut message = stamped();
    message["message_id"] = json!("42");
    let mut page = paged_history(None, json!([message]), Some("b"), None, "ready");
    page["session_instance"] = json!("other");
    assert!(model.prepend_history(page.clone(), "b".into()).is_null());
    page["session_instance"] = json!("one");
    let mut foreign = page.clone();
    foreign["session_key"] = json!("other");
    assert!(model.prepend_history(foreign, "b".into()).is_null());
    let older = model.prepend_history(page, "b".into());
    assert_eq!(older["rows"][0]["source_seq"], "42");
    let replay = model.replace_history(tail, Value::Null);
    assert_eq!(replay["rows"], older["rows"]);
    let lost = model.interrupt();
    assert_eq!(lost["remove"], json!([older["rows"][0]["key"]]));
}

#[test]
fn chat_answer_error_cancel_and_disconnect_remove_unconfirmed_blocks() {
    for terminal in [
        json!({"topic":"stream.run_error","data":{"run_id":"r","seq":1}}),
        json!({"topic":"stream.run_complete","data":{"run_id":"r","seq":1,"summary":{"terminate_reason":"cancelled"}}}),
        Value::Null,
    ] {
        let mut model = ChatState::default();
        model.reset("s-1".into());
        model.replace_history(answer_history(Some("r"), json!([])), Value::Null);
        let first = model.accept(answer_event("1", true));
        let patch = if terminal.is_null() {
            model.interrupt()
        } else {
            model.accept(terminal)
        };
        assert_eq!(patch["remove"], first["appendOrder"]);
        let snapshot = model.replace_history(answer_history(None, json!([])), Value::Null);
        assert!(!snapshot.to_string().contains("estimate"));
        assert_eq!(model.accept(answer_event("2", true))["upsert"], json!([]));
    }
}

#[test]
fn chat_answer_handoff_uses_only_the_joined_run_and_rejects_late_detached_frames() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.replace_history(answer_history(None, json!([])), Value::Null);
    model.begin_send("question".into(), 0);
    let mut own = answer_event("1", true);
    own["data"]["run_id"] = json!("own");
    model.accept(own);
    model.accept(joined("own", "r"));
    model.accept(answer_event("1", false));
    let ack = model.resolve_send("s-1".into(), Some("own".into()), 1);
    assert_eq!(ack["upsert"].as_array().unwrap().len(), 1);
    assert_eq!(ack["upsert"][0]["answer"]["run_id"], "r");
    let admitted = model
        .accept(json!({"topic":"stream.run_accepted","data":{"run_id":"new","session_key":"s-1"}}));
    assert_eq!(admitted["remove"], ack["appendOrder"]);
    assert_eq!(model.accept(answer_event("2", true))["upsert"], json!([]));
}

#[test]
fn chat_answer_same_live_run_survives_tokens_during_authorization_and_refresh() {
    let mut model = ChatState::default();
    model.begin_send("q".into(), 0);
    let ack = model.resolve_send("s-1".into(), Some("r".into()), 1);
    assert!(ack["requestAnswerHistory"].is_null());
    assert_eq!(
        model.accept(answer_event("1", false))["requestAnswerHistory"],
        true
    );
    let mut page = answer_history(Some("r"), json!([]));
    page["live_status_stale"] = json!(true);
    for seq in [1, 2] {
        model.accept(text("r", seq, "a"));
        let snapshot = model.replace_history(page.clone(), Value::Null);
        assert_eq!(snapshot["rows"][1]["kind"], "answer");
        assert_eq!(snapshot["rows"][2]["kind"], "text");
    }
    page["active_run"] = json!("next");
    let snapshot = model.replace_history(page, Value::Null);
    assert!(!snapshot.to_string().contains("estimate"));
    assert_eq!(model.accept(answer_event("2", true))["upsert"], json!([]));
}

#[test]
fn chat_answer_stale_authorization_cannot_revive_an_ended_or_interrupted_run() {
    for finish in [
        end("r", 1),
        json!({"topic":"stream.run_error","data":{"run_id":"r","seq":1}}),
        Value::Null,
    ] {
        let mut model = ChatState::default();
        model.begin_send("q".into(), 0);
        model.resolve_send("s-1".into(), Some("r".into()), 1);
        model.accept(answer_event("1", true));
        if finish.is_null() {
            model.interrupt();
        } else {
            model.accept(finish);
        }
        let mut page = answer_history(Some("r"), json!([]));
        page["live_status_stale"] = json!(true);
        let snapshot = model.replace_history(page, Value::Null);
        assert!(!snapshot.to_string().contains("estimate"));
        assert_eq!(model.accept(answer_event("2", true))["upsert"], json!([]));
    }
}

#[test]
fn chat_answer_first_read_without_active_run_uses_only_the_committed_stamp() {
    for messages in [json!([]), json!([stamped()])] {
        let mut model = ChatState::default();
        model.begin_send("q".into(), 0);
        model.accept(answer_event("1", false));
        model.resolve_send("s-1".into(), Some("r".into()), 1);
        let snapshot = model.replace_history(answer_history(None, messages.clone()), Value::Null);
        if messages == json!([]) {
            assert!(!snapshot.to_string().contains("estimate"));
        } else {
            assert_eq!(snapshot["rows"][0]["answer"], presented("2", true));
            assert_eq!(snapshot["rows"][0]["source_seq"], "42");
        }
        assert_eq!(model.accept(answer_event("2", true))["upsert"], json!([]));
    }
}

#[test]
fn chat_answer_replayed_admission_cannot_replace_a_committed_answer() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.replace_history(answer_history(None, json!([stamped()])), Value::Null);
    model.accept(json!({"topic":"stream.run_accepted","data":{"run_id":"r","session_key":"s-1"}}));
    assert_eq!(model.accept(answer_event("1", false))["upsert"], json!([]));
    let snapshot = model.apply_history_details(vec![], Value::Null);
    assert_eq!(snapshot["rows"][0]["answer"], presented("2", true));
}

fn answer_admission() -> Value {
    json!({"topic":"stream.run_accepted","data":{"run_id":"r","session_key":"s-1"}})
}

#[test]
fn chat_answer_replayed_admission_cannot_upgrade_plain_or_budget_limited_history() {
    for row in [
        json!({"role":"assistant","content":"plain","run_id":"r"}),
        json!({"role":"assistant","content":"fallback","run_id":"r","source_seq":42}),
    ] {
        let mut model = ChatState::default();
        model.reset("s-1".into());
        model.replace_history(answer_history(None, json!([row])), Value::Null);
        model.accept(answer_admission());
        assert_eq!(model.accept(answer_event("1", false))["upsert"], json!([]));
        assert_eq!(model.accept(text("r", 2, "late"))["upsert"], json!([]));
    }
}

#[test]
fn chat_answer_cancelled_plain_history_rejects_replay_after_another_run_ends() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.replace_history(answer_history(Some("r"), json!([])), Value::Null);
    model.accept(json!({"topic":"stream.run_complete","data":{"run_id":"r","seq":1,"summary":{"terminate_reason":"cancelled"}}}));
    let rows = json!([{"role":"assistant","content":"partial","run_id":"r"}]);
    model.replace_history(answer_history(Some("next"), rows), Value::Null);
    model.accept(end("next", 1));
    model.accept(answer_admission());
    assert_eq!(model.accept(answer_event("1", false))["upsert"], json!([]));
}

#[test]
fn chat_answer_active_intermediate_assistant_text_allows_admission() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let rows = json!([{"role":"assistant","content":"checking","run_id":"r"}]);
    model.replace_history(answer_history(Some("r"), rows), Value::Null);
    model.accept(answer_admission());
    assert_eq!(
        model.accept(text("r", 1, "result"))["upsert"][0]["kind"],
        "text"
    );
    assert_eq!(
        model.accept(answer_event("1", false))["upsert"][0]["kind"],
        "answer"
    );
}

#[test]
fn chat_answer_late_idle_history_preserves_authorized_run_before_first_frame() {
    for stale in [true, false] {
        let mut model = ChatState::default();
        model.reset("s-1".into());
        let mut idle = answer_history(None, json!([]));
        model.replace_history(idle.clone(), Value::Null);
        model.accept(answer_admission());
        idle["live_status_stale"] = json!(stale);
        model.replace_history(idle, Value::Null);
        model.replace_history(answer_history(Some("r"), json!([])), Value::Null);
        assert_eq!(
            model.accept(answer_event("1", false))["upsert"][0]["kind"],
            "answer"
        );
    }
}

#[test]
fn chat_answer_stale_idle_history_cannot_grant_an_instance_before_admission() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let mut idle = answer_history(None, json!([]));
    idle["live_status_stale"] = json!(true);
    model.replace_history(idle, Value::Null);
    model.accept(answer_admission());
    let patch = model.accept(answer_event("1", false));
    assert_eq!(patch["upsert"], json!([]));
    assert_eq!(patch["requestAnswerHistory"], true);
    let snapshot = model.replace_history(answer_history(Some("r"), json!([])), Value::Null);
    assert_eq!(snapshot["rows"][0]["kind"], "answer");
}

#[test]
fn chat_answer_stale_waiting_confirmation_does_not_authorize_the_next_run() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.accept(answer_admission());
    model.accept(answer_event("1", false));
    let mut page = answer_history(Some("r"), json!([]));
    page["live_status_stale"] = json!(true);
    let snapshot = model.replace_history(page, Value::Null);
    assert_eq!(snapshot["rows"][0]["kind"], "answer");
    model.accept(end("r", 1));
    let mut admission = answer_admission();
    admission["data"]["run_id"] = json!("next");
    model.accept(admission);
    let mut event = answer_event("1", false);
    event["data"]["run_id"] = json!("next");
    let patch = model.accept(event);
    assert_eq!(patch["upsert"], json!([]));
    assert_eq!(patch["requestAnswerHistory"], true);
}

fn authorized_chat() -> ChatState {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.replace_history(answer_history(None, json!([])), Value::Null);
    model
}

#[test]
fn chat_answer_late_page_without_run_preserves_visible_revision() {
    for (active, stale) in [
        (None, true),
        (None, false),
        (Some("previous"), true),
        (Some("r"), true),
    ] {
        for first in [true, false] {
            let mut model = authorized_chat();
            model.accept(answer_admission());
            if first {
                model.accept(answer_event("1", false));
            }
            let mut late = answer_history(active, json!([]));
            late["live_status_stale"] = json!(stale);
            let snapshot = model.replace_history(late, Value::Null);
            if first {
                assert_eq!(snapshot["rows"][0]["answer"], presented("1", false));
            } else {
                assert_eq!(
                    model.accept(answer_event("1", false))["upsert"][0]["kind"],
                    "answer"
                );
            }
            model.replace_history(answer_history(Some("r"), json!([])), Value::Null);
            assert_eq!(
                model.accept(answer_event("2", true))["upsert"][0]["answer"],
                presented("2", true)
            );
        }
    }
}

#[test]
fn chat_answer_late_committed_text_waits_for_active_confirmation() {
    for first in [true, false] {
        let mut model = authorized_chat();
        model.accept(answer_admission());
        if first {
            model.accept(answer_event("1", false));
        }
        let rows = json!([{"role":"assistant","content":"checking","run_id":"r"}]);
        let mut late = answer_history(None, rows.clone());
        late["live_status_stale"] = json!(true);
        let snapshot = model.replace_history(late, Value::Null);
        assert!(!snapshot.to_string().contains("estimate"));
        assert_eq!(
            model.accept(text("r", 1, "result"))["upsert"][0]["kind"],
            "text"
        );
        let patch = model.accept(answer_event("2", true));
        assert_eq!(patch["upsert"], json!([]));
        if !first {
            assert_eq!(patch["requestAnswerHistory"], true);
        }
        let snapshot = model.replace_history(answer_history(Some("r"), rows), Value::Null);
        assert!(snapshot["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["answer"] == presented("2", true)));
    }
}

#[test]
fn chat_answer_late_active_stamp_always_wins_over_live_revision() {
    let mut model = authorized_chat();
    model.accept(answer_admission());
    model.accept(answer_event("1", false));
    let mut page = answer_history(Some("r"), json!([stamped()]));
    page["live_status_stale"] = json!(true);
    let snapshot = model.replace_history(page, Value::Null);
    assert_eq!(snapshot["rows"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["rows"][1]["text"], "fallback");
    assert_eq!(snapshot["rows"][0]["source_seq"], "42");
    assert_eq!(model.accept(answer_event("3", true))["upsert"], json!([]));
}

#[test]
fn chat_answer_late_history_preserves_only_confirmed_intermediate_admission() {
    for active in [None, Some("previous"), Some("r")] {
        for invalidation in [
            "none",
            "ended",
            "terminal",
            "interrupt",
            "changed",
            "revoked",
            "successor",
        ] {
            let mut model = authorized_chat();
            let rows = json!([{"role":"assistant","content":"checking","run_id":"r"}]);
            model.replace_history(answer_history(Some("r"), rows.clone()), Value::Null);
            let mut late = answer_history(active, rows.clone());
            late["live_status_stale"] = json!(true);
            match invalidation {
                "ended" => {
                    model.replace_history(answer_history(None, rows), Value::Null);
                }
                "terminal" => {
                    model.accept(end("r", 1));
                }
                "interrupt" => {
                    model.interrupt();
                }
                "changed" => late["session_instance"] = json!("two"),
                "revoked" => late["session_instance"] = Value::Null,
                "successor" => {
                    model.replace_history(answer_history(Some("next"), rows), Value::Null);
                }
                _ => {}
            }
            model.replace_history(late, Value::Null);
            model.accept(answer_admission());
            let allowed = invalidation == "none";
            assert_eq!(
                model.accept(text("r", 1, "result"))["upsert"][0]["kind"] == "text",
                allowed,
                "{invalidation}"
            );
            let patch = model.accept(answer_event("1", false));
            assert_eq!(patch["upsert"], json!([]), "{invalidation}");
            assert_eq!(
                patch["requestAnswerHistory"] == true,
                allowed,
                "{invalidation}"
            );
        }
    }
}

#[test]
fn chat_answer_stale_intermediate_rows_require_confirmed_source_sequences() {
    for known in [false, true] {
        for first in [false, true] {
            for seq in [Some(42), Some(43), None] {
                let mut model = authorized_chat();
                let mut row =
                    json!({"role":"assistant","content":"checking","run_id":"r","source_seq":42});
                if known {
                    model.replace_history(answer_history(Some("r"), json!([row])), Value::Null);
                }
                model.accept(answer_admission());
                if first {
                    model.accept(answer_event("1", false));
                }
                row["source_seq"] = json!(seq);
                let mut late = answer_history(None, json!([row]));
                late["live_status_stale"] = json!(true);
                let snapshot = model.replace_history(late.clone(), Value::Null);
                let confirmed = known && seq == Some(42);
                assert_eq!(
                    snapshot.to_string().contains("estimate"),
                    first && confirmed
                );
                assert_eq!(
                    snapshot["requestAnswerHistory"] == true,
                    first && !confirmed
                );
                let patch = model.accept(answer_event("2", false));
                assert_eq!(patch["upsert"][0]["kind"] == "answer", confirmed);
                assert_eq!(patch["requestAnswerHistory"] == true, !first && !confirmed);
                let again = model.replace_history(late, Value::Null);
                assert!(again["requestAnswerHistory"].is_null());
                let next = model.accept(answer_event("3", true));
                assert!(next["requestAnswerHistory"].is_null());
                assert_eq!(next["upsert"][0]["kind"] == "answer", confirmed);
                let fresh =
                    model.replace_history(answer_history(Some("r"), json!([row])), Value::Null);
                assert!(fresh["rows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["answer"] == presented("3", true)));
            }
        }
    }
}

#[test]
fn chat_answer_confirmed_sources_do_not_survive_invalidation() {
    for invalidation in [
        "terminal",
        "interrupt",
        "revoked",
        "changed",
        "successor",
        "committed",
    ] {
        let mut model = authorized_chat();
        let rows = json!([{"role":"assistant","content":"checking","run_id":"r","source_seq":42}]);
        model.replace_history(answer_history(Some("r"), rows.clone()), Value::Null);
        model.accept(answer_admission());
        model.accept(answer_event("1", false));
        let mut late = answer_history(None, rows.clone());
        late["live_status_stale"] = json!(true);
        match invalidation {
            "terminal" => {
                model.accept(end("r", 1));
            }
            "interrupt" => {
                model.interrupt();
            }
            "revoked" | "changed" => {
                let mut replacement = answer_history(Some("r"), rows);
                replacement["session_instance"] = if invalidation == "revoked" {
                    Value::Null
                } else {
                    json!("two")
                };
                model.replace_history(replacement, Value::Null);
            }
            "successor" => {
                let mut next = answer_admission();
                next["data"]["run_id"] = json!("next");
                model.accept(next);
            }
            _ => {
                model.replace_history(answer_history(None, rows), Value::Null);
            }
        }
        let snapshot = model.replace_history(late, Value::Null);
        assert!(!snapshot.to_string().contains("estimate"), "{invalidation}");
        assert!(snapshot["requestAnswerHistory"].is_null(), "{invalidation}");
        model.accept(answer_admission());
        let patch = model.accept(answer_event("2", true));
        assert_eq!(patch["upsert"], json!([]), "{invalidation}");
        assert!(patch["requestAnswerHistory"].is_null(), "{invalidation}");
    }
}

#[test]
fn chat_answer_late_source_before_admission_cannot_borrow_a_confirmed_sequence() {
    for seq in [Some(42), Some(43), None] {
        let mut model = authorized_chat();
        let mut row = json!({"role":"assistant","content":"checking","run_id":"r","source_seq":42});
        model.replace_history(answer_history(Some("r"), json!([row])), Value::Null);
        row["source_seq"] = json!(seq);
        let mut late = answer_history(None, json!([row]));
        late["live_status_stale"] = json!(true);
        model.replace_history(late, Value::Null);
        model.accept(answer_admission());
        let patch = model.accept(answer_event("1", false));
        assert_eq!(patch["upsert"][0]["kind"] == "answer", seq == Some(42));
        assert_eq!(patch["requestAnswerHistory"] == true, seq != Some(42));
    }
}

#[test]
fn chat_answer_unnumbered_intermediate_rows_need_fresh_confirmation_after_replacement() {
    for replacement in [None, Some("checking"), Some("different")] {
        let mut model = authorized_chat();
        let mut row = json!({"role":"assistant","content":"checking","run_id":"r"});
        model.replace_history(answer_history(Some("r"), json!([row])), Value::Null);
        if let Some(content) = replacement {
            row["content"] = json!(content);
            let mut late = answer_history(None, json!([row]));
            late["live_status_stale"] = json!(true);
            model.replace_history(late, Value::Null);
        }
        model.accept(answer_admission());
        let patch = model.accept(answer_event("1", false));
        assert_eq!(
            patch["upsert"][0]["kind"] == "answer",
            replacement.is_none()
        );
        assert_eq!(patch["requestAnswerHistory"] == true, replacement.is_some());
        let next = model.accept(answer_event("2", true));
        assert!(next["requestAnswerHistory"].is_null());
        assert_eq!(next["upsert"][0]["kind"] == "answer", replacement.is_none());
        let fresh = model.replace_history(answer_history(Some("r"), json!([row])), Value::Null);
        assert!(fresh["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["answer"] == presented("2", true)));
    }
}

#[test]
fn workspace_feedback_follows_only_the_authorized_history_message() {
    let mut state = ChatState::default();
    state.reset("qa".into());
    let item = json!({"key":{"session":"qa","kind":"sheet","id":"private-sheet"},
        "session_instance":"one","revision":"7","component":"grid",
        "range":{"type":"cells","rows":["sensitive-r","r2"],"columns":["c1","c2"]}});
    let plain = json!({"role":"user","content":"Review"});
    let marked =
        json!({"role":"user","content":"Review","workspace_feedback":{"version":1,"items":[item]}});
    let page =
        |messages: Value| json!({"session_key":"qa","session_instance":"one","messages":messages});
    let note = json!({"ranges":1,"cells":4});
    for messages in [json!([plain, marked]), json!([plain, marked, plain])] {
        let output = state.replace_history(page(messages), Value::Null);
        assert_eq!(output["rows"][0]["text"], "Review");
        assert_eq!(output["rows"][1]["text"], "Review");
        assert!(output["rows"][0].get("workspace_feedback").is_none());
        assert_eq!(output["rows"][1]["workspace_feedback"], note);
        assert!(!output.to_string().contains("sensitive-r"));
        assert!(!output.to_string().contains("private-sheet"));
    }
    let interrupt = state.interrupt();
    assert_eq!(interrupt["upsert"][0]["key"], "history//user//1");
    assert_eq!(interrupt["upsert"].as_array().unwrap().len(), 1);
    let mut injected = marked.clone();
    injected["workspace_feedback"]["items"][0]["value"] = json!("secret");
    let mut legacy = page(json!([marked, injected]));
    legacy.as_object_mut().unwrap().remove("session_instance");
    let output = state.replace_history(legacy, Value::Null);
    assert!(output["rows"][0].get("workspace_feedback").is_none());
    let output = state.replace_history(page(json!([injected])), Value::Null);
    assert!(output["rows"][0].get("workspace_feedback").is_none());
    assert!(!output.to_string().contains("secret"));
    for (path, value) in [
        ("/role", json!("assistant")),
        (
            "/workspace_feedback/items/0/range/rows",
            json!((0..129).map(|i| i.to_string()).collect::<Vec<_>>()),
        ),
        ("/workspace_feedback", Value::Null),
        ("/workspace_feedback/version", json!(2)),
        ("/workspace_feedback/items/0/session_instance", json!("two")),
        ("/workspace_feedback/items/0/key/session", json!("other")),
        ("/workspace_feedback/items/0/revision", json!("0")),
        ("/workspace_feedback/items/0/range/rows", json!([])),
        (
            "/workspace_feedback/items/0/range/rows",
            json!(["r2", "r2"]),
        ),
        (
            "/workspace_feedback/items/0/key/id",
            json!("x".repeat(32768)),
        ),
        ("/workspace_feedback/items", json!(vec![item.clone(); 9])),
    ] {
        let mut bad = marked.clone();
        *bad.pointer_mut(path).unwrap() = value;
        let output = state.replace_history(page(json!([plain, bad])), Value::Null);
        assert_eq!(output["rows"][1]["text"], "Review");
        assert!(
            output["rows"][1].get("workspace_feedback").is_none(),
            "{path}"
        );
    }
}

#[test]
fn workspace_feedback_prepend_reread_and_interrupt_keep_scope() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let item = json!({"key":{"session":"s-1","kind":"sheet","id":"private-sheet"},
        "session_instance":"one","revision":"7","component":"grid",
        "range":{"type":"cells","rows":["r"],"columns":["c"]}});
    let marked = json!({"message_id":"42","role":"user","content":"Q","workspace_feedback":{"version":1,"items":[item,item]}});
    let mut tail = paged_history(
        None,
        json!([{"message_id":"50","role":"user","content":"Q"}]),
        None,
        Some("b"),
        "ready",
    );
    tail["session_instance"] = json!("one");
    model.replace_history(tail.clone(), Value::Null);
    let mut page = paged_history(None, json!([marked]), Some("b"), None, "ready");
    page["session_instance"] = json!("one");
    let older = model.prepend_history(page.clone(), "b".into());
    assert_eq!(
        older["rows"][0]["workspace_feedback"],
        json!({"ranges":2,"cells":2})
    );
    let reread = model.replace_history(tail.clone(), Value::Null);
    assert_eq!(reread["rows"], older["rows"]);
    let interrupted = model.interrupt();
    assert_eq!(interrupted["upsert"][0]["key"], older["rows"][0]["key"]);
    assert_eq!(interrupted["upsert"][0]["text"], "Q");
    assert!(interrupted["upsert"][0].get("workspace_feedback").is_none());
    tail["session_instance"] = json!("two");
    let switched = model.replace_history(tail, Value::Null);
    assert_eq!(switched["rows"].as_array().unwrap().len(), 1);
    assert!(model.prepend_history(page, "b".into()).is_null());
}

#[test]
fn workspace_feedback_retained_prefix_follows_sheet_grant() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let item = json!({"key":{"session":"s-1","kind":"sheet","id":"private-sheet"},
        "session_instance":"one","revision":"7","component":"grid",
        "range":{"type":"cells","rows":["r"],"columns":["c"]}});
    let marked = json!({"message_id":"42","role":"user","content":"Older","workspace_feedback":{"version":1,"items":[item]}});
    let mut tail = paged_history(
        None,
        json!([{"message_id":"50","role":"user","content":"Latest"}]),
        None,
        Some("b"),
        "ready",
    );
    tail["session_instance"] = json!("one");
    let mut page = paged_history(None, json!([marked.clone()]), Some("b"), Some("a"), "ready");
    page["session_instance"] = json!("one");
    model.bind_feedback_grant("first".into());
    model.replace_history(tail.clone(), Value::Null);
    let older = model.prepend_history(page, "b".into());
    assert_eq!(older["rows"][0]["workspace_feedback"]["cells"], 1);
    model.bind_feedback_grant("first".into());
    let same = model.replace_history(tail.clone(), Value::Null);
    assert_eq!(same["rows"], older["rows"]);
    model.bind_feedback_grant("second".into());
    tail["messages"][0]["workspace_feedback"] = marked["workspace_feedback"].clone();
    let next = model.replace_history(tail, Value::Null);
    assert_eq!(next["rows"][0]["key"], older["rows"][0]["key"]);
    assert_eq!(next["rows"][0]["text"], "Older");
    assert!(next["rows"][0].get("workspace_feedback").is_none());
    assert_eq!(next["rows"][1]["workspace_feedback"]["cells"], 1);
    assert_eq!(next["nextBefore"], "a");
}

fn evidence_tool(run: &str, request: u64, row: u64, head: u64) -> Value {
    json!({"role":"tool","message_id":format!("s-1:{row}"),"content":"PRIVATE_TOOL",
        "tool_call":{"name":"code_check","run_id":run,"status":"succeeded","call_id":"repeat",
        "observed_through":head,"request_row_id":format!("s-1:{request}"),
        "evidence_revision":(request+1).to_string(),"delivery_missing":false,
        "code_check":{"truncated":false,"diagnostics":[],"execution":{"kind":"test",
        "process":{"status":"not_run"},"output_truncated":false,"drain_incomplete":false}}}})
}

fn evidence_page(messages: Value, before: Option<&str>, next: Option<&str>) -> Value {
    let mut page = paged_history(None, messages, before, next, "ready");
    page["session_instance"] = "inst".into();
    page
}

#[test]
fn history_evidence_is_scoped_deduplicated_and_body_free() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let mut messages = vec![];
    for (run, n) in [("one", 4), ("two", 9)] {
        messages.push(json!({"role":"assistant","run_id":run,"message_id":format!("s-1:{}",n-1),"content":run}));
        messages.push(evidence_tool(run, n, n, 12));
        messages.push(evidence_tool(run, n, n + 1, 12));
    }
    let mut page = evidence_page(json!(messages), None, None);
    let patch = model.replace_history(page.clone(), Value::Null);
    assert_eq!(patch["rows"].as_array().unwrap().len(), 2);
    for (i, run, n) in [(0, "one", 4), (1, "two", 9)] {
        let row = &patch["rows"][i];
        assert_eq!(row["text"], run);
        assert_eq!(row["key"], format!("history/id/s-1:{}", n - 1));
        assert_eq!(
            row["evidence"],
            json!([{"owner":{"session":"s-1","run":run,"message":format!("s-1:{n}"),"call":"repeat"},"revision":(n+1).to_string(),"roles":["verification"]}])
        );
    }
    assert!(!patch.to_string().contains("PRIVATE_TOOL"));
    page["session_instance"] = Value::Null;
    assert!(!model
        .replace_history(page, Value::Null)
        .to_string()
        .contains("evidence"));
}

#[test]
fn history_evidence_rejects_inconsistent_and_unavailable_cards() {
    let answer = json!({"role":"assistant","run_id":"one","message_id":"s-1:7","content":"legacy"});
    for (path, bad) in [
        ("/tool_call/request_row_id", json!("s-1:04")),
        ("/tool_call/request_row_id", json!("other:4")),
        ("/tool_call/evidence_revision", json!("05")),
        ("/tool_call/call_id", json!("a b")),
        ("/tool_call/status", json!("failed")),
        ("/tool_call/code_check/truncated", json!(true)),
        ("/tool_call/delivery_missing", json!(true)),
        (
            "/tool_call/code_check/execution/drain_incomplete",
            json!(true),
        ),
        ("/tool_call", Value::Null),
    ] {
        let mut model = ChatState::default();
        model.reset("s-1".into());
        let mut card = evidence_tool("one", 4, 5, 12);
        *card.pointer_mut(path).unwrap() = bad;
        let page = evidence_page(json!([card, answer]), None, None);
        let patch = model.replace_history(page, Value::Null);
        assert_eq!(patch["rows"][0]["text"], "legacy");
        assert!(patch["rows"][0].get("evidence").is_none(), "{path}");
    }
}

#[test]
fn history_evidence_observes_overlap_before_discarding_duplicates() {
    let answer = json!({"role":"assistant","run_id":"one","message_id":"s-1:7","content":"answer"});
    for head in [11, 12, 13] {
        let mut model = ChatState::default();
        model.reset("s-1".into());
        let tail = evidence_page(
            json!([evidence_tool("one", 4, 5, 12), answer]),
            None,
            Some("older"),
        );
        assert!(model.replace_history(tail.clone(), Value::Null)["rows"][0]["evidence"].is_array());
        let mut missing = evidence_tool("one", 4, 5, head);
        missing["tool_call"]["request_row_id"] = Value::Null;
        missing["tool_call"]["delivery_missing"] = true.into();
        let older = evidence_page(
            json!([evidence_tool("one", 4, 4, 10), missing]),
            Some("older"),
            None,
        );
        let patch = model.prepend_history(older, "older".into());
        assert_eq!(patch["rows"][0]["evidence"].is_array(), head < 12);
        let patch = model.replace_history(tail.clone(), Value::Null);
        assert_eq!(patch["rows"][0]["evidence"].is_array(), head < 12);
        let mut fresh = tail;
        fresh["session_instance"] = "other".into();
        assert!(model.replace_history(fresh, Value::Null)["rows"][0]["evidence"].is_array());
    }
}

#[test]
fn history_evidence_keeps_only_available_roles_and_revokes_on_interrupt() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let mut diff = evidence_tool("one", 2, 2, 12);
    diff["tool_call"]["name"] = "file_edit".into();
    diff["tool_call"]["call_id"] = "edit".into();
    diff["tool_call"]["code_check"] = Value::Null;
    diff["tool_call"]["presentation"] = json!({"kind":"file_changes","changes":[{
        "path":"private.rs","kind":"modified","added":1,"removed":0,
        "versions":{"before":"a".repeat(64),"after":"b".repeat(64)},
        "hunks":[{"old_start":1,"new_start":1,"lines":[{"tag":"add","text":"PRIVATE_SOURCE"}]}]}]});
    let mut check = evidence_tool("one", 4, 5, 12);
    check["tool_call"]["code_check"]["diagnostics"] = json!([{"file":"private.rs","line":1,"col":2,"severity":"error","message":"PRIVATE_ERROR"}]);
    let answer = json!({"role":"assistant","run_id":"one","message_id":"s-1:7","content":"answer"});
    let mut page = evidence_page(json!([diff, check, answer]), None, None);
    let patch = model.replace_history(page.clone(), Value::Null);
    let row = &patch["rows"][0];
    assert_eq!(row["evidence"][0]["roles"], json!(["diff"]));
    assert_eq!(
        row["evidence"][1]["roles"],
        json!(["diagnostic", "verification"])
    );
    assert!(!patch.to_string().contains("PRIVATE"));
    page["messages"][0]["tool_call"]["presentation"]["changes"][0]["versions"]["after"] =
        "oops".into();
    page["messages"][0]["tool_call"]["observed_through"] = 13.into();
    let patch = model.replace_history(page, Value::Null);
    assert_eq!(patch["rows"][0]["evidence"].as_array().unwrap().len(), 1);
    let mut plain = row.clone();
    plain.as_object_mut().unwrap().remove("evidence");
    assert_eq!(model.interrupt()["upsert"][0], plain);
}

#[test]
fn history_evidence_reanchors_split_pages_and_malformed_newer_card_revokes() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let user = json!({"role":"user","run_id":"one","message_id":"s-1:6","content":"question"});
    let tail = evidence_page(
        json!([evidence_tool("one", 4, 5, 12), user]),
        None,
        Some("older"),
    );
    let first = model.replace_history(tail.clone(), Value::Null);
    assert_eq!(first["rows"][0]["evidence"][0]["owner"]["message"], "s-1:4");
    let answer = json!({"role":"assistant","run_id":"one","message_id":"s-1:3","content":"answer"});
    let older = evidence_page(
        json!([answer, evidence_tool("one", 4, 4, 12)]),
        Some("older"),
        None,
    );
    let patch = model.prepend_history(older, "older".into());
    assert_eq!(patch["rows"][0]["evidence"], first["rows"][0]["evidence"]);
    assert!(patch["rows"][1].get("evidence").is_none());
    let mut broken = tail.clone();
    broken["messages"][0]["tool_call"]["observed_through"] = 13.into();
    broken["messages"][0]["tool_call"]["evidence_revision"] = 5.into();
    for page in [broken, tail] {
        let patch = model.replace_history(page, Value::Null);
        assert_eq!(patch["rows"][0]["text"], "answer");
        assert!(patch["rows"][0].get("evidence").is_none());
    }
}

fn evidence_snapshot(head: u64, missing: bool) -> Value {
    let mut tool = evidence_tool("one", 4, 4, head);
    tool["tool_call"]["delivery_missing"] = missing.into();
    evidence_page(
        json!([
            {"role":"assistant","message_id":"s-1:3","content":"answer","run_id":"one"},tool
        ]),
        None,
        None,
    )
}

#[test]
fn history_evidence_reconnect_keeps_revocations_until_newer_or_new_instance() {
    for revoked in [12, 13] {
        let mut model = ChatState::default();
        model.reset("s-1".into());
        let apply = |m: &mut ChatState, page| {
            m.replace_history(page, Value::Null)["rows"][0]["evidence"].is_array()
        };
        assert!(apply(&mut model, evidence_snapshot(12, false)));
        assert!(!apply(&mut model, evidence_snapshot(revoked, true)));
        model.interrupt();
        assert!(!apply(&mut model, evidence_snapshot(12, false)));
        let mut absent = evidence_snapshot(14, false);
        absent["session_instance"] = Value::Null;
        assert!(!apply(&mut model, absent));
        assert!(!apply(&mut model, evidence_snapshot(revoked, false)));
        assert!(apply(&mut model, evidence_snapshot(14, false)));
        assert!(!model.interrupt().to_string().contains("evidence"));
        assert!(!apply(&mut model, evidence_snapshot(12, false)));
        assert!(apply(&mut model, evidence_snapshot(14, false)));
        let mut fresh = evidence_snapshot(12, false);
        fresh["session_instance"] = "new".into();
        assert!(apply(&mut model, fresh));
    }
}

#[test]
fn history_evidence_uses_gateway_canonical_session_only_for_its_own_rows() {
    let key = "agent:Scrollback-Wire:main";
    let canonical = "agent:scrollback-wire:main";
    for row in [canonical, "agent:other:main", "agent:scrollback-wire:Main"] {
        let mut model = ChatState::default();
        model.reset(key.into());
        let mut page = evidence_snapshot(12, false);
        page["session_key"] = key.into();
        page["canonical_session_key"] = canonical.into();
        page["messages"][0]["message_id"] = format!("{canonical}:3").into();
        page["messages"][1]["message_id"] = format!("{row}:4").into();
        page["messages"][1]["tool_call"]["request_row_id"] = format!("{row}:4").into();
        let mut other = page.clone();
        other["session_key"] = "agent:other:main".into();
        assert!(model.replace_history(other, Value::Null).is_null());
        let patch = model.replace_history(page.clone(), Value::Null);
        let answer = &patch["rows"][0];
        assert_eq!(answer["text"], "answer");
        if row == canonical {
            assert_eq!(answer["evidence"][0]["owner"]["session"], canonical);
            model.reset(key.into());
            let mut tail = evidence_page(
                json!([{"role":"user","message_id":format!("{canonical}:6"),"content":"next"}]),
                None,
                Some("older"),
            );
            tail["session_key"] = key.into();
            tail["canonical_session_key"] = canonical.into();
            model.replace_history(tail, Value::Null);
            page["scrollback"]["requested_before"] = "older".into();
            let older = model.prepend_history(page, "older".into());
            assert_eq!(older["rows"][0]["evidence"], answer["evidence"]);
            assert_eq!(
                answer["evidence"][0]["owner"]["message"],
                format!("{canonical}:4")
            );
        } else {
            assert!(answer.get("evidence").is_none());
        }
    }
}

#[test]
fn history_evidence_grant_suspends_references_without_resetting_watermarks() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    model.bind_review_grant("first".into());
    model.replace_history(evidence_snapshot(14, false), Value::Null);
    model.bind_review_grant("first".into());
    assert!(model.snapshot()["rows"][0]["evidence"].is_array());
    model.bind_review_grant("second".into());
    assert!(model.snapshot()["rows"][0]["evidence"].is_null());
    model.replace_history(evidence_snapshot(12, false), Value::Null);
    assert!(model.snapshot()["rows"][0]["evidence"].is_null());
    model.replace_history(evidence_snapshot(14, false), Value::Null);
    assert!(model.snapshot()["rows"][0]["evidence"].is_array());
}

#[test]
fn history_evidence_overlap_restores_only_matching_fresh_bindings() {
    for case in [
        "older",
        "stripped",
        "other call",
        "other run",
        "conflict",
        "fresh",
        "newer",
    ] {
        let mut state = ChatState::default();
        state.reset("s-1".into());
        state.bind_review_grant("original".into());
        let answer =
            json!({"role":"assistant","message_id":"s-1:7","run_id":"one","content":"answer"});
        let tail = evidence_page(
            json!([evidence_tool("one", 4, 4, 14), answer]),
            None,
            Some("older"),
        );
        let first = state.replace_history(tail, Value::Null);
        assert!(first["rows"][0]["evidence"].is_array());
        state.bind_review_grant("new".into());
        assert!(state.snapshot()["rows"][0]["evidence"].is_null());
        let mut tool = evidence_tool("one", 4, 4, 14);
        match case {
            "older" => tool["tool_call"]["observed_through"] = 12.into(),
            "newer" => tool["tool_call"]["observed_through"] = 15.into(),
            "stripped" => tool["tool_call"] = Value::Null,
            "other call" => tool["tool_call"]["call_id"] = "different".into(),
            "other run" => tool["tool_call"]["run_id"] = "different".into(),
            "conflict" => tool["tool_call"]["evidence_revision"] = "9".into(),
            _ => (),
        }
        let older = evidence_page(
            json!([{"role":"user","message_id":"s-1:1","run_id":"different","content":"earlier"},tool,
            {"role":"assistant","message_id":"s-1:7","run_id":"one","content":"stale"}]),
            Some("older"),
            None,
        );
        let patch = state.prepend_history(older, "older".into());
        assert_eq!(patch["rows"][1]["text"], "answer");
        assert!(patch["rows"][0]["evidence"].is_null(), "{case}");
        assert_eq!(
            patch["rows"][1]["evidence"].is_array(),
            matches!(case, "fresh" | "newer"),
            "{case}"
        );
    }
}

#[test]
fn workspace_feedback_v3_projects_only_authorized_component_counts() {
    for (kind, component, range) in [
        (
            "document",
            "paragraph",
            json!({"type":"paragraph","block":"private"}),
        ),
        (
            "simulation",
            "chart",
            json!({"type":"time","symbol":"private","start":"9007199254740993","end":"18446744073709551615"}),
        ),
    ] {
        let mut state = ChatState::default();
        state.reset("qa".into());
        let item = json!({"key":{"session":"qa","kind":kind,"id":"private"},
            "session_instance":"one","revision":"7","component":component,"range":range});
        for (instance, items, expected) in [
            (
                "one",
                json!([item]),
                json!({"component":component,"ranges":1}),
            ),
            ("two", json!([item]), Value::Null),
            ("one", json!([item, item]), Value::Null),
        ] {
            let output = state.replace_history(json!({"session_key":"qa","session_instance":instance,
                "messages":[{"role":"user","content":"Review","workspace_feedback":{"version":3,"items":items}}]}), Value::Null);
            assert_eq!(output["rows"][0]["workspace_feedback"], expected);
            assert!(!output.to_string().contains("private"));
        }
    }
}

#[test]
fn workspace_feedback_mixed_prefix_requires_fresh_overlap_after_regrant() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let mut tail = paged_history(
        None,
        json!([{"message_id":"50","role":"user","content":"Tail"}]),
        None,
        Some("b"),
        "ready",
    );
    tail["session_instance"] = json!("one");
    let mut messages = Vec::new();
    for (kind, component, range) in [
        (
            "document",
            "paragraph",
            json!({"type":"paragraph","block":"p"}),
        ),
        (
            "simulation",
            "chart",
            json!({"type":"time","symbol":"s","start":"0","end":"7"}),
        ),
        (
            "sheet",
            "grid",
            json!({"type":"cells","rows":["r"],"columns":["c"]}),
        ),
    ] {
        let item = json!({"key":{"session":"s-1","kind":kind,"id":"private"},
            "session_instance":"one","revision":"7","component":component,"range":range});
        messages.push(
            json!({"message_id":(42 + messages.len()).to_string(),"role":"user","content":kind,
            "workspace_feedback":{"version":if kind == "sheet" {1} else {3},"items":[item]}}),
        );
    }
    let mut page = paged_history(None, json!(messages), Some("b"), Some("a"), "ready");
    page["session_instance"] = json!("one");
    let grant =
        |document: Option<&str>| json!(["sheet",{"document":document,"trade":"trade"}]).to_string();
    model.bind_feedback_grant(grant(Some("first")));
    model.replace_history(tail.clone(), Value::Null);
    let older = model.prepend_history(page, "b".into());
    assert_eq!(
        older["rows"][0]["workspace_feedback"]["component"],
        "paragraph"
    );
    for document in [None, Some("second")] {
        model.bind_feedback_grant(grant(document));
        let retained = model.replace_history(tail.clone(), Value::Null);
        assert!(retained["rows"][0].get("workspace_feedback").is_none());
        assert_eq!(
            retained["rows"][1]["workspace_feedback"]["component"],
            "chart"
        );
        assert_eq!(retained["rows"][2]["workspace_feedback"]["cells"], 1);
    }
    let mut overlap = paged_history(None, json!(messages), Some("a"), None, "ready");
    overlap["session_instance"] = json!("one");
    let refreshed = model.prepend_history(overlap, "a".into());
    assert_eq!(refreshed["rows"], older["rows"]);
    let interrupted = model.interrupt();
    let updated = interrupted["upsert"].as_array().unwrap();
    assert_eq!(updated.len(), 3);
    assert!(updated
        .iter()
        .all(|row| row.get("workspace_feedback").is_none()));
}

#[test]
fn workspace_feedback_late_page_preserves_only_current_matching_counts() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let grant = |sheet: &str| json!([sheet,{"document":"d","trade":"t"}]).to_string();
    let sheet = json!({"version":1,"items":[{"key":{"session":"s-1","kind":"sheet","id":"s"},
        "session_instance":"one","revision":"7","component":"grid","range":{"type":"cells","rows":["r"],"columns":["c"]}}]});
    let mut current = paged_history(
        None,
        json!([{"message_id":"42","role":"user","run_id":"r","content":"Q","workspace_feedback":sheet},
        {"message_id":"43","role":"user","content":"D","workspace_feedback":{"version":3,"items":[{
            "key":{"session":"s-1","kind":"document","id":"d"},"session_instance":"one","revision":"7",
            "component":"paragraph","range":{"type":"paragraph","block":"p"}}]}}]),
        None,
        Some("b"),
        "ready",
    );
    current["session_instance"] = json!("one");
    current["feedback_read_grant"] = json!(grant("new"));
    let mut late = current.clone();
    late["feedback_read_grant"] = json!(grant("old"));
    for row in late["messages"].as_array_mut().unwrap() {
        row["workspace_feedback"] = Value::Null;
    }
    model.bind_feedback_grant(grant("new"));
    model.replace_history(current.clone(), Value::Null);
    let snapshot = model.replace_history(late.clone(), Value::Null);
    assert_eq!(snapshot["rows"][0]["workspace_feedback"]["cells"], 1);
    assert!(snapshot["rows"][1].get("workspace_feedback").is_none());
    for (path, value) in [
        ("/messages/0/content", json!("edited")),
        ("/messages/0/run_id", json!("other")),
        ("/messages/0/message_id", json!("41")),
        ("/messages/0/role", json!("assistant")),
        ("/session_instance", json!("two")),
        ("/feedback_read_grant", json!(grant("new"))),
        ("/feedback_read_grant", json!("invalid")),
    ] {
        model.replace_history(current.clone(), Value::Null);
        let mut changed = late.clone();
        *changed.pointer_mut(path).unwrap() = value;
        let snapshot = model.replace_history(changed, Value::Null);
        assert!(!snapshot.is_null(), "{path}");
        assert!(
            snapshot["rows"][0].get("workspace_feedback").is_none(),
            "{path}"
        );
    }
    model.replace_history(current.clone(), Value::Null);
    let mut overlap = late.clone();
    overlap["scrollback"]["requested_before"] = json!("b");
    overlap["scrollback"]["next_before"] = Value::Null;
    let snapshot = model.prepend_history(overlap.clone(), "b".into());
    assert_eq!(snapshot["rows"][0]["workspace_feedback"]["cells"], 1);
    assert!(snapshot["rows"][1].get("workspace_feedback").is_none());
    model.replace_history(current.clone(), Value::Null);
    overlap["feedback_read_grant"] = json!(grant("new"));
    let snapshot = model.prepend_history(overlap, "b".into());
    assert!(!snapshot.is_null());
    assert!(snapshot["rows"][0].get("workspace_feedback").is_none());
    let mut full = current.clone();
    full["scrollback"] = Value::Null;
    model.replace_history(full.clone(), Value::Null);
    full["feedback_read_grant"] = json!(grant("old"));
    full["messages"][0]["workspace_feedback"]["items"][0]["range"]["rows"] = json!(["r", "r2"]);
    let snapshot = model.replace_history(full.clone(), Value::Null);
    assert_eq!(snapshot["rows"][0]["workspace_feedback"]["cells"], 1);
    full["messages"][0]["content"] = json!("edited");
    let snapshot = model.replace_history(full, Value::Null);
    assert_eq!(snapshot["rows"][0]["text"], "edited");
    assert!(snapshot["rows"][0].get("workspace_feedback").is_none());
    for revoked in [
        grant("next"),
        String::new(),
        "invalid".into(),
        json!([null,{"document":null,"trade":null}]).to_string(),
    ] {
        model.bind_feedback_grant(grant("new"));
        model.replace_history(current.clone(), Value::Null);
        let global = revoked != grant("next");
        model.bind_feedback_grant(revoked);
        let snapshot = model.replace_history(current.clone(), Value::Null);
        assert_eq!(
            snapshot["rows"][1].get("workspace_feedback").is_none(),
            global
        );
        assert!(snapshot["rows"][0].get("workspace_feedback").is_none());
    }
}

#[test]
fn workspace_feedback_research_requires_matching_read_and_current_grants() {
    let mut model = ChatState::default();
    model.reset("s-1".into());
    let grant = |research: &str| {
        json!(["sheet",{"document":"d","trade":"t","research":research}]).to_string()
    };
    let mut page = paged_history(
        None,
        json!([{"message_id":"42","role":"user","content":"Q","run_id":"r","workspace_feedback":{"version":4,"items":[{
            "key":{"session":"s-1","kind":"research","id":"study"},"session_instance":"one","revision":"7",
            "component":"evidence","range":{"type":"evidence","run_id":"run","source_id":"private","digest":"a".repeat(64)}}]}}]),
        None,
        Some("b"),
        "ready",
    );
    page["session_instance"] = json!("one");
    model.bind_feedback_grant(grant("old"));
    let hidden = |snapshot: Value| assert!(snapshot["rows"][0].get("workspace_feedback").is_none());
    hidden(model.replace_history(page.clone(), Value::Null));
    page["feedback_read_grant"] = json!(grant("old"));
    let expected = json!({"ranges":1,"component":"evidence"});
    let snapshot = model.replace_history(page.clone(), Value::Null);
    assert_eq!(snapshot["rows"][0]["workspace_feedback"], expected);
    assert!(!snapshot.to_string().contains("private"));
    model.bind_feedback_grant(json!(["sheet",{"document":"d","trade":"t"}]).to_string());
    hidden(model.replace_history(page.clone(), Value::Null));
    model.bind_feedback_grant(grant("new"));
    hidden(model.replace_history(page.clone(), Value::Null));
    let mut current = page.clone();
    current["feedback_read_grant"] = json!(grant("new"));
    model.replace_history(current.clone(), Value::Null);
    assert_eq!(
        model.replace_history(page.clone(), Value::Null)["rows"][0]["workspace_feedback"],
        expected
    );
    for field in ["message_id", "content", "run_id"] {
        model.replace_history(current.clone(), Value::Null);
        let mut changed = page.clone();
        changed["messages"][0][field] = json!("other");
        hidden(model.replace_history(changed, Value::Null));
    }
}

use super::*;
use crate::session::events::MessageContent;
use serde_json::{json, Value};

fn history_feedback<'a>(
    events: &'a [SessionEventRecord],
    page: &[MessageRecord],
    owner: &str,
    session: &str,
    instance: &str,
    shared: bool,
) -> Vec<HistoryCandidate<'a>> {
    super::history_feedback(events, page, owner, session, instance, shared, |pick| {
        pick.version == 1
    })
}

fn marker() -> Value {
    json!({"type":"workspace_feedback","selection":{"version":1,"items":[{
        "key":{"session":"s","kind":"sheet","id":"old"},"revision":"3",
        "session_instance":"i","component":"grid",
        "range":{"type":"cells","rows":["r"],"columns":["c"]}
    }]}})
}

#[test]
fn chat_message_round_trips_selection_without_exposing_private_join_key() {
    let mut wire = json!({"role":"user","content":marker().to_string(),"timestamp":"now"});
    let round_trip =
        |value| json!(serde_json::from_value::<super::super::ChatMessage>(value).unwrap());
    assert_eq!(round_trip(wire.clone()), wire);
    wire["workspace_feedback"] = marker()["selection"].clone();
    assert_eq!(round_trip(wire.clone()), wire);
}

fn event(seq: u64, blocks: Vec<Value>, author: Option<&str>) -> SessionEventRecord {
    SessionEventRecord {
        seq,
        created_at_ms: 1,
        event: SessionEvent::UserMessage {
            turn_id: uuid::Uuid::new_v4(),
            at: 1,
            synthetic: false,
            author_user_id: author.map(str::to_owned),
            content: MessageContent {
                text: marker().to_string(),
                blocks,
                thinking: None,
                thinking_signature: None,
            },
        },
    }
}

fn row(seq: u64, author: Option<&str>) -> MessageRecord {
    serde_json::from_value(
        json!({"id":format!("s:{seq}"),"role":"user","content":marker().to_string(),
        "timestamp":1,"metadata":author.map(|id| json!({"author_user_id":id}))}),
    )
    .unwrap()
}

#[test]
fn history_feedback_joins_only_the_requested_live_user_event() {
    let mut block = marker();
    let mut second = block["selection"]["items"][0].clone();
    second["key"]["id"] = json!("second");
    block["selection"]["items"]
        .as_array_mut()
        .unwrap()
        .push(second);
    let events = [
        event(1, vec![marker()], None),
        event(2, vec![], None),
        event(
            3,
            vec![json!({"type":"image","data":"private"}), block.clone()],
            None,
        ),
    ];
    let page = [row(2, None), row(3, None), row(4, None)];
    let mut alias = row(3, None);
    alias.id = "s:03".into();
    assert!(history_feedback(&events, &[alias], "alice", "s", "i", false).is_empty());
    let mut assistant = row(3, None);
    assistant.role = "assistant".into();
    assert!(history_feedback(&events, &[assistant], "alice", "s", "i", false).is_empty());
    let picks = history_feedback(&events, &page, "alice", "s", "i", false);
    assert_eq!(picks.len(), 1);
    assert_eq!(picks[0].0, 1);
    assert_eq!(json!(picks[0].1), block["selection"]);
    assert!(history_feedback(&events[..2], &page, "alice", "s", "i", false).is_empty());
    assert!(history_feedback(&events, &page, "alice", "s", "new", false).is_empty());
    assert!(history_feedback(&events, &page, "alice", "other", "i", false).is_empty());
    assert!(history_feedback(
        &events,
        &[row(3, None), row(3, None)],
        "alice",
        "s",
        "i",
        false
    )
    .is_empty());
}

#[test]
fn history_feedback_rejects_ambiguous_authors_and_markers() {
    let read = |blocks, author, stamp| {
        history_feedback(
            &[event(1, blocks, author)],
            &[row(1, stamp)],
            "alice",
            "s",
            "i",
            author.is_some() || stamp.is_some(),
        )
        .into_iter()
        .map(|p| p.0)
        .collect::<Vec<_>>()
    };
    assert_eq!(read(vec![marker()], Some("alice"), Some("alice")).len(), 1);
    for (author, stamp) in [
        (Some("eve"), Some("eve")),
        (None, Some("alice")),
        (Some("alice"), None),
    ] {
        assert!(read(vec![marker()], author, stamp).is_empty());
    }
    assert!(read(vec![marker(), marker()], None, None).is_empty());
    assert!(read(
        vec![marker(), json!({"type":"workspace_feedback"})],
        None,
        None
    )
    .is_empty());
    for (path, value) in [
        ("/selection/version", json!(2)),
        ("/selection/items/0/key/session", json!("foreign")),
        ("/selection/items/0/key/kind", json!("document")),
        ("/selection/items/0/range/columns", json!(["x", "x"])),
        ("/selection/items/0/range/rows", json!([])),
        ("/selection/items/0/revision", json!("0")),
        ("/selection/items/0/key/id", json!("\"".repeat(17000))),
    ] {
        let mut block = marker();
        *block.pointer_mut(path).unwrap() = value;
        assert!(read(vec![block], None, None).is_empty(), "{path}");
    }
    let mut over_items = marker();
    over_items["selection"]["items"] = json!(vec![marker()["selection"]["items"][0].clone(); 9]);
    assert!(read(vec![over_items], None, None).is_empty());
    let mut over_cells = marker();
    over_cells["selection"]["items"][0]["range"]["rows"] =
        json!((0..257).map(|i| i.to_string()).collect::<Vec<_>>());
    assert!(read(vec![over_cells], None, None).is_empty());
    let mut invalid = marker();
    invalid["selection"]["cells"] = json!("secret");
    assert!(read(vec![invalid], None, None).is_empty());
    assert!(history_feedback(
        &[event(1, vec![marker()], None)],
        &[row(1, None)],
        "alice",
        "s",
        "i",
        true
    )
    .is_empty());
    let mut synthetic = event(1, vec![marker()], None);
    let SessionEvent::UserMessage {
        synthetic: flag, ..
    } = &mut synthetic.event
    else {
        unreachable!()
    };
    *flag = true;
    assert!(history_feedback(&[synthetic], &[row(1, None)], "alice", "s", "i", false).is_empty());
}

#[test]
fn history_feedback_bounds_escaped_wire_bytes_newest_first() {
    let mut large = marker();
    large["selection"]["items"][0]["key"]["id"] = json!("\"".repeat(15000));
    let events: Vec<_> = (1..=20)
        .map(|seq| event(seq, vec![large.clone()], None))
        .collect();
    let page: Vec<_> = (1..=20).map(|seq| row(seq, None)).collect();
    let picks = history_feedback(&events, &page, "alice", "s", "i", false);
    let picks: Vec<_> = budgeted_feedback(picks, |_, _| true).collect();
    assert_eq!(picks[0].0, 19);
    let added = json!({"workspace_feedback":large["selection"]})
        .to_string()
        .len()
        - 1;
    assert_eq!(picks.len(), MAX_HISTORY_FEEDBACK_BYTES / added);
}

#[test]
fn stale_research_candidates_cannot_spend_the_legacy_page_budget() {
    let mut old = marker();
    old["selection"]["items"][0]["key"]["id"] = json!("\"".repeat(15000));
    let stale = json!({"type":"workspace_feedback","selection":{"version":4,"items":[{
        "key":{"session":"s","kind":"research","id":"z".repeat(8000)},"revision":"6",
        "session_instance":"i","component":"evidence","range":{"type":"evidence",
        "run_id":"run","source_id":"source","digest":"b".repeat(64)}
    }]}});
    let mut events = vec![event(1, vec![old], None)];
    events.extend((2..=64).map(|seq| event(seq, vec![stale.clone()], None)));
    let page: Vec<_> = (1..=64).map(|seq| row(seq, None)).collect();
    let picks = super::history_feedback(&events, &page, "alice", "s", "i", false, |_| true);
    assert_eq!(picks.len(), page.len());
    assert_eq!(picks[0].0, 63);
    assert_eq!(picks.last().unwrap().0, 0);
    assert!(picks.iter().map(|p| p.2).sum::<usize>() > MAX_HISTORY_FEEDBACK_BYTES);
    let visible: Vec<_> = budgeted_feedback(picks, |_, pick| pick.version != 4).collect();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].0, 0);

    let research = super::history_feedback(&events, &page, "alice", "s", "i", false, |pick| {
        pick.version == 4
    });
    let bytes = research[0].2;
    let oldest: Vec<_> = budgeted_feedback(research.clone(), |position, _| position == 62)
        .map(|pick| pick.0)
        .collect();
    assert_eq!(oldest, [1]);
    let visible: Vec<_> = budgeted_feedback(research, |_, _| true).collect();
    assert_eq!(visible[0].0, 63);
    assert_eq!(visible.len(), MAX_HISTORY_FEEDBACK_BYTES / bytes);
    assert!(visible.len() < page.len());
    assert!(visible.iter().map(|p| p.2).sum::<usize>() <= MAX_HISTORY_FEEDBACK_BYTES);
}

#[test]
fn unlimited_legacy_candidates_borrow_large_markers_from_the_event_log() {
    let large = sized_marker(marker(), 32 * 1024);
    let events: Vec<_> = (1..=300)
        .map(|seq| event(seq, vec![large.clone()], None))
        .collect();
    let page: Vec<_> = (1..=300).map(|seq| row(seq, None)).collect();
    let picks = history_feedback(&events, &page, "alice", "s", "i", false);
    assert_eq!(picks.len(), page.len());
    for &(index, raw, _) in &picks {
        let SessionEvent::UserMessage { content, .. } = &events[index].event else {
            unreachable!()
        };
        assert!(std::ptr::eq(raw, &content.blocks[0]["selection"]));
    }
    let visible: Vec<_> = budgeted_feedback(picks, |_, _| true).map(|p| p.0).collect();
    assert_eq!(visible, (292..300).rev().collect::<Vec<_>>());
}

#[test]
fn legacy_unlimited_history_bounds_research_without_dropping_older_rows() {
    let evidence = json!({"type":"workspace_feedback","selection":{"version":4,"items":[{
        "key":{"session":"s","kind":"research","id":"z".repeat(8192)},"revision":"7",
        "session_instance":"i","component":"evidence","range":{"type":"evidence",
        "run_id":"r".repeat(8192),"source_id":"s".repeat(8192),"digest":"b".repeat(64)}
    }]}});
    let mut events = vec![event(1, vec![marker()], None)];
    events.extend((2..=301).map(|seq| event(seq, vec![evidence.clone()], None)));
    let page: Vec<_> = (1..=301).map(|seq| row(seq, None)).collect();
    let picks = super::history_feedback(&events, &page, "alice", "s", "i", false, |_| true);
    assert!(picks.len() < page.len());
    assert!(picks.len() > 200);
    let raw_bytes = serde_json::to_vec(&evidence["selection"]).unwrap().len();
    assert_eq!(
        picks.len() - 1,
        200 * Store::MAX_SELECTION_BYTES / raw_bytes
    );
    assert_eq!(
        std::mem::size_of::<HistoryCandidate>(),
        3 * std::mem::size_of::<usize>()
    );
    assert_eq!(picks.last().unwrap().0, 0);
    let visible: Vec<_> = budgeted_feedback(picks, |_, pick| pick.version != 4).collect();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].0, 0);
}

fn sized_marker(mut block: Value, bytes: usize) -> Value {
    block["selection"]["items"][0]["key"]["id"] = json!("");
    let overhead = json!({"workspace_feedback": block["selection"]})
        .to_string()
        .len()
        - 1;
    block["selection"]["items"][0]["key"]["id"] = json!("x".repeat(bytes - overhead));
    block
}

#[test]
fn live_research_leaves_room_for_smaller_older_feedback_after_skipping_a_large_row() {
    let evidence = json!({"type":"workspace_feedback","selection":{"version":4,"items":[{
        "key":{"session":"s","kind":"research","id":"study"},"revision":"7",
        "session_instance":"i","component":"evidence","range":{"type":"evidence",
        "run_id":"run","source_id":"source","digest":"b".repeat(64)}
    }]}});
    let mut events = vec![
        event(1, vec![sized_marker(marker(), 300)], None),
        event(2, vec![sized_marker(marker(), 1024)], None),
    ];
    // 15 * 17 KiB = 255 KiB, leaving 674 bytes after the newest evidence.
    events.extend((3..=17).map(|seq| event(seq, vec![sized_marker(marker(), 17 * 1024)], None)));
    events.push(event(18, vec![sized_marker(evidence, 350)], None));
    let page: Vec<_> = (1..=18).map(|seq| row(seq, None)).collect();
    let picks = super::history_feedback(&events, &page, "alice", "s", "i", false, |_| true);
    assert_eq!(picks[0].2, 350);
    assert_eq!(picks.last().unwrap().0, 0);
    let visible: Vec<_> = budgeted_feedback(picks, |_, _| true).collect();
    let expected: Vec<_> = (2..=17).rev().chain([0]).collect();
    assert_eq!(
        visible.iter().map(|pick| pick.0).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        visible.iter().map(|pick| pick.2).sum::<usize>(),
        MAX_HISTORY_FEEDBACK_BYTES - 374
    );
    let legacy = history_feedback(&events, &page, "alice", "s", "i", false);
    let legacy: Vec<_> = budgeted_feedback(legacy, |_, _| true).collect();
    assert_eq!(legacy.last().unwrap().0, 1);
    assert_eq!(
        legacy.iter().map(|pick| pick.2).sum::<usize>(),
        MAX_HISTORY_FEEDBACK_BYTES
    );
}

#[test]
fn history_feedback_filters_mixed_versions_before_disclosure() {
    let lines = json!({"type":"workspace_feedback","selection":{"version":2,"items":[{
        "key":{"session":"s","kind":"surface","id":"review"},"revision":"1",
        "session_instance":"i","component":"diff","range":{"type":"lines","reference":"r",
        "owner":{"session":"s","run":"run","message":"s:7","call":"call"},"path":"src/a.rs",
        "side":"after","version":"a".repeat(64),"start":2,"end":3}
    }]}});
    let evidence = json!({"type":"workspace_feedback","selection":{"version":4,"items":[{
        "key":{"session":"s","kind":"research","id":"study"},"revision":"7",
        "session_instance":"i","component":"evidence","range":{"type":"evidence",
        "run_id":"run","source_id":"source","digest":"b".repeat(64)}
    }]}});
    let mut forged = lines.clone();
    forged["selection"]["items"][0]["values"] = json!(["secret"]);
    let events = [
        event(1, vec![marker()], None),
        event(2, vec![lines.clone()], None),
        event(3, vec![forged], None),
        event(4, vec![evidence.clone()], None),
    ];
    let page = [row(1, None), row(2, None), row(3, None), row(4, None)];
    for (versions, expected) in [
        (vec![1], vec![0]),
        (vec![2], vec![1]),
        (vec![1, 2], vec![1, 0]),
        (vec![4], vec![3]),
        (vec![1, 2, 4], vec![3, 1, 0]),
        (vec![], vec![]),
    ] {
        let picked = super::history_feedback(&events, &page, "alice", "s", "i", false, |v| {
            versions.contains(&v.version)
        });
        assert_eq!(picked.iter().map(|p| p.0).collect::<Vec<_>>(), expected);
        for (index, selection, _) in picked {
            let original = match index {
                0 => marker(),
                1 => lines.clone(),
                3 => evidence.clone(),
                _ => unreachable!(),
            };
            assert_eq!(json!(selection), original["selection"]);
        }
    }
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn history_feedback_checks_each_v3_source_on_a_mixed_page() {
    use crate::gateway::server::connection::dispatch::workbench_test_origin_with_features;
    use aleph_protocol::system_hello::Feature::*;
    let paragraph = json!({"type":"workspace_feedback","selection":{"version":3,"items":[{
        "key":{"session":"s","kind":"document","id":"doc"},"revision":"1",
        "session_instance":"i","component":"paragraph","range":{"type":"paragraph","block":"chosen"}
    }]}});
    let chart = json!({"type":"workspace_feedback","selection":{"version":3,"items":[{
        "key":{"session":"s","kind":"simulation","id":"sim"},"revision":"1",
        "session_instance":"i","component":"chart","range":{"type":"time","symbol":"AAA","start":"0","end":"0"}
    }]}});
    let markers = [marker(), paragraph, chart];
    let events = markers
        .iter()
        .enumerate()
        .map(|(i, m)| event(i as u64 + 1, vec![m.clone()], None))
        .collect::<Vec<_>>();
    let page = [row(1, None), row(2, None), row(3, None)];
    for (extra, expected) in [
        (
            vec![WorkspaceDocumentV1, WorkspaceTradeV1, WorkspaceTradeTimeV1],
            vec![0],
        ),
        (vec![WorkspaceSelectionV3, WorkspaceTradeV1], vec![0]),
        (
            vec![WorkspaceSelectionV3, WorkspaceDocumentV1, WorkspaceTradeV1],
            vec![1, 0],
        ),
        (vec![WorkspaceSelectionV3, WorkspaceTradeTimeV1], vec![0]),
        (
            vec![WorkspaceSelectionV3, WorkspaceTradeV1, WorkspaceTradeTimeV1],
            vec![2, 0],
        ),
        (
            vec![
                WorkspaceSelectionV3,
                WorkspaceDocumentV1,
                WorkspaceTradeV1,
                WorkspaceTradeTimeV1,
            ],
            vec![2, 1, 0],
        ),
    ] {
        let mut features = vec![
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
            ChatTranscript,
            WorkspaceSheetV1,
        ];
        features.extend(extra);
        let origin = workbench_test_origin_with_features("mixed-page", features).await;
        let picks = super::history_feedback(&events, &page, "alice", "s", "i", false, |pick| {
            origin.admits_selection_source(pick)
        });
        assert_eq!(picks.iter().map(|p| p.0).collect::<Vec<_>>(), expected);
        for (index, selection, _) in picks {
            assert_eq!(json!(selection), markers[index]["selection"]);
        }
    }
}

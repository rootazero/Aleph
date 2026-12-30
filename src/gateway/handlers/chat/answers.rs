use crate::session::events::{EventSeq, RunOutcome, SessionEvent, SessionEventRecord};
use aleph_protocol::workbench::answer::PresentedAnswer;
use std::collections::HashMap;

// Bound the extra history payload independently of transcript pagination.
const MAX_HISTORY_ANSWER_BYTES: usize = 16 * aleph_protocol::workbench::answer::MAX_ANSWER_BYTES;

pub(super) fn history_answers(
    events: &[SessionEventRecord],
    page: &HashMap<EventSeq, &str>,
    owner: &str,
    session: &str,
    instance: &str,
) -> HashMap<EventSeq, PresentedAnswer> {
    let mut answers = HashMap::new();
    if page.is_empty() {
        return answers;
    }
    let candidates = stamped_answers(events, owner, session, instance, |seq, id| {
        page.get(&seq) == Some(&id)
    });
    let mut remaining = MAX_HISTORY_ANSWER_BYTES;
    for (seq, answer) in candidates {
        if remaining == 0 {
            break;
        }
        let Ok(bytes) = serde_json::to_vec(&answer) else {
            continue;
        };
        if let Some(budget) = remaining.checked_sub(bytes.len()) {
            remaining = budget;
            answers.insert(seq, answer);
        }
    }
    answers
}

pub(crate) fn stamped_answer(
    events: &[SessionEventRecord],
    seq: EventSeq,
    run: &str,
    owner: &str,
    session: &str,
    instance: &str,
) -> Option<PresentedAnswer> {
    stamped_answers(events, owner, session, instance, |row, id| {
        row == seq && id == run
    })
    .next()
    .map(|(_, answer)| answer)
}

// Resolve stamp ownership chronologically, then decode only the requested rows, newest first.
fn stamped_answers<'a>(
    events: &'a [SessionEventRecord],
    owner: &str,
    session: &'a str,
    instance: &'a str,
    matches_row: impl Fn(EventSeq, &str) -> bool,
) -> impl Iterator<Item = (EventSeq, PresentedAnswer)> + 'a {
    let mut run = None;
    let mut last = None;
    let mut completed = None;
    let mut candidates = Vec::new();
    for record in events {
        match &record.event {
            SessionEvent::RunStarted { run_id, .. } => {
                run = Some(run_id.as_str());
                last = None;
                completed = None;
            }
            SessionEvent::AssistantMessage { .. } => {
                last = Some(record.seq);
                completed = None;
            }
            SessionEvent::RunFinished {
                run_id, outcome, ..
            } => {
                completed = match (run.take(), outcome) {
                    (Some(id), RunOutcome::Completed) if id == run_id => last.map(|seq| (id, seq)),
                    _ => None,
                };
            }
            SessionEvent::AssistantRunMeta { run_id, answer, .. } => {
                // Only the first stamp can own a row. A retry must never upgrade it.
                let Some((id, seq)) = completed.take() else {
                    continue;
                };
                if id != run_id || !matches_row(seq, id) {
                    continue;
                }
                let Some(saved) = answer else { continue };
                if saved["owner"] != owner || saved["session"] != session {
                    continue;
                }
                candidates.push((seq, id, &saved["answer"]));
            }
            _ => {}
        }
    }

    candidates
        .into_iter()
        .rev()
        .filter_map(move |(seq, id, saved)| {
            let answer = <PresentedAnswer as serde::Deserialize>::deserialize(saved).ok()?;
            if answer.session_instance != instance
                || answer.run_id != id
                || !answer.block.complete
                || !answer.is_valid_for(session)
            {
                return None;
            }
            Some((seq, answer))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn log() -> Vec<SessionEventRecord> {
        let turn = uuid::Uuid::new_v4();
        let reply =
            json!({"type":"assistant_message","turn_id":turn,"content":{"text":"fallback"},"at":2});
        let answer = json!({"owner":"alice","session":"chat","answer":{
            "session_instance":"one","run_id":"r","revision":"1","block":{
                "catalog_version":2,"id":"estimate","fallback":"fallback","complete":true,
                "layout":[{"id":"count"}],"components":[{"type":"input","id":"count","label":"Quantity"}],
                "inputs":{"count":"2"},"series":[]}}});
        [
            json!({"type":"run_started","run_id":"r","at":1}),
            reply.clone(),
            reply,
            json!({"type":"run_finished","run_id":"r","outcome":"completed","at":3}),
            json!({"type":"assistant_run_meta","turn_id":turn,"run_id":"r","at":4,"answer":answer}),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, value)| SessionEventRecord {
            seq: i as u64 + 1,
            created_at_ms: 0,
            event: serde_json::from_value(value).unwrap(),
        })
        .collect()
    }

    #[test]
    fn history_answers_only_replays_the_final_stamped_row_on_its_page() {
        let mut events = log();
        let read = |events: &[SessionEventRecord], page: &HashMap<_, _>| {
            history_answers(events, page, "alice", "chat", "one")
        };
        let page = HashMap::from([(2, "r"), (3, "r")]);
        let answers = read(&events, &page);
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[&3].block.fallback, "fallback");
        assert_eq!(answers, read(&events, &HashMap::from([(3, "r")])));
        assert!(read(&events, &HashMap::from([(2, "r"), (3, "other")])).is_empty());
        for (owner, session, instance) in [
            ("bob", "chat", "one"),
            ("alice", "other", "one"),
            ("alice", "chat", "two"),
        ] {
            assert!(history_answers(&events, &page, owner, session, instance).is_empty());
        }
        let mut duplicate = events[4].clone();
        duplicate.seq += 1;
        events.push(duplicate);
        assert_eq!(answers, read(&events, &page));
        let mut legacy = serde_json::to_value(&events[4].event).unwrap();
        legacy.as_object_mut().unwrap().remove("answer");
        events[4].event = serde_json::from_value(legacy).unwrap();
        assert!(
            read(&events, &page).is_empty(),
            "a retry cannot upgrade a legacy stamp"
        );
        events.remove(3);
        assert!(read(&events, &page).is_empty());
    }

    #[test]
    fn history_answers_prioritizes_recent_valid_rows_and_fills_remaining_bytes() {
        let mut events = Vec::new();
        let mut page = HashMap::new();
        let mut rows = Vec::new();
        // One small row, 17 near-limit rows, then a stale instance.
        for index in 0..19 {
            let offset = events.len() as u64;
            let mut records = log();
            let SessionEvent::AssistantRunMeta {
                answer: Some(saved),
                ..
            } = &mut records[4].event
            else {
                panic!("missing answer stamp");
            };
            if index > 0 {
                saved["answer"]["block"]["fallback"] = json!("x".repeat(15 * 1024));
            }
            if index == 18 {
                saved["answer"]["session_instance"] = json!("stale");
            }
            rows.push(offset + 3);
            page.insert(offset + 3, "r");
            for mut record in records {
                record.seq += offset;
                events.push(record);
            }
        }
        let answers = history_answers(&events, &page, "alice", "chat", "one");
        assert!(answers.contains_key(&rows[17]));
        assert!(!answers.contains_key(&rows[18]));
        assert!(!answers.contains_key(&rows[1]));
        let original = stamped_answer(&events, rows[1], "r", "alice", "chat", "one").unwrap();
        assert_eq!(original.run_id, "r");
        assert!(stamped_answer(&events, rows[1], "wrong", "alice", "chat", "one").is_none());
        assert!(answers.contains_key(&rows[0]));
        assert_eq!(answers.len(), 17);
        let bytes: usize = answers
            .values()
            .map(|a| serde_json::to_vec(a).unwrap().len())
            .sum();
        assert!(bytes <= MAX_HISTORY_ANSWER_BYTES);
    }

    #[test]
    fn history_answers_bounds_added_bytes_across_repeated_runs() {
        let mut events = Vec::new();
        let mut page = HashMap::new();
        for _ in 0..1100 {
            let offset = events.len() as u64;
            page.insert(offset + 3, "r");
            for mut record in log() {
                record.seq += offset;
                events.push(record);
            }
        }
        let answers = history_answers(&events, &page, "alice", "chat", "one");
        let bytes: usize = answers
            .values()
            .map(|a| serde_json::to_vec(a).unwrap().len())
            .sum();
        assert!(bytes <= MAX_HISTORY_ANSWER_BYTES);
        assert!(bytes > MAX_HISTORY_ANSWER_BYTES - 1024);
        assert!(answers.len() < page.len());
    }

    #[test]
    fn history_answers_rejects_failed_late_legacy_or_unknown_answers() {
        for (index, path, value) in [
            (3, "/outcome", json!("errored")),
            (3, "/outcome", json!("cancelled")),
            (3, "/outcome", json!("abandoned")),
            (
                4,
                "/answer/answer/block/components/0",
                json!({"type":"button","action":"open"}),
            ),
            (3, "/run_id", json!("other")),
            (4, "/run_id", json!("other")),
            (4, "/answer/answer/run_id", json!("other")),
            (4, "/answer/answer/block/complete", json!(false)),
            (4, "/answer/answer/block/catalog_version", json!(99)),
            (4, "/answer", Value::Null),
        ] {
            let mut events = log();
            let mut event = serde_json::to_value(&events[index].event).unwrap();
            *event.pointer_mut(path).unwrap() = value;
            events[index].event = serde_json::from_value(event).unwrap();
            assert!(
                history_answers(&events, &HashMap::from([(3, "r")]), "alice", "chat", "one")
                    .is_empty()
            );
        }
        let mut events = log();
        events.insert(4, events[0].clone());
        assert!(
            history_answers(&events, &HashMap::from([(3, "r")]), "alice", "chat", "one").is_empty()
        );
    }
}

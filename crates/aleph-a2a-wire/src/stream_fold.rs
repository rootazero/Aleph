use futures::Stream;

use crate::{A2AResult, Artifact, Part, TaskState, UpdateEvent};

/// Result of folding an A2A `UpdateEvent` stream into a delegation outcome.
#[derive(Debug, Clone)]
pub struct FoldedOutcome {
    /// The remote agent's response text (artifacts, else the last status message).
    pub summary: String,
    /// Whether the remote task completed successfully.
    pub success: bool,
    /// Failure reason when `success` is false. Always set when `success` is
    /// false: a stream that ends without a terminal state is reported as a
    /// truncated stream, not as a silent success.
    pub error: Option<String>,
    /// The last settled state reported by the peer.
    pub final_state: Option<TaskState>,
}

/// Concatenate the text parts of an artifact, newline-separated.
pub fn artifact_text(artifact: &Artifact) -> String {
    artifact
        .parts
        .iter()
        .filter_map(|p| match p {
            Part::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Consume an A2A `UpdateEvent` stream into a [`FoldedOutcome`].
///
/// Accumulates artifact text and the last status message; `on_chunk` is fired
/// with each new text fragment so callers can surface live progress. A stream
/// `Err` or a terminal `Failed`/`Rejected`/`Canceled` state yields
/// `success = false`. A stream that ends without any terminal status update
/// is reported as a truncated stream (`success = false` plus an explicit
/// error): the remote never reported a final state, so it must not be
/// presented as a completed task.
pub async fn fold_stream<S, F>(stream: S, mut on_chunk: F) -> FoldedOutcome
where
    S: Stream<Item = A2AResult<UpdateEvent>> + Send,
    F: FnMut(&str),
{
    use futures::StreamExt;

    futures::pin_mut!(stream);
    let mut artifacts: Vec<(String, String)> = Vec::new();
    let mut last_status_text: Option<String> = None;
    let mut final_state: Option<TaskState> = None;
    let mut stream_error: Option<String> = None;

    while let Some(item) = stream.next().await {
        match item {
            Ok(UpdateEvent::StatusUpdate(ev)) => {
                if let Some(msg) = &ev.status.message {
                    let text = msg.text_content();
                    if !text.is_empty() {
                        on_chunk(&text);
                        last_status_text = Some(text);
                    }
                }
                if ev.is_final
                    || ev.status.state.is_terminal()
                    || matches!(
                        ev.status.state,
                        TaskState::InputRequired | TaskState::AuthRequired
                    )
                {
                    final_state = Some(ev.status.state);
                    break;
                }
            }
            Ok(UpdateEvent::ArtifactUpdate(ev)) => {
                let text = artifact_text(&ev.artifact);
                if !text.is_empty() {
                    on_chunk(&text);
                    if let Some((_, existing)) = artifacts
                        .iter_mut()
                        .find(|(id, _)| id == &ev.artifact.artifact_id)
                    {
                        if ev.append {
                            existing.push_str(&text);
                        } else {
                            *existing = text;
                        }
                    } else {
                        artifacts.push((ev.artifact.artifact_id, text));
                    }
                }
            }
            Err(e) => {
                stream_error = Some(e.to_string());
                break;
            }
        }
    }

    let got_terminal = final_state.is_some();
    let success = final_state == Some(TaskState::Completed);

    let body = if !artifacts.is_empty() {
        artifacts
            .into_iter()
            .map(|(_, text)| text)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        last_status_text.unwrap_or_default()
    };

    let (summary, error) = if let Some(e) = stream_error {
        let summary = if body.is_empty() { e.clone() } else { body };
        (summary, Some(e))
    } else if let Some(state) = final_state.filter(|_| !success) {
        let msg = if body.is_empty() {
            format!("Remote A2A task ended in state {state:?}")
        } else {
            body
        };
        (msg.clone(), Some(msg))
    } else if !got_terminal {
        // The stream ended without any terminal status update: the remote
        // never reported a final state, so the delegation is truncated, not
        // completed. `success = false` with no error (and a summary reading
        // like a finished task) would hide a lost stream, so the truncation
        // is surfaced explicitly in both the summary and the error.
        let notice = "Remote A2A stream ended without a terminal status update (truncated stream)"
            .to_string();
        let summary = if body.is_empty() {
            notice.clone()
        } else {
            format!("{body}\n\n[truncated] {notice}")
        };
        (summary, Some(notice))
    } else {
        let summary = if body.is_empty() {
            "Remote A2A task completed with no textual output".to_string()
        } else {
            body
        };
        (summary, None)
    };

    FoldedOutcome {
        summary,
        success,
        error,
        final_state,
    }
}

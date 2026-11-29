use crate::recovery::RequestFence;
use aleph_protocol::pty::{PtyHistoryRequest, PtyHistoryResponse, PTY_HISTORY_MAX_BYTES};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalRpcFailure {
    pub code: Option<i32>,
    pub message: String,
}

impl TerminalRpcFailure {
    pub fn local(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HistoryError {
    Unsupported,
    Denied,
    Failed,
}

impl From<TerminalRpcFailure> for HistoryError {
    fn from(error: TerminalRpcFailure) -> Self {
        match error.code {
            Some(aleph_protocol::jsonrpc::METHOD_NOT_FOUND) => Self::Unsupported,
            Some(aleph_protocol::jsonrpc::AUTH_REQUIRED) => Self::Denied,
            _ => Self::Failed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryTarget {
    pub session_id: String,
    pub fence: RequestFence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HistoryRead {
    target: HistoryTarget,
    revision: u64,
    before: Option<String>,
}

impl HistoryRead {
    pub(crate) fn epoch(&self) -> u64 {
        self.target.fence.epoch
    }

    pub(crate) fn request(&self) -> PtyHistoryRequest {
        PtyHistoryRequest {
            session_id: self.target.session_id.clone(),
            before: self.before.clone(),
            limit: aleph_protocol::pty::default_history_limit(),
        }
    }
}

#[derive(Default)]
pub(crate) struct History {
    target: Option<HistoryTarget>,
    revision: u64,
    pub(crate) loading: bool,
    pub(crate) page: Option<PtyHistoryResponse>,
    pub(crate) error: Option<HistoryError>,
}

impl History {
    pub(crate) fn is_open(&self) -> bool {
        self.target.is_some()
    }

    pub(crate) fn close(&mut self) {
        self.target = None;
        self.loading = false;
        self.page = None;
        self.error = None;
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn matches_target(&self, current: Option<&HistoryTarget>) -> bool {
        self.target.as_ref() == current
    }

    pub(crate) fn open(&mut self, target: HistoryTarget) -> HistoryRead {
        self.close();
        self.target = Some(target.clone());
        self.begin(target, None)
    }

    pub(crate) fn older(&mut self) -> Option<HistoryRead> {
        if self.loading {
            return None;
        }
        let target = self.target.clone()?;
        let before = self.page.as_ref()?.older_before.clone()?;
        Some(self.begin(target, Some(before)))
    }

    fn begin(&mut self, target: HistoryTarget, before: Option<String>) -> HistoryRead {
        self.revision = self.revision.wrapping_add(1);
        self.loading = true;
        self.error = None;
        HistoryRead {
            target,
            revision: self.revision,
            before,
        }
    }

    pub(crate) fn finish(
        &mut self,
        read: &HistoryRead,
        current: Option<&HistoryTarget>,
        result: Result<PtyHistoryResponse, TerminalRpcFailure>,
    ) -> bool {
        if !self.loading
            || self.target.as_ref() != current
            || current != Some(&read.target)
            || self.revision != read.revision
        {
            return false;
        }
        self.loading = false;
        match result {
            Ok(page) if valid_page(&page, read) => self.page = Some(page),
            Ok(_) => self.error = Some(HistoryError::Failed),
            Err(error) => self.error = Some(error.into()),
        }
        true
    }
}

fn valid_page(page: &PtyHistoryResponse, read: &HistoryRead) -> bool {
    let parse = |index: &str| {
        index
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| index.parse::<u64>().ok())
            .flatten()
    };
    let before = read.before.as_deref().and_then(parse);
    let mut first = None;
    let mut previous = None;
    if page.rows.len() > usize::from(aleph_protocol::pty::default_history_limit()) {
        return false;
    }
    for row in &page.rows {
        let Some(index) = parse(&row.index) else {
            return false;
        };
        if before.is_some_and(|value| index >= value)
            || previous.is_some_and(|value| index <= value)
        {
            return false;
        }
        first.get_or_insert(index);
        previous = Some(index);
    }
    page.older_before.as_deref().is_none_or(|cursor| {
        parse(cursor)
            .zip(first)
            .is_some_and(|(cursor, first)| cursor == first)
    }) && serde_json::to_vec(page).is_ok_and(|bytes| bytes.len() <= PTY_HISTORY_MAX_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::pty::PtyHistoryRow;

    fn target(epoch: u64) -> HistoryTarget {
        HistoryTarget {
            session_id: "session".into(),
            fence: RequestFence {
                epoch,
                selection_revision: 0,
            },
        }
    }

    fn page(index: &str, older: bool) -> PtyHistoryResponse {
        PtyHistoryResponse {
            rows: vec![PtyHistoryRow {
                index: index.into(),
                runs: vec![],
            }],
            older_before: older.then(|| index.into()),
            evicted: false,
        }
    }

    #[test]
    fn terminal_history_page_stays_anchored_until_older_page_is_admitted() {
        let mut history = History::default();
        let target = target(1);
        assert!(!history.is_open());
        let newest = history.open(target.clone());
        assert_eq!(newest.request().before, None);
        assert!(history.finish(&newest, Some(&target), Ok(page("10", true))));
        let older = history.older().unwrap();
        assert_eq!(older.request().before.as_deref(), Some("10"));
        assert_eq!(history.page, Some(page("10", true)));
        assert!(history.finish(&older, Some(&target), Ok(page("10", false))));
        assert_eq!(history.error, Some(HistoryError::Failed));
        assert_eq!(history.page, Some(page("10", true)));
        let retry = history.older().unwrap();
        assert!(history.finish(&retry, Some(&target), Ok(page("9", false))));
        assert_eq!(history.page, Some(page("9", false)));
        assert!(history.older().is_none());
    }

    #[test]
    fn terminal_history_rejects_late_replies_and_distinguishes_old_gateway() {
        let mut history = History::default();
        let old = target(1);
        let read = history.open(old.clone());
        assert!(!history.matches_target(None));
        history.close();
        let same_target = history.open(old.clone());
        assert!(!history.finish(&read, Some(&old), Ok(page("10", true))));
        let current = target(2);
        assert!(!history.matches_target(Some(&current)));
        history.close();
        let new_read = history.open(current.clone());
        assert!(!history.finish(&same_target, Some(&current), Ok(page("10", true))));
        let error = TerminalRpcFailure {
            code: Some(-32601),
            message: "method missing".into(),
        };
        assert!(history.finish(&new_read, Some(&current), Err(error)));
        assert_eq!(history.error, Some(HistoryError::Unsupported));
        assert_eq!(
            HistoryError::from(TerminalRpcFailure::local("method missing")),
            HistoryError::Failed
        );
        assert_eq!(
            HistoryError::from(TerminalRpcFailure {
                code: Some(-32000),
                message: String::new()
            }),
            HistoryError::Denied
        );
    }
}

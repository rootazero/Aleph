//! Pure projections for a caller-authorized application revision.
use super::{Access, Action, WorkbenchError};
use aleph_browser_provider_ipc::RuntimeSupport;
use aleph_protocol::workbench::{
    application::{
        validate_version, AppSummary, AppSummaryReason, AppVersion, Snapshot, SnapshotBar,
    },
    Body, Document,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AppAvailability {
    Hidden,
    Summary,
    Runnable,
}

pub fn app_availability(
    readable: bool,
    negotiated: bool,
    local: bool,
    support: &RuntimeSupport,
) -> AppAvailability {
    if !readable || !negotiated {
        AppAvailability::Hidden
    } else if local && support.runnable() {
        AppAvailability::Runnable
    } else {
        AppAvailability::Summary
    }
}

pub fn app_summary(
    version: &AppVersion,
    readable: bool,
    negotiated: bool,
    local: bool,
    support: &RuntimeSupport,
) -> Result<Option<AppSummary>, &'static str> {
    let reason = match app_availability(readable, negotiated, local, support) {
        AppAvailability::Hidden => return Ok(None),
        AppAvailability::Summary if !local => Some(AppSummaryReason::RemoteReadOnly),
        AppAvailability::Summary => Some(AppSummaryReason::RuntimeUnavailable),
        AppAvailability::Runnable => None,
    };
    let summary = AppSummary {
        key: version.key.clone(),
        revision: version.revision,
        summary: version.bundle.summary.clone(),
        runnable: reason.is_none(),
        reason,
    };
    summary.validate()?;
    Ok(Some(summary))
}

/// The caller must check the instance and source permissions and load the exact
/// document in the same authorized Store transaction. This only projects it.
pub fn snapshot_for(
    access: &Access,
    version: &AppVersion,
    source: &Document,
) -> Result<Snapshot, WorkbenchError> {
    access.authorize(Action::Read, &source.key)?;
    if version.key.session != access.session
        || version
            .bundle
            .sources
            .iter()
            .any(|s| s.key.session != access.session)
    {
        return Err(WorkbenchError::Denied);
    }
    // Validation also rejects duplicate source keys and unknown or repeated fields.
    validate_version(version).map_err(|_| WorkbenchError::Invalid)?;
    let declaration = version
        .bundle
        .sources
        .iter()
        .find(|s| s.key == source.key && s.revision == source.revision)
        .ok_or(WorkbenchError::Invalid)?;
    let Body::Simulation(sim) = &source.body else {
        return Err(WorkbenchError::Invalid);
    };
    let cursor = usize::try_from(sim.cursor).map_err(|_| WorkbenchError::Invalid)?;
    let visible = sim.bars.get(..cursor).ok_or(WorkbenchError::Invalid)?;
    if let (Some(last), Some(next)) = (visible.last(), sim.bars.get(cursor)) {
        if last.timestamp == next.timestamp {
            return Err(WorkbenchError::Invalid);
        }
    }
    let mut bars = Vec::with_capacity(visible.len());
    for bar in visible {
        let mut row = SnapshotBar::default();
        for field in &declaration.fields {
            match field.as_str() {
                "bars.symbol" => row.symbol = Some(bar.symbol.clone()),
                "bars.timestamp" => row.timestamp = Some(bar.timestamp),
                "bars.open" => row.open = Some(bar.open),
                "bars.high" => row.high = Some(bar.high),
                "bars.low" => row.low = Some(bar.low),
                "bars.close" => row.close = Some(bar.close),
                "bars.volume" => row.volume = Some(bar.volume),
                _ => return Err(WorkbenchError::Invalid),
            }
        }
        bars.push(row);
    }
    Ok(Snapshot {
        key: source.key.clone(),
        revision: source.revision,
        bars,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::workbench::Revision;
    use serde_json::json;

    #[test]
    fn application_projection_matrix() {
        let mut version: AppVersion = serde_json::from_value(json!({
            "key":{"session":"s","kind":"application","id":"a"},"revision":"1",
            "bundle":{"entry":"index.html","summary":"first",
                "assets":{"index.html":{"media_type":"text/html","content":"private"}},
                "inputs":[],"outputs":[],"sources":[]},"config":{}
        }))
        .unwrap();
        for mask in 0..128 {
            let readable = mask & 1 != 0;
            let negotiated = mask & 2 != 0;
            let local = mask & 4 != 0;
            let support = RuntimeSupport {
                isolated: mask & 8 != 0,
                offline: mask & 16 != 0,
                bounded: mask & 32 != 0,
                terminable: mask & 64 != 0,
            };
            let availability = app_availability(readable, negotiated, local, &support);
            let summary = app_summary(&version, readable, negotiated, local, &support).unwrap();
            if !readable || !negotiated {
                assert_eq!(availability, AppAvailability::Hidden);
                assert!(summary.is_none());
                continue;
            }
            let mut expected =
                json!({"key":version.key,"revision":"1","summary":"first","runnable":mask == 127});
            if mask == 127 {
                assert_eq!(availability, AppAvailability::Runnable);
            } else {
                assert_eq!(availability, AppAvailability::Summary);
                expected["reason"] = if local {
                    json!("runtime_unavailable")
                } else {
                    json!("remote_read_only")
                };
            }
            assert_eq!(serde_json::to_value(summary.unwrap()).unwrap(), expected);
        }
        let support = RuntimeSupport::default();
        for (revision, text) in [(2, "second"), (1, "first")] {
            version.revision = Revision(revision);
            version.parent = (revision == 2).then_some(Revision(1));
            version.bundle.summary = text.into();
            let summary = app_summary(&version, true, true, true, &support)
                .unwrap()
                .unwrap();
            assert_eq!(
                (summary.revision, summary.summary.as_str()),
                (version.revision, text)
            );
            assert!(app_summary(&version, false, true, true, &support)
                .unwrap()
                .is_none());
        }
        version.revision = Revision(0);
        assert!(app_summary(&version, true, true, true, &support).is_err());
        assert!(app_summary(&version, false, true, true, &support)
            .unwrap()
            .is_none());
    }
}

#[cfg(test)]
#[path = "application_snapshot_tests.rs"]
mod snapshot_tests;

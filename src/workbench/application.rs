//! Pure projections for a caller-authorized application revision.
use aleph_browser_provider_ipc::RuntimeSupport;
use aleph_protocol::workbench::application::{AppSummary, AppSummaryReason, AppVersion};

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

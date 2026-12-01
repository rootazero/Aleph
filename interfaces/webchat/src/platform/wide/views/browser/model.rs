pub use shared_ui_logic::browser_viewer::model::*;
use leptos::prelude::*;

/// Context handle for the workspace's Browser tab.
///
/// Provided by whoever owns the producer wiring (not wired at the Panel root
/// yet); `WorkspacePanel` offers the Browser body only when this context
/// exists **and** holds a bound model.
#[derive(Clone, Copy)]
pub struct BrowserWorkspace {
    pub model: RwSignal<BrowserViewerModel>,
    /// Count of decoded `browser.live.*` bus frames seen by the bridge. Not
    /// reactive: it only fences a Gateway list snapshot against frames that
    /// landed while the list request was in flight (see `bridge::seed_workspace`).
    frames: StoredValue<u64>,
}

impl BrowserWorkspace {
    #[must_use]
    pub fn new() -> Self {
        Self {
            model: RwSignal::new(BrowserViewerModel::default()),
            frames: StoredValue::new(0),
        }
    }

    /// Record one decoded browser-live bus frame (disposed handle: no-op).
    pub fn note_frame(&self) {
        let _ = self.frames.try_update_value(|n| *n = n.wrapping_add(1));
    }

    /// Decoded browser-live frames seen so far (`0` once disposed).
    #[must_use]
    pub fn frame_seq(&self) -> u64 {
        self.frames.try_get_value().unwrap_or(0)
    }

    /// Tracked: does the tab have something to show?
    #[must_use]
    pub fn has_browser(&self) -> bool {
        self.model.with(|model| model.bound().is_some())
    }
}

impl Default for BrowserWorkspace {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::browser_live::{
        BrowserTargetBinding, ConversationBinding, DisplayPolicy, IssuerIdentity, PreviewKind,
        PreviewProvenance, PreviewResource, PreviewSource, RedactionStatus, ResourceBinding,
        ViewerBinding,
    };

    #[test]
    fn workspace_has_browser_only_when_bound() {
        let workspace = BrowserWorkspace::new();
        assert!(!workspace.has_browser());
        let resource = PreviewResource {
            resource_id: "fixture-resource".into(),
            revision: 1,
            binding: ResourceBinding::Browser {
                viewer: ViewerBinding {
                    principal: IssuerIdentity::User { user_id: "fixture-user".into() },
                    task: ConversationBinding {
                        session_key: "agent:fixture:browser".into(),
                        run_id: "fixture-run".into(),
                    },
                    target: BrowserTargetBinding {
                        profile: "default".into(),
                        browser_session_id: "fixture-session".into(),
                        target_id: "fixture-target".into(),
                    },
                },
            },
            kind: PreviewKind::Page,
            display: DisplayPolicy::ExplicitOnly,
            source: PreviewSource::BrowserTool,
            provenance: PreviewProvenance::NotManaged,
            expires_at_ms: 2_000,
            redaction: RedactionStatus::Safe,
            companion_candidates: Vec::new(),
        };
        workspace.model.set(BrowserViewerModel::from_resource(resource).unwrap());
        assert!(workspace.has_browser());
    }
}

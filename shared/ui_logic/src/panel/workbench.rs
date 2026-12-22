//! Resource selection over the ordered workspace projection. Reads stay with Core.
use aleph_protocol::panel::PanelTabStatus;
use aleph_protocol::workbench::{ResourceKey, ResourceKind, ViewId};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Scope {
    endpoint: String,
    subject: String,
    connection: String,
    project: String,
    project_generation: u64,
    session: String,
    run: Option<String>,
    /// Monotonic for this mounted model across room, connection and grant changes.
    generation: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    id: ViewId,
    status: PanelTabStatus,
    document_kind: ResourceKind,
    accepts: Vec<String>,
}

fn singleton_view(kind: ResourceKind) -> Option<ViewId> {
    match kind {
        ResourceKind::Tray => Some(ViewId::Tray),
        ResourceKind::Activity => Some(ViewId::Activity),
        ResourceKind::Approval => Some(ViewId::Approvals),
        _ => None,
    }
}

// The registry has already sorted ties by descriptor order and qualified key.
fn select(
    views: &[View],
    kind: ResourceKind,
    content: Option<&str>,
    preferred: Option<ViewId>,
) -> Option<ViewId> {
    views
        .iter()
        .filter(|v| v.status == PanelTabStatus::Enabled)
        .filter_map(|v| {
            let direct = kind == v.document_kind;
            let exact = content.is_some_and(|c| v.accepts.iter().any(|a| a == c));
            (direct || exact).then_some(((Some(v.id) != preferred, !direct, !exact), v.id))
        })
        .min_by_key(|(priority, _)| *priority)
        .map(|(_, id)| id)
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Activity {
    editing: bool,
    composing: bool,
    dirty: bool,
    opening: bool,
    fullscreen: bool,
    team: bool,
    background: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReadResult {
    Granted {
        revision: u64,
        content_type: Option<String>,
    },
    Denied,
    Failed,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Viewport {
    #[serde(skip_deserializing)]
    base_revision: u64,
    scroll: i64,
    zoom: f64,
    selection: Option<String>,
    draft: Option<String>,
    opener: Option<String>,
}

impl Viewport {
    fn is_valid(&self) -> bool {
        self.zoom.is_finite() && self.zoom > 0.0
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceEvent {
    Switch {
        scope: Scope,
        workspace: Vec<View>,
    },
    SwitchLibrary {
        scope: Scope,
        workspace: Vec<View>,
    },
    Directory {
        scope: Scope,
        view: Option<ViewId>,
    },
    Open {
        scope: Scope,
        key: ResourceKey,
        preferred: Option<ViewId>,
    },
    Offer {
        scope: Scope,
        key: ResourceKey,
    },
    Resolve {
        scope: Scope,
        key: ResourceKey,
        request: u64,
        result: ReadResult,
        activity: Activity,
    },
    Save {
        scope: Scope,
        key: ResourceKey,
        revision: u64,
        viewport: serde_json::Value,
    },
    Dismiss {
        scope: Scope,
    },
    Invalidate {
        scope: Scope,
    },
    Revoke {
        scope: Scope,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Resource {
    pub key: ResourceKey,
    pub view: ViewId,
    pub revision: u64,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum WorkspaceEffect {
    ShowDirectory {
        view: ViewId,
    },
    Show {
        resource: Resource,
        viewport: Option<Viewport>,
        reason: Option<&'static str>,
    },
    Hint {
        resource: Resource,
    },
    Keep {
        request: Option<u64>,
    },
    Close,
    Explain {
        reason: &'static str,
    },
}
use WorkspaceEffect::*;
fn keep() -> WorkspaceEffect {
    Keep { request: None }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct LocalKey {
    endpoint: String,
    subject: String,
    project: String,
    key: ResourceKey,
}

impl Scope {
    fn room(&self) -> (String, String, String, String) {
        (
            self.endpoint.clone(),
            self.subject.clone(),
            self.project.clone(),
            self.session.clone(),
        )
    }

    fn owns(&self, k: &LocalKey) -> bool {
        k.endpoint == self.endpoint
            && k.subject == self.subject
            && k.project == self.project
            && k.key.session == self.session
    }

    fn local(&self, key: &ResourceKey) -> LocalKey {
        LocalKey {
            endpoint: self.endpoint.clone(),
            subject: self.subject.clone(),
            project: self.project.clone(),
            key: key.clone(),
        }
    }
}

#[derive(Default)]
struct Saved {
    view: Option<ViewId>,
    revision: u64,
    viewport: Option<Viewport>,
    offered: Option<(String, u64)>,
}
struct Pending {
    id: u64,
    key: ResourceKey,
    preferred: Option<ViewId>,
}

#[derive(Default)]
pub struct WorkbenchModel {
    scope: Option<Scope>,
    generation: Option<u64>,
    disconnected: bool,
    views: Vec<View>,
    next_request: u64,
    manual: Option<Pending>,
    automatic: Option<Pending>,
    active: Option<Resource>,
    directory: Option<ViewId>,
    saved: HashMap<LocalKey, Saved>,
    dismissed: HashMap<(String, String, String, String), String>,
}

impl WorkbenchModel {
    pub fn reduce(&mut self, event: WorkspaceEvent) -> WorkspaceEffect {
        use WorkspaceEvent::*;
        let library = matches!(event, SwitchLibrary { .. });
        let scope = match &event {
            Switch { scope, .. } | SwitchLibrary { scope, .. } => scope,
            Directory { scope, .. }
            | Open { scope, .. }
            | Offer { scope, .. }
            | Resolve { scope, .. }
            | Save { scope, .. }
            | Dismiss { scope }
            | Invalidate { scope }
            | Revoke { scope } => {
                if self.scope.as_ref() != Some(scope)
                    || (self.disconnected && !matches!(event, Revoke { .. }))
                {
                    return keep();
                }
                scope
            }
        };
        match event {
            Switch { scope, workspace } | SwitchLibrary { scope, workspace } => {
                if self.generation.is_some_and(|g| g >= scope.generation) {
                    return keep();
                }
                self.generation = Some(scope.generation);
                self.disconnected = false;
                self.manual = None;
                self.automatic = None;
                if [&scope.endpoint, &scope.subject, &scope.connection]
                    .iter()
                    .any(|s| s.trim().is_empty())
                    || if library {
                        !scope.session.is_empty() || scope.run.is_some()
                    } else {
                        scope.session.trim().is_empty()
                    }
                {
                    self.scope = None;
                    self.views.clear();
                    self.active = None;
                    self.directory = None;
                    return Close;
                }
                let retain = self.scope.as_ref().is_some_and(|old| {
                    old.endpoint == scope.endpoint
                        && old.subject == scope.subject
                        && old.connection == scope.connection
                        && old.project == scope.project
                        && old.project_generation == scope.project_generation
                        && old.session == scope.session
                });
                // A hidden editor can also lose its grant while another view is active.
                let enabled = |id| {
                    workspace
                        .iter()
                        .any(|v| v.id == id && v.status == PanelTabStatus::Enabled)
                };
                self.saved
                    .retain(|k, saved| !scope.owns(k) || saved.view.is_none_or(enabled));
                let close = self
                    .active
                    .as_ref()
                    .is_some_and(|active| !retain || !enabled(active.view))
                    || self.directory.is_some_and(|id| !retain || !enabled(id));
                self.scope = Some(scope);
                self.views = workspace;
                if close {
                    self.active = None;
                    self.directory = None;
                    return Close;
                }
                keep()
            }
            Directory { view, .. } => {
                if view.is_some_and(|id| {
                    !self
                        .views
                        .iter()
                        .any(|v| v.id == id && v.status == PanelTabStatus::Enabled)
                }) {
                    return Explain {
                        reason: "unavailable",
                    };
                }
                self.manual = None;
                self.automatic = None;
                self.active = None;
                self.directory = view;
                view.map_or(Close, |view| ShowDirectory { view })
            }
            Revoke { .. } | Invalidate { .. } | Dismiss { .. } => {
                self.manual = None;
                self.automatic = None;
                self.active = None;
                self.directory = None;
                if matches!(event, Dismiss { .. }) {
                    if let Some(run) = &scope.run {
                        self.dismissed.insert(scope.room(), run.clone());
                    }
                } else {
                    if matches!(event, Revoke { .. }) {
                        self.saved.retain(|k, _| !scope.owns(k));
                    }
                    self.disconnected = matches!(event, Invalidate { .. });
                    if !self.disconnected {
                        self.scope = None;
                    }
                    self.views.clear();
                }
                Close
            }
            Open {
                ref key, preferred, ..
            } => self.begin(scope, key, false, preferred),
            Offer { ref key, .. } => self.begin(scope, key, true, None),
            Save {
                ref key,
                revision,
                ref viewport,
                ..
            } => {
                if !self
                    .active
                    .as_ref()
                    .is_some_and(|r| r.key == *key && r.revision == revision)
                {
                    return keep();
                }
                // The draft base belongs to the model, even when a caller echoes Show.
                let mut input = viewport.clone();
                if let Some(fields) = input.as_object_mut() {
                    fields.remove("base_revision");
                }
                let Some(mut next) = serde_json::from_value::<Viewport>(input)
                    .ok()
                    .filter(Viewport::is_valid)
                else {
                    return Explain {
                        reason: "invalid_viewport",
                    };
                };
                let entry = self.saved.entry(scope.local(key)).or_default();
                next.base_revision = entry
                    .viewport
                    .as_ref()
                    .filter(|v| v.draft.is_some() && next.draft.is_some())
                    .map_or(revision, |v| v.base_revision);
                entry.viewport = Some(next);
                keep()
            }
            Resolve {
                ref key,
                request,
                ref result,
                ref activity,
                ..
            } => self.resolve(scope, key, request, result, activity),
        }
    }

    fn begin(
        &mut self,
        scope: &Scope,
        key: &ResourceKey,
        automatic: bool,
        preferred: Option<ViewId>,
    ) -> WorkspaceEffect {
        if key.session != scope.session
            || (scope.session.is_empty() && (automatic || key.kind != ResourceKind::Canvas))
        {
            return keep();
        }
        if automatic
            && (scope.run.as_deref().is_none_or(|id| id.trim().is_empty())
                || self.dismissed.get(&scope.room()) == scope.run.as_ref())
        {
            return keep();
        }
        if key.id.trim().is_empty() && singleton_view(key.kind).is_none() {
            return Explain {
                reason: "invalid_resource",
            };
        }
        self.next_request += 1;
        let pending = Pending {
            id: self.next_request,
            key: key.clone(),
            preferred,
        };
        if automatic {
            self.automatic = Some(pending);
        } else {
            self.manual = Some(pending);
        }
        Keep {
            request: Some(self.next_request),
        }
    }

    fn resolve(
        &mut self,
        scope: &Scope,
        key: &ResourceKey,
        request: u64,
        result: &ReadResult,
        activity: &Activity,
    ) -> WorkspaceEffect {
        let auto = self.automatic.as_ref().is_some_and(|p| p.id == request);
        let pending = if auto {
            &mut self.automatic
        } else {
            &mut self.manual
        };
        let Some(Pending { preferred, .. }) = pending.take_if(|p| p.id == request && p.key == *key)
        else {
            return keep();
        };
        let requested = key;
        let mut key = key.clone();
        let singleton = singleton_view(key.kind);
        if let Some(view) = singleton {
            key.id = view.as_str().into()
        }
        let key = &key;
        let local = scope.local(key);
        let (revision, content) = match result {
            ReadResult::Failed => {
                return Explain {
                    reason: "read_failed",
                }
            }
            ReadResult::Denied => {
                self.saved.remove(&local);
                let same_resource = |p: &mut Pending| {
                    p.key == *requested || (singleton.is_some() && p.key.kind == key.kind)
                };
                self.manual.take_if(same_resource);
                self.automatic.take_if(same_resource);
                if self.directory.is_some() || self.active.as_ref().is_some_and(|a| a.key != *key) {
                    return Explain {
                        reason: "access_denied",
                    };
                }
                self.active = None;
                self.directory = None;
                return Close;
            }
            ReadResult::Granted {
                revision,
                content_type,
            } => (*revision, content_type.as_deref()),
        };
        let Some(view) = select(&self.views, key.kind, content, preferred) else {
            return Explain {
                reason: "unavailable",
            };
        };
        let entry = self.saved.entry(local).or_default();
        if revision < entry.revision {
            return keep();
        }
        let resource = Resource {
            key: key.clone(),
            view,
            revision,
        };
        if auto {
            let Some(run) = scope.run.as_ref() else {
                return keep();
            };
            if activity.fullscreen
                || activity.team
                || activity.background
                || entry
                    .offered
                    .as_ref()
                    .is_some_and(|(r, v)| r == run && *v >= revision)
            {
                return keep();
            }
            entry.revision = revision;
            entry.offered = Some((run.clone(), revision));
            if activity.editing
                || activity.composing
                || activity.dirty
                || activity.opening
                || self.manual.is_some()
                || self.directory.is_some()
                || self.active.is_some()
            {
                return Hint { resource };
            }
        }
        entry.revision = revision;
        entry.view = Some(view);
        entry.viewport.take_if(|v| !v.is_valid());
        self.directory = None;
        self.active = Some(resource.clone());
        let fallback = view == ViewId::Files
            && key.kind == ResourceKind::File
            && !self
                .views
                .iter()
                .any(|v| v.id == view && v.accepts.iter().any(|a| Some(a.as_str()) == content));
        Show {
            resource,
            viewport: entry.viewport.clone(),
            reason: fallback.then_some("open_in_files"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use WorkspaceEvent::*;

    fn scope(session: &str, run: &str, generation: u64) -> Scope {
        Scope {
            endpoint: "ipc".into(),
            subject: "me".into(),
            connection: "1".into(),
            project: "p".into(),
            project_generation: 1,
            session: session.into(),
            run: Some(run.into()),
            generation,
        }
    }

    fn key(s: &Scope, id: &str) -> ResourceKey {
        ResourceKey {
            session: s.session.clone(),
            kind: ResourceKind::Canvas,
            id: id.into(),
        }
    }

    fn catalog() -> Vec<View> {
        serde_json::from_value(json!([
            {"id":"files","status":"enabled","documentKind":"file","accepts":["file"]},
            {"id":"canvas","status":"enabled","documentKind":"canvas","accepts":["canvas"]}
        ]))
        .unwrap()
    }

    fn activate(m: &mut WorkbenchModel, s: &Scope) {
        m.reduce(Switch {
            scope: s.clone(),
            workspace: catalog(),
        });
    }

    fn begin(m: &mut WorkbenchModel, s: &Scope, k: &ResourceKey, auto: bool) -> u64 {
        let event = if auto {
            Offer {
                scope: s.clone(),
                key: k.clone(),
            }
        } else {
            Open {
                scope: s.clone(),
                key: k.clone(),
                preferred: None,
            }
        };
        let Keep { request: Some(id) } = m.reduce(event) else {
            panic!("expected a read")
        };
        id
    }

    fn reply(
        s: &Scope,
        k: &ResourceKey,
        request: u64,
        revision: u64,
        activity: Activity,
    ) -> WorkspaceEvent {
        Resolve {
            scope: s.clone(),
            key: k.clone(),
            request,
            result: ReadResult::Granted {
                revision,
                content_type: None,
            },
            activity,
        }
    }

    fn read(
        m: &mut WorkbenchModel,
        s: &Scope,
        k: &ResourceKey,
        auto: bool,
        revision: u64,
    ) -> WorkspaceEffect {
        let id = begin(m, s, k, auto);
        m.reduce(reply(s, k, id, revision, Activity::default()))
    }

    #[test]
    fn library_without_session_only_accepts_manual_canvas() {
        let mut m = WorkbenchModel::default();
        let mut s = scope("", "", 1);
        s.run = None;
        let k = key(&s, "doc");
        activate(&mut m, &s);
        let open = |key| Open {
            scope: s.clone(),
            key,
            preferred: None,
        };
        assert_eq!(m.reduce(open(k.clone())), keep());
        s.generation += 1;
        m.reduce(SwitchLibrary {
            scope: s.clone(),
            workspace: catalog(),
        });
        assert_eq!(
            m.reduce(Offer {
                scope: s.clone(),
                key: k.clone()
            }),
            keep()
        );
        let file = ResourceKey {
            kind: ResourceKind::File,
            ..k.clone()
        };
        assert_eq!(
            m.reduce(Open {
                scope: s.clone(),
                key: file,
                preferred: None
            }),
            keep()
        );
        assert!(matches!(read(&mut m, &s, &k, false, 2), Show { .. }));
        let pending = begin(&mut m, &s, &k, false);
        activate(&mut m, &scope("real", "run", 3));
        assert_eq!(
            m.reduce(reply(&s, &k, pending, 3, Activity::default())),
            keep()
        );
    }

    #[test]
    fn denied_canvas_offer_preserves_files_directory() {
        let mut m = WorkbenchModel::default();
        let s = scope("s", "run", 1);
        activate(&mut m, &s);
        m.reduce(Directory {
            scope: s.clone(),
            view: Some(ViewId::Files),
        });
        let k = key(&s, "private");
        let request = begin(&mut m, &s, &k, true);
        let denied = Resolve {
            scope: s.clone(),
            key: k,
            request,
            result: ReadResult::Denied,
            activity: Activity::default(),
        };
        assert_eq!(
            m.reduce(denied),
            Explain {
                reason: "access_denied"
            }
        );
        assert_eq!(m.directory, Some(ViewId::Files));
        assert!(matches!(
            read(&mut m, &s, &key(&s, "other"), true, 2),
            Hint { .. }
        ));
    }

    #[test]
    fn directory_cancels_pending_open_without_dismissing_offers() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "run", 1);
        activate(&mut m, &s);
        let k = key(&s, "doc");
        let pending = begin(&mut m, &s, &k, false);
        assert_eq!(
            m.reduce(Directory {
                scope: s.clone(),
                view: Some(ViewId::Canvas)
            }),
            ShowDirectory {
                view: ViewId::Canvas
            }
        );
        assert_eq!(
            m.reduce(Directory {
                scope: s.clone(),
                view: Some(ViewId::Tray)
            }),
            Explain {
                reason: "unavailable"
            }
        );
        assert_eq!(
            m.reduce(reply(&s, &k, pending, 1, Activity::default())),
            keep()
        );
        assert!(matches!(read(&mut m, &s, &k, true, 2), Hint { .. }));
        let mut workspace = catalog();
        workspace.remove(1);
        assert_eq!(
            m.reduce(Switch {
                scope: scope("a", "run", 2),
                workspace
            }),
            Close
        );
    }

    #[test]
    fn open_prefers_valid_exact_match() {
        let mut views = catalog();
        let k = key(&scope("a", "r", 1), "doc");
        views[0].accepts.push("text/plain".into());
        assert_eq!(
            select(&views, k.kind, Some("text/plain"), None),
            Some(ViewId::Canvas)
        );
        assert_eq!(
            select(&views, k.kind, Some("text/plain"), Some(ViewId::Files)),
            Some(ViewId::Files)
        );
        views[0].status = PanelTabStatus::Disabled;
        assert_eq!(
            select(&views, k.kind, Some("text/plain"), Some(ViewId::Files)),
            Some(ViewId::Canvas)
        );
        assert_eq!(select(&[], k.kind, None, None), None);
    }

    #[test]
    fn dismiss_survives_session_switch() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let k = key(&s, "doc");
        activate(&mut m, &s);
        assert!(matches!(read(&mut m, &s, &k, true, 1), Show { .. }));
        assert_eq!(m.reduce(Dismiss { scope: s.clone() }), Close);
        activate(&mut m, &scope("b", "r", 2));
        let back = scope("a", "r", 3);
        activate(&mut m, &back);
        assert_eq!(
            m.reduce(Offer {
                scope: back,
                key: k.clone()
            }),
            keep()
        );
        let next = scope("a", "next", 4);
        activate(&mut m, &next);
        let id = begin(&mut m, &next, &k, true);
        assert!(matches!(
            m.reduce(reply(
                &next,
                &k,
                id,
                2,
                Activity {
                    dirty: true,
                    ..Default::default()
                }
            )),
            Hint { .. }
        ));
        let idle = scope("a", "idle", 5);
        activate(&mut m, &idle);
        assert!(matches!(read(&mut m, &idle, &k, true, 3), Show { .. }));
    }

    #[test]
    fn old_generation_never_reopens() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let k = key(&s, "doc");
        activate(&mut m, &s);
        let id = begin(&mut m, &s, &k, false);
        m.reduce(Revoke { scope: s.clone() });
        activate(&mut m, &s);
        assert_eq!(
            m.reduce(Open {
                scope: s.clone(),
                key: k.clone(),
                preferred: None
            }),
            keep()
        );
        let fresh = scope("a", "r", 2);
        activate(&mut m, &fresh);
        assert_eq!(m.reduce(reply(&s, &k, id, 1, Activity::default())), keep());
        assert!(matches!(read(&mut m, &fresh, &k, false, 1), Show { .. }));
    }

    #[test]
    fn stale_and_duplicate_results_cannot_replace_newer_content() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let k = key(&s, "doc");
        activate(&mut m, &s);
        let a = begin(&mut m, &s, &k, false);
        let b = begin(&mut m, &s, &k, false);
        assert_eq!(m.reduce(reply(&s, &k, a, 10, Activity::default())), keep());
        let mut wrong = s.clone();
        wrong.connection = "2".into();
        assert_eq!(
            m.reduce(reply(&wrong, &k, b, 10, Activity::default())),
            keep()
        );
        assert!(matches!(
            m.reduce(reply(&s, &k, b, 3, Activity::default())),
            Show { .. }
        ));
        assert_eq!(m.reduce(reply(&s, &k, b, 3, Activity::default())), keep());
        assert_eq!(read(&mut m, &s, &k, false, 2), keep());
        assert!(matches!(read(&mut m,&s,&k,false,4),Show{resource,..} if resource.revision==4));
        assert_eq!(m.saved.len(), 1);
    }

    #[test]
    fn busy_hint_requires_another_read_and_denial_has_no_fallback() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let mut k = key(&s, "doc");
        k.kind = ResourceKind::File;
        activate(&mut m, &s);
        let id = begin(&mut m, &s, &k, true);
        let hint = reply(
            &s,
            &k,
            id,
            1,
            Activity {
                composing: true,
                ..Default::default()
            },
        );
        assert!(matches!(m.reduce(hint.clone()), Hint { .. }));
        assert_eq!(m.reduce(hint), keep());
        let click = begin(&mut m, &s, &k, false);
        assert_eq!(
            m.reduce(Resolve {
                scope: s.clone(),
                key: k.clone(),
                request: click,
                result: ReadResult::Denied,
                activity: Default::default()
            }),
            Close
        );
        assert!(matches!(
            read(&mut m, &s, &k, false, 2),
            Show {
                reason: Some(_),
                ..
            }
        ));
    }

    fn save(m: &mut WorkbenchModel, s: &Scope, k: &ResourceKey, scroll: i32) {
        m.reduce(Save {
            scope: s.clone(),
            key: k.clone(),
            revision: 1,
            viewport: json!({"scroll":scroll,"draft":"draft","selection":"range","zoom":1.0}),
        });
    }

    #[test]
    fn viewport_is_local_and_disconnect_preserves_draft_but_revoke_erases_it() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let k = key(&s, "doc");
        activate(&mut m, &s);
        read(&mut m, &s, &k, false, 1);
        save(&mut m, &s, &k, 12);
        m.reduce(Invalidate { scope: s.clone() });
        let mut web = scope("a", "r", 2);
        web.endpoint = "web".into();
        activate(&mut m, &web);
        assert!(matches!(
            read(&mut m, &web, &k, false, 1),
            Show { viewport: None, .. }
        ));
        save(&mut m, &web, &k, 99);
        let mut back = scope("a", "r", 3);
        back.connection = "new".into();
        activate(&mut m, &back);
        assert!(
            matches!(read(&mut m,&back,&k,false,1),Show{viewport:Some(v),..} if v.scroll==12 && v.draft==Some("draft".into()))
        );
        m.reduce(Revoke { scope: back });
        let fresh = scope("a", "r", 4);
        activate(&mut m, &fresh);
        assert!(matches!(
            read(&mut m, &fresh, &k, false, 1),
            Show { viewport: None, .. }
        ));
    }

    #[test]
    fn draft_base_survives_edits_until_explicitly_cleared() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let k = key(&s, "doc");
        activate(&mut m, &s);
        read(&mut m, &s, &k, false, 3);
        let save_at = |revision, viewport| Save {
            scope: s.clone(),
            key: k.clone(),
            revision,
            viewport,
        };
        m.reduce(save_at(3, json!({"scroll":0,"zoom":1,"draft":"original"})));
        read(&mut m, &s, &k, false, 4);
        for viewport in [
            json!({"scroll":1,"zoom":1,"draft":"edited"}),
            json!({"scroll":2,"zoom":1,"draft":"edited","base_revision":4}),
            json!({"scroll":3,"zoom":1,"draft":"edited","base_revision":"bad"}),
        ] {
            assert_eq!(m.reduce(save_at(4, viewport)), keep());
            let Show {
                viewport: Some(v), ..
            } = read(&mut m, &s, &k, false, 4)
            else {
                panic!("draft lost")
            };
            assert_eq!(v.base_revision, 3);
            assert_eq!(v.draft.as_deref(), Some("edited"));
        }
        m.reduce(save_at(
            4,
            json!({"scroll":3,"zoom":1,"draft":null,"base_revision":3}),
        ));
        m.reduce(save_at(
            4,
            json!({"scroll":3,"zoom":1,"draft":"new","base_revision":3}),
        ));
        let Show {
            viewport: Some(v), ..
        } = read(&mut m, &s, &k, false, 4)
        else {
            panic!("new draft lost")
        };
        assert_eq!(v.base_revision, 4);
        assert_eq!(v.draft.as_deref(), Some("new"));
    }

    #[test]
    fn invalid_save_preserves_last_valid_draft_and_other_resources() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let a = key(&s, "a");
        let b = key(&s, "b");
        read(&mut m, &s, &a, false, 1);
        save(&mut m, &s, &a, 12);
        read(&mut m, &s, &b, false, 3);
        let save_b = |revision, viewport| Save {
            scope: s.clone(),
            key: b.clone(),
            revision,
            viewport,
        };
        let draft = json!({"scroll":99,"zoom":1,"draft":"mine"});
        assert_eq!(m.reduce(save_b(3, draft)), keep());
        let restored = read(&mut m, &s, &b, false, 4);
        assert!(matches!(&restored, Show {viewport:Some(v),..}
            if v.base_revision == 3 && v.scroll == 99 && v.draft.as_deref() == Some("mine")));
        for invalid in [
            json!({"scroll":1,"zoom":0}),
            json!({"scroll":1,"zoom":"bad"}),
            Value::Null,
        ] {
            assert_eq!(
                m.reduce(save_b(4, invalid)),
                Explain {
                    reason: "invalid_viewport"
                }
            );
            assert_eq!(read(&mut m, &s, &b, false, 4), restored);
        }
        assert!(matches!(read(&mut m,&s,&a,false,1),Show{viewport:Some(v),..} if v.scroll==12));
    }

    #[test]
    fn corrupt_viewport_only_discards_its_own_entry() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let a = key(&s, "a");
        let b = key(&s, "b");
        read(&mut m, &s, &a, false, 1);
        save(&mut m, &s, &a, 12);
        read(&mut m, &s, &b, false, 1);
        save(&mut m, &s, &b, 99);
        let local = s.local(&b);
        m.saved
            .get_mut(&local)
            .unwrap()
            .viewport
            .as_mut()
            .unwrap()
            .zoom = f64::NAN;
        assert!(matches!(read(&mut m,&s,&a,false,1),Show{viewport:Some(v),..} if v.scroll==12));
        assert!(matches!(
            read(&mut m, &s, &b, false, 1),
            Show { viewport: None, .. }
        ));
        assert!(m.saved[&local].viewport.is_none());
    }

    #[test]
    fn hint_revision_is_a_floor_for_click_and_offers_do_not_steal_focus() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let k = key(&s, "doc");
        activate(&mut m, &s);
        for activity in [
            Activity {
                fullscreen: true,
                ..Default::default()
            },
            Activity {
                team: true,
                ..Default::default()
            },
            Activity {
                background: true,
                ..Default::default()
            },
        ] {
            let id = begin(&mut m, &s, &k, true);
            assert_eq!(m.reduce(reply(&s, &k, id, 4, activity)), keep());
        }
        let id = begin(&mut m, &s, &k, true);
        assert!(matches!(
            m.reduce(reply(
                &s,
                &k,
                id,
                4,
                Activity {
                    editing: true,
                    ..Default::default()
                }
            )),
            Hint { .. }
        ));
        assert_eq!(read(&mut m, &s, &k, true, 4), keep());
        assert_eq!(read(&mut m, &s, &k, false, 3), keep());
        assert!(matches!(read(&mut m, &s, &k, false, 4), Show { .. }));
    }

    #[test]
    fn revoke_after_disconnect_erases_input() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let k = key(&s, "doc");
        activate(&mut m, &s);
        read(&mut m, &s, &k, false, 1);
        save(&mut m, &s, &k, 12);
        m.reduce(Invalidate { scope: s.clone() });
        m.reduce(Revoke { scope: s });
        let fresh = scope("a", "r", 2);
        activate(&mut m, &fresh);
        assert!(matches!(
            read(&mut m, &fresh, &k, false, 1),
            Show { viewport: None, .. }
        ));
    }

    #[test]
    fn singletons_use_the_view_key_and_empty_catalog_cannot_open() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let mut k = key(&s, "arbitrary");
        k.kind = ResourceKind::Approval;
        let workspace=serde_json::from_value(json!([{"id":"approvals","documentKind":"approval","accepts":["approval"],"status":"enabled"}])).unwrap();
        m.reduce(Switch {
            scope: s.clone(),
            workspace,
        });
        assert!(
            matches!(read(&mut m,&s,&k,false,1),Show{resource,..} if resource.key.id=="approvals")
        );
        let fresh = scope("a", "r", 2);
        assert_eq!(
            m.reduce(Switch {
                scope: fresh.clone(),
                workspace: vec![]
            }),
            Close
        );
        assert!(matches!(read(&mut m, &fresh, &k, false, 2), Explain { .. }));
    }

    #[test]
    fn callbacks_must_match_the_whole_scope_and_requested_key() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let k = key(&s, "doc");
        activate(&mut m, &s);
        let id = begin(&mut m, &s, &k, false);
        for wrong in [
            Scope {
                project_generation: 2,
                ..s.clone()
            },
            Scope {
                subject: "new".into(),
                ..s.clone()
            },
            Scope {
                project: "new".into(),
                ..s.clone()
            },
            Scope {
                endpoint: "web".into(),
                ..s.clone()
            },
            scope("b", "r", 1),
            scope("a", "old", 1),
        ] {
            assert_eq!(
                m.reduce(reply(&wrong, &k, id, 1, Activity::default())),
                keep()
            );
        }
        assert_eq!(
            m.reduce(reply(&s, &key(&s, "wrong"), id, 1, Activity::default())),
            keep()
        );
        assert!(matches!(
            m.reduce(reply(&s, &k, id, 1, Activity::default())),
            Show { .. }
        ));
    }

    #[test]
    fn disabled_view_cannot_restore_hidden_input_after_reinstall() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let k = key(&s, "doc");
        activate(&mut m, &s);
        read(&mut m, &s, &k, false, 1);
        save(&mut m, &s, &k, 12);
        m.reduce(Dismiss { scope: s });
        let mut workspace = catalog();
        workspace[1].status = PanelTabStatus::Disabled;
        m.reduce(Switch {
            scope: scope("a", "r", 2),
            workspace,
        });
        let fresh = scope("a", "r", 3);
        activate(&mut m, &fresh);
        assert!(matches!(
            read(&mut m, &fresh, &k, false, 1),
            Show { viewport: None, .. }
        ));
    }
}

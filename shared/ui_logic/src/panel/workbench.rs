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
    let mut enabled = views.iter().filter(|v| v.status == PanelTabStatus::Enabled);
    if kind == ResourceKind::Application {
        return enabled.find(|v| v.id == ViewId::Catalog).map(|v| v.id);
    }
    enabled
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
    #[serde(default)]
    compact: bool,
    instance: Option<String>,
    fallback: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReadResult {
    Granted {
        revision: u64,
        content_type: Option<String>,
    },
    Denied,
    Replaced,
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
        seq: Option<u64>,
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
    InvalidateOffers {
        scope: Scope,
    },
    Interact {
        scope: Scope,
    },
    Pin {
        scope: Scope,
        value: bool,
    },
    Follow {
        scope: Scope,
    },
    Dismiss {
        scope: Scope,
    },
    Invalidate {
        scope: Scope,
    },
    RevokeResource {
        scope: Scope,
        instance: Option<String>,
        key: ResourceKey,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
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
    RetainInstance {
        instance: String,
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
    instance: Option<String>,
    fallback: Option<String>,
    pinned: bool,
    view: Option<ViewId>,
    revision: u64,
    viewport: Option<Viewport>,
    offered: Option<(String, u64)>,
    offer_order: u64,
}
struct Pending {
    require_confirmed_grant: bool,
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
    confirmed_instance: Option<(u64, String)>,
    manual: Option<Pending>,
    automatic: HashMap<ResourceKey, Pending>,
    proposals: Vec<Resource>,
    following_run: Option<String>,
    last_shown: u64,
    invalidated_through: u64,
    last_seq: Option<u64>,
    active: Option<Resource>,
    directory: Option<ViewId>,
    saved: HashMap<LocalKey, Saved>,
    dismissed: HashMap<(String, String, String, String), String>,
}

impl WorkbenchModel {
    pub fn pinned(&self) -> bool {
        self.scope
            .as_ref()
            .zip(self.active.as_ref())
            .and_then(|(s, a)| self.saved.get(&s.local(&a.key)))
            .is_some_and(|entry| entry.pinned)
    }

    pub fn proposals(&self) -> &[Resource] {
        &self.proposals
    }

    fn unpin(&mut self, scope: &Scope) {
        for (k, v) in &mut self.saved {
            if scope.owns(k) {
                v.pinned = false;
            }
        }
    }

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
            | InvalidateOffers { scope }
            | Interact { scope }
            | Pin { scope, .. }
            | Follow { scope }
            | Dismiss { scope }
            | Invalidate { scope }
            | RevokeResource { scope, .. }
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
                self.confirmed_instance = None;
                self.manual = None;
                self.automatic.clear();
                if [&scope.endpoint, &scope.subject, &scope.connection]
                    .iter()
                    .any(|s| s.trim().is_empty())
                    || if library {
                        !scope.session.is_empty() || scope.run.is_some()
                    } else {
                        scope.session.trim().is_empty()
                    }
                {
                    self.proposals.clear();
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
                if !retain || self.scope.as_ref().is_none_or(|old| old.run != scope.run) {
                    self.last_seq = None;
                }
                // A hidden editor can also lose its grant while another view is active.
                let enabled = |id| {
                    workspace
                        .iter()
                        .any(|v| v.id == id && v.status == PanelTabStatus::Enabled)
                };
                self.saved
                    .retain(|k, saved| !scope.owns(k) || saved.view.is_none_or(enabled));
                self.proposals.retain(|r| retain && enabled(r.view));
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
            InvalidateOffers { .. } => {
                self.invalidated_through = self.next_request;
                self.proposals.clear();
                keep()
            }
            Interact { .. } => {
                self.following_run = None;
                keep()
            }
            Pin { value, .. } => {
                if let Some(active) = &self.active {
                    self.saved
                        .entry(scope.local(&active.key))
                        .or_default()
                        .pinned = value;
                }
                keep()
            }
            Follow { .. } => {
                self.unpin(scope);
                self.following_run = scope.run.clone();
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
                self.automatic.clear();
                self.active = None;
                if view.is_some() {
                    self.unpin(scope);
                }
                self.directory = view;
                view.map_or(Close, |view| ShowDirectory { view })
            }
            RevokeResource {
                ref key,
                ref instance,
                ..
            } => {
                if !self.active.as_ref().is_some_and(|r| r.key == *key) {
                    return keep();
                }
                if instance.is_some()
                    && self
                        .active
                        .as_ref()
                        .is_some_and(|r| r.instance != *instance)
                {
                    self.confirmed_instance = None;
                    self.manual = None;
                    self.retire_instance(scope, self.next_request);
                    return Close;
                }
                self.saved.remove(&scope.local(key));
                self.manual.take_if(|p| p.key == *key);
                self.automatic.remove(key);
                self.proposals.retain(|r| r.key != *key);
                self.active = None;
                Close
            }
            Revoke { .. } | Invalidate { .. } | Dismiss { .. } => {
                self.manual = None;
                self.automatic.clear();
                self.active = None;
                self.directory = None;
                self.proposals.clear();
                if matches!(event, Dismiss { .. }) {
                    if let Some(run) = &scope.run {
                        self.dismissed.insert(scope.room(), run.clone());
                    }
                } else {
                    if matches!(event, Revoke { .. }) {
                        self.dismissed.remove(&scope.room());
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
            Offer { ref key, seq, .. } => {
                if seq.is_some_and(|n| n >= 1 << 53 || self.last_seq.is_some_and(|last| n <= last))
                {
                    return keep();
                }
                let result = self.begin(scope, key, true, None);
                if seq.is_some() && matches!(result, Keep { request: Some(_) }) {
                    self.last_seq = seq;
                }
                result
            }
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
                || (self.dismissed.get(&scope.room()) == scope.run.as_ref()
                    && !self.active.as_ref().is_some_and(|a| a.key == *key)))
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
            require_confirmed_grant: false,
            id: self.next_request,
            key: key.clone(),
            preferred,
        };
        if automatic {
            self.automatic.insert(key.clone(), pending);
        } else {
            self.automatic.clear();
            self.manual = Some(pending);
        }
        Keep {
            request: Some(self.next_request),
        }
    }

    fn has_other_instance(&self, scope: &Scope, instance: &str) -> bool {
        self.saved
            .iter()
            .any(|(k, v)| scope.owns(k) && v.instance.as_deref().is_some_and(|id| id != instance))
    }

    fn retire_instance(&mut self, scope: &Scope, through: u64) {
        self.automatic.retain(|_, p| p.id > through);
        self.saved
            .retain(|k, v| !scope.owns(k) || v.instance.is_none());
        self.proposals.retain(|r| r.instance.is_none());
        if self.active.take_if(|r| r.instance.is_some()).is_some() {
            self.following_run = None;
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
        let (auto, preferred) = if self.automatic.get(key).is_some_and(|p| p.id == request) {
            self.automatic.remove(key);
            if request <= self.invalidated_through && !matches!(result, ReadResult::Denied) {
                return keep();
            }
            (true, None)
        } else if let Some(p) = self.manual.take_if(|p| p.id == request && p.key == *key) {
            if p.require_confirmed_grant
                && (!matches!(result, ReadResult::Granted { .. }) || activity.instance.is_none())
            {
                return keep();
            }
            (false, p.preferred)
        } else {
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
        // Navigation priority cannot authorize a reply from an older instance.
        if let (ReadResult::Granted { .. } | ReadResult::Replaced, Some(instance)) =
            (result, activity.instance.as_ref())
        {
            let newer = self
                .confirmed_instance
                .as_ref()
                .filter(|(id, _)| *id > request);
            if newer.is_some_and(|(_, current)| current != instance) {
                return keep();
            }
            if newer.is_none() {
                self.confirmed_instance = Some((request, instance.clone()));
            }
            if self.has_other_instance(scope, instance) {
                if let Some(p) = self.manual.as_mut().filter(|p| p.id <= request) {
                    p.require_confirmed_grant = true;
                }
                let close = self.active.as_ref().is_some_and(|r| {
                    r.instance.is_some()
                        && (auto || r.key == *key || matches!(result, ReadResult::Replaced))
                });
                self.retire_instance(scope, request);
                if close {
                    return Close;
                }
            }
        }
        let (revision, content) = match result {
            ReadResult::Replaced => {
                return Explain {
                    reason: "instance_changed",
                }
            }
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
                self.automatic.retain(|_, p| !same_resource(p));
                self.proposals.retain(|r| r.key != *key);
                if self.directory.is_some()
                    || self.active.as_ref().is_some_and(|a| a.key != *key)
                    || (auto && self.active.is_none())
                {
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
        let same = self.active.as_ref().is_some_and(|a| a.key == *key);
        let protected = self.active.as_ref().is_some_and(|a| {
            self.following_run != scope.run
                || self.pinned()
                || self
                    .saved
                    .get(&scope.local(&a.key))
                    .is_some_and(|v| v.viewport.as_ref().is_some_and(|p| p.draft.is_some()))
        });
        let entry = self.saved.entry(local.clone()).or_default();
        if entry.instance != activity.instance || entry.fallback != activity.fallback {
            *entry = Saved {
                instance: activity.instance.clone(),
                fallback: activity.fallback.clone(),
                ..Default::default()
            };
            self.proposals.retain(|r| r.key != *key);
            if same {
                self.active = None;
                return Close;
            }
        }
        // A manual application read can target history without lowering the offer floor.
        if revision < entry.revision && (auto || key.kind != ResourceKind::Application) {
            return keep();
        }
        let resource = Resource {
            key: key.clone(),
            instance: activity.instance.clone(),
            view,
            revision,
        };
        if auto {
            let Some(run) = scope.run.as_ref() else {
                return keep();
            };
            if activity.fullscreen || activity.team || activity.background {
                return match &activity.instance {
                    Some(instance) => RetainInstance {
                        instance: instance.clone(),
                    },
                    None => keep(),
                };
            }
            if entry
                .offered
                .as_ref()
                .is_some_and(|(r, v)| r == run && *v >= revision)
            {
                return keep();
            }
            entry.revision = revision;
            entry.offered = Some((run.clone(), revision));
            entry.view = Some(view);
            if !same
                && (activity.compact
                    || activity.editing
                    || activity.composing
                    || activity.dirty
                    || activity.opening
                    || self.manual.is_some()
                    || self.directory.is_some()
                    || protected
                    || request < self.last_shown)
            {
                entry.offer_order = request;
                self.proposals.retain(|r| r.key != *key);
                let index = self
                    .proposals
                    .partition_point(|r| self.saved[&scope.local(&r.key)].offer_order < request);
                self.proposals.insert(index, resource.clone());
                return Hint { resource };
            }
            if self.following_run.is_some() || !same {
                self.following_run = scope.run.clone();
            }
        } else {
            self.following_run = None;
            if self.active.is_some() && !same {
                self.unpin(scope);
            }
        }
        self.proposals.retain(|r| r.key != *key);
        self.last_shown = request;
        let entry = self.saved.entry(local).or_default();
        entry.revision = entry.revision.max(revision);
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
    #[test]
    fn workspace_pin_survives_reconnect_not_revoke() {
        let mut m = WorkbenchModel::default();
        let mut s = scope("a", "r", 1);
        let (a, b) = (key(&s, "a"), key(&s, "b"));
        activate(&mut m, &s);
        read(&mut m, &s, &a, true, 1);
        m.reduce(Pin {
            scope: s.clone(),
            value: true,
        });
        assert!(matches!(read(&mut m, &s, &b, true, 2), Hint { .. }));
        assert_eq!(m.active.as_ref().map(|r| &r.key), Some(&a));
        m.reduce(Invalidate { scope: s.clone() });
        assert!(!m.pinned());
        s.generation += 1;
        activate(&mut m, &s);
        read(&mut m, &s, &a, false, 1);
        assert!(m.pinned());
        m.reduce(Revoke { scope: s.clone() });
        s.generation += 1;
        activate(&mut m, &s);
        read(&mut m, &s, &a, false, 1);
        assert!(!m.pinned());
    }

    #[test]
    fn workspace_ime_and_compact_never_steal() {
        let s = scope("a", "r", 1);
        for activity in [
            Activity {
                composing: true,
                ..Default::default()
            },
            Activity {
                compact: true,
                ..Default::default()
            },
            Activity {
                dirty: true,
                ..Default::default()
            },
        ] {
            let mut m = WorkbenchModel::default();
            activate(&mut m, &s);
            let a = key(&s, "a");
            let id = begin(&mut m, &s, &a, true);
            assert!(matches!(
                m.reduce(reply(&s, &a, id, 1, activity)),
                Hint { .. }
            ));
            assert!(m.active.is_none());
        }
    }

    #[test]
    fn workspace_manual_beats_pending() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        let (a, b) = (key(&s, "a"), key(&s, "b"));
        activate(&mut m, &s);
        let id = begin(&mut m, &s, &a, true);
        read(&mut m, &s, &b, false, 2);
        assert_eq!(m.reduce(reply(&s, &a, id, 1, Activity::default())), keep());
        assert_eq!(m.active.unwrap().key, b);
    }

    #[test]
    fn workspace_offer_priority() {
        for (case, want) in [
            ("stage", "show"),
            ("another run", "hint"),
            ("reading", "hint"),
            ("manual", "hint"),
            ("follow", "show"),
            ("team", "keep"),
            ("background", "keep"),
            ("fullscreen", "keep"),
            ("compact", "hint"),
            ("replay", "keep"),
            ("dismiss", "keep"),
            ("reopen", "show"),
            ("idle", "keep"),
            ("revoke", "keep"),
        ] {
            let mut m = WorkbenchModel::default();
            let mut s = scope("a", "r", 1);
            let (a, b) = (key(&s, "a"), key(&s, "b"));
            activate(&mut m, &s);
            read(&mut m, &s, &a, case != "manual", 1);
            if matches!(case, "reading" | "follow") {
                m.reduce(Interact { scope: s.clone() });
            }
            if case == "follow" {
                m.reduce(Follow { scope: s.clone() });
            }
            if matches!(case, "another run" | "idle") {
                s.run = (case != "idle").then(|| "next".into());
                s.generation += 1;
                activate(&mut m, &s);
            }
            if case == "revoke" {
                m.reduce(Revoke { scope: s.clone() });
            }
            if matches!(case, "dismiss" | "reopen") {
                m.reduce(Dismiss { scope: s.clone() });
            }
            if case == "reopen" {
                read(&mut m, &s, &a, false, 1);
            }
            let k = if matches!(case, "reopen" | "replay") {
                &a
            } else {
                &b
            };
            let mut outcome = m.reduce(Offer {
                seq: None,
                scope: s.clone(),
                key: k.clone(),
            });
            if let Keep { request: Some(id) } = outcome {
                outcome = m.reduce(reply(
                    &s,
                    k,
                    id,
                    if case == "replay" { 1 } else { 2 },
                    Activity {
                        team: case == "team",
                        background: case == "background",
                        fullscreen: case == "fullscreen",
                        compact: case == "compact",
                        ..Default::default()
                    },
                ));
            }
            assert_eq!(json!(outcome)["effect"], want, "{case}");
        }
    }

    #[test]
    fn workspace_stale_transport_cancels_grants_but_keeps_denials() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let (a, b) = (key(&s, "a"), key(&s, "b"));
        read(&mut m, &s, &a, true, 1);
        let old = begin(&mut m, &s, &a, true);
        let next = begin(&mut m, &s, &b, true);
        m.reduce(InvalidateOffers { scope: s.clone() });
        assert_eq!(
            m.reduce(reply(&s, &b, next, 1, Activity::default())),
            keep()
        );
        assert_eq!(
            m.reduce(Resolve {
                scope: s,
                key: a,
                request: old,
                result: ReadResult::Denied,
                activity: Activity::default()
            }),
            Close
        );
    }

    #[test]
    fn workspace_confirmed_replacement_closes_immediately_and_newer_grant_can_open() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let (a, b, c) = (key(&s, "a"), key(&s, "b"), key(&s, "c"));
        let instance = |id: &str| Activity {
            instance: Some(id.into()),
            ..Default::default()
        };
        let open = begin(&mut m, &s, &a, false);
        m.reduce(reply(&s, &a, open, 1, instance("two")));
        let late = begin(&mut m, &s, &b, true);
        let newer = begin(&mut m, &s, &c, true);
        assert_eq!(m.reduce(reply(&s, &b, late, 2, instance("one"))), Close);
        assert!(m.active.is_none());
        assert!(!m.saved.contains_key(&s.local(&a)));
        assert!(matches!(
            m.reduce(reply(&s, &c, newer, 1, instance("two"))),
            Show { .. }
        ));
        assert_eq!(m.active.as_ref().unwrap().key, c);
        assert!(m.automatic.is_empty());
    }

    #[test]
    fn workspace_late_or_failed_reads_do_not_retire_the_current_instance() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let (a, b, c) = (key(&s, "a"), key(&s, "b"), key(&s, "c"));
        let instance = |id: &str| Activity {
            instance: Some(id.into()),
            ..Default::default()
        };
        let open = begin(&mut m, &s, &a, false);
        m.reduce(reply(&s, &a, open, 1, instance("two")));
        let late = begin(&mut m, &s, &b, true);
        let newer = begin(&mut m, &s, &c, true);
        assert!(matches!(
            m.reduce(reply(&s, &c, newer, 1, instance("two"))),
            Hint { .. }
        ));
        assert_eq!(m.reduce(reply(&s, &b, late, 2, instance("one"))), keep());
        let failed = begin(&mut m, &s, &b, false);
        m.reduce(Resolve {
            scope: s.clone(),
            key: b.clone(),
            request: failed,
            result: ReadResult::Failed,
            activity: instance("one"),
        });
        let local = begin(&mut m, &s, &b, true);
        let fallback = Activity {
            fallback: Some("one".into()),
            ..Default::default()
        };
        assert!(matches!(
            m.reduce(reply(&s, &b, local, 1, fallback)),
            Hint { .. }
        ));
        assert_eq!(m.active.unwrap().key, a);
        assert_eq!(m.proposals.len(), 2);
    }

    #[test]
    fn workspace_intermediate_grant_survives_unconfirmed_newer_offer() {
        for result in [ReadResult::Failed, ReadResult::Denied] {
            for manual_first in [false, true] {
                for changed in [false, true] {
                    let mut m = WorkbenchModel::default();
                    let s = scope("a", "r", 1);
                    activate(&mut m, &s);
                    let (a, b, c, d) = (key(&s, "a"), key(&s, "b"), key(&s, "c"), key(&s, "d"));
                    let instance = |id: &str| Activity {
                        instance: Some(id.into()),
                        ..Default::default()
                    };
                    let seed = begin(&mut m, &s, &d, false);
                    m.reduce(reply(&s, &d, seed, 1, instance("one")));
                    let manual = begin(&mut m, &s, &a, false);
                    let offer = begin(&mut m, &s, &b, true);
                    let next = begin(&mut m, &s, &c, true);
                    let id = if changed { "two" } else { "one" };
                    let change = m.reduce(reply(&s, &b, offer, 1, instance(id)));
                    if changed {
                        assert_eq!(change, Close);
                        assert!(m.active.is_none());
                        assert!(m.saved.is_empty());
                        assert!(m.proposals.is_empty());
                    } else {
                        assert_eq!(m.active.as_ref().unwrap().key, d);
                    }
                    let open = || reply(&s, &a, manual, 1, instance("one"));
                    if manual_first {
                        assert_eq!(matches!(m.reduce(open()), Show { .. }), !changed);
                    }
                    let effect = m.reduce(Resolve {
                        scope: s.clone(),
                        key: c,
                        request: next,
                        result: result.clone(),
                        activity: Activity::default(),
                    });
                    if changed {
                        assert_eq!(
                            effect,
                            match result {
                                ReadResult::Denied => Explain {
                                    reason: "access_denied"
                                },
                                _ => Explain {
                                    reason: "read_failed"
                                },
                            }
                        );
                        assert!(!m.saved.contains_key(&s.local(&d)));
                        assert!(m.active.is_none());
                    }
                    if !manual_first {
                        assert_eq!(matches!(m.reduce(open()), Show { .. }), !changed);
                    }
                    assert_eq!(m.active.as_ref().map(|r| &r.key), (!changed).then_some(&a));
                }
            }
        }
    }

    #[test]
    fn workspace_denial_during_replacement_still_cancels_matching_navigation() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let (a, b, d) = (key(&s, "a"), key(&s, "b"), key(&s, "d"));
        let instance = |id: &str| Activity {
            instance: Some(id.into()),
            ..Default::default()
        };
        let seed = begin(&mut m, &s, &d, false);
        m.reduce(reply(&s, &d, seed, 1, instance("one")));
        let manual = begin(&mut m, &s, &a, false);
        let offer = begin(&mut m, &s, &b, true);
        let next = begin(&mut m, &s, &a, true);
        m.reduce(reply(&s, &b, offer, 1, instance("two")));
        m.reduce(Resolve {
            scope: s.clone(),
            key: a.clone(),
            request: next,
            result: ReadResult::Denied,
            activity: Activity::default(),
        });
        assert_eq!(m.reduce(reply(&s, &a, manual, 1, instance("two"))), keep());
    }

    #[test]
    fn workspace_manual_and_offer_confirm_instances_in_request_order() {
        for seed in [None, Some("one"), Some("previous")] {
            for same in [false, true] {
                for manual_first in [false, true] {
                    let mut m = WorkbenchModel::default();
                    let s = scope("a", "r", 1);
                    activate(&mut m, &s);
                    let (a, b, c) = (key(&s, "a"), key(&s, "b"), key(&s, "c"));
                    let instance = |id: &str| Activity {
                        instance: Some(id.into()),
                        ..Default::default()
                    };
                    if let Some(seed) = seed {
                        let old = begin(&mut m, &s, &c, false);
                        m.reduce(reply(&s, &c, old, 1, instance(seed)));
                    }
                    let manual = begin(&mut m, &s, &a, false);
                    let offer = begin(&mut m, &s, &b, true);
                    let open = || reply(&s, &a, manual, 1, instance("one"));
                    let change =
                        reply(&s, &b, offer, 1, instance(if same { "one" } else { "two" }));
                    if manual_first {
                        assert!(matches!(m.reduce(open()), Show { .. }));
                    }
                    m.reduce(change);
                    if !manual_first {
                        assert_eq!(matches!(m.reduce(open()), Show { .. }), same);
                    }
                    assert_eq!(m.active.as_ref().map(|r| &r.key), same.then_some(&a));
                    if seed.is_none() && !manual_first {
                        assert_eq!(m.proposals[0].key, b);
                    }
                }
            }
        }
    }

    #[test]
    fn workspace_suppressed_replacement_retires_positions_without_opening() {
        for mut activity in [
            Activity {
                background: true,
                ..Default::default()
            },
            Activity {
                team: true,
                ..Default::default()
            },
            Activity {
                fullscreen: true,
                ..Default::default()
            },
        ] {
            let mut m = WorkbenchModel::default();
            let s = scope("a", "r", 1);
            activate(&mut m, &s);
            let (a, b) = (key(&s, "a"), key(&s, "b"));
            let old = Activity {
                instance: Some("one".into()),
                ..Default::default()
            };
            let initial = begin(&mut m, &s, &a, false);
            m.reduce(reply(&s, &a, initial, 1, old.clone()));
            m.reduce(Directory {
                scope: s.clone(),
                view: None,
            });
            let manual = begin(&mut m, &s, &a, false);
            let offer = begin(&mut m, &s, &b, true);
            activity.instance = Some("two".into());
            assert_eq!(
                m.reduce(reply(&s, &b, offer, 1, activity)),
                RetainInstance {
                    instance: "two".into()
                }
            );
            assert_eq!(m.reduce(reply(&s, &a, manual, 1, old)), keep());
            assert!(!m.saved.contains_key(&s.local(&a)));
            assert!(m.active.is_none() && m.proposals.is_empty());
        }
    }

    #[test]
    fn workspace_failed_or_unmatched_offer_does_not_supersede_manual_read() {
        for failed in [true, false] {
            let mut m = WorkbenchModel::default();
            let s = scope("a", "r", 1);
            activate(&mut m, &s);
            let (a, b) = (key(&s, "a"), key(&s, "b"));
            let manual = begin(&mut m, &s, &a, false);
            let offer = begin(&mut m, &s, &b, true);
            let instance = |id: &str| Activity {
                instance: Some(id.into()),
                ..Default::default()
            };
            m.reduce(reply(&s, &a, offer, 1, instance("two")));
            if failed {
                m.reduce(Resolve {
                    scope: s.clone(),
                    key: b,
                    request: offer,
                    result: ReadResult::Failed,
                    activity: instance("two"),
                });
            } else {
                m.reduce(reply(
                    &s,
                    &b,
                    offer,
                    1,
                    Activity {
                        fallback: Some("two".into()),
                        ..Default::default()
                    },
                ));
            }
            assert!(matches!(
                m.reduce(reply(&s, &a, manual, 1, instance("one"))),
                Show { .. }
            ));
        }
    }

    #[test]
    fn workspace_replacement_cancels_older_denials_but_preserves_newer_offers() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let (a, b, c) = (key(&s, "a"), key(&s, "b"), key(&s, "c"));
        let instance = |id: &str| Activity {
            instance: Some(id.into()),
            ..Default::default()
        };
        let old = begin(&mut m, &s, &a, false);
        m.reduce(reply(&s, &a, old, 1, instance("one")));
        let manual = begin(&mut m, &s, &b, false);
        let offer = begin(&mut m, &s, &c, true);
        assert!(matches!(
            m.reduce(reply(&s, &b, manual, 1, instance("two"))),
            Show { .. }
        ));
        assert!(matches!(
            m.reduce(reply(&s, &c, offer, 1, instance("two"))),
            Hint { .. }
        ));
        let late = begin(&mut m, &s, &a, false);
        let replacement = begin(&mut m, &s, &a, true);
        assert_eq!(
            m.reduce(reply(&s, &a, replacement, 1, instance("three"))),
            Close
        );
        assert_eq!(
            m.reduce(Resolve {
                scope: s,
                key: a,
                request: late,
                result: ReadResult::Denied,
                activity: Activity::default()
            }),
            keep()
        );
    }

    #[test]
    fn workspace_replacement_retires_editor_proposals_saved_and_pending() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let (a, b, c) = (key(&s, "a"), key(&s, "b"), key(&s, "c"));
        let instance = |id: &str| Activity {
            instance: Some(id.into()),
            ..Default::default()
        };
        let open = begin(&mut m, &s, &a, false);
        m.reduce(reply(&s, &a, open, 1, instance("one")));
        let offer = begin(&mut m, &s, &b, true);
        assert!(matches!(
            m.reduce(reply(&s, &b, offer, 1, instance("one"))),
            Hint { .. }
        ));
        let pending = begin(&mut m, &s, &c, true);
        let refresh = begin(&mut m, &s, &a, true);
        let next = begin(&mut m, &s, &b, true);
        assert_eq!(m.reduce(reply(&s, &b, next, 2, instance("two"))), Close);
        assert!(m.active.is_none() && m.proposals.is_empty() && m.saved.is_empty());
        assert!(m.automatic.is_empty());
        assert_eq!(m.reduce(reply(&s, &a, refresh, 2, instance("one"))), keep());
        assert_eq!(m.reduce(reply(&s, &c, pending, 1, instance("one"))), keep());
    }

    #[test]
    fn workspace_proposals_keep_request_order_after_reverse_completion() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let (a, b, c) = (key(&s, "a"), key(&s, "b"), key(&s, "c"));
        read(&mut m, &s, &a, true, 1);
        m.reduce(Pin {
            scope: s.clone(),
            value: true,
        });
        let earlier = begin(&mut m, &s, &b, true);
        let latest = begin(&mut m, &s, &c, true);
        for (k, request) in [(&c, latest), (&b, earlier)] {
            assert!(matches!(
                m.reduce(reply(&s, k, request, 1, Activity::default())),
                Hint { .. }
            ));
        }
        assert_eq!(m.proposals().last().unwrap().key, c);
        assert_eq!(m.proposals().len() - 1, 1);
    }

    #[test]
    fn workspace_proposals_merge_by_key() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        read(&mut m, &s, &key(&s, "a"), false, 1);
        for (id, v) in [("b", 1), ("c", 2), ("b", 3)] {
            read(&mut m, &s, &key(&s, id), true, v);
        }
        assert_eq!(
            m.proposals()
                .iter()
                .map(|r| (&*r.key.id, r.revision))
                .collect::<Vec<_>>(),
            [("c", 2), ("b", 3)]
        );
        m.reduce(InvalidateOffers { scope: s });
        assert!(m.proposals().is_empty());
    }

    #[test]
    fn workspace_offer_requires_fresh_sequence_and_authorized_scope() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let k = key(&s, "canvas");
        let offer = |seq| {
            json!({
                "type":"offer", "key":k, "seq":seq,
                "scope": {"endpoint":s.endpoint, "subject":s.subject, "connection":s.connection,
                    "project":s.project, "project_generation":s.project_generation,
                    "session":s.session, "run":s.run, "generation":s.generation}
            })
        };
        for seq in [json!(-1), json!(3.5), json!("NaN")] {
            assert!(serde_json::from_value::<WorkspaceEvent>(offer(seq)).is_err());
        }
        for (seq, accepted) in [
            (2_u64, true),
            (1, false),
            (2, false),
            (1 << 53, false),
            (3, true),
        ] {
            let event = serde_json::from_value(offer(json!(seq))).unwrap();
            assert_eq!(
                matches!(m.reduce(event), Keep { request: Some(_) }),
                accepted
            );
        }
        for id in ["", " "] {
            assert!(matches!(
                m.reduce(Offer {
                    scope: s.clone(),
                    key: key(&s, id),
                    seq: None
                }),
                Explain { .. }
            ));
        }
    }

    #[test]
    fn workspace_dirty_cancel() {
        let mut m = WorkbenchModel::default();
        let s = scope("a", "r", 1);
        activate(&mut m, &s);
        let a = key(&s, "a");
        read(&mut m, &s, &a, true, 1);
        m.reduce(Save {
            scope: s.clone(),
            key: a.clone(),
            revision: 1,
            viewport: json!({"draft":"mine","selection":"1..3","scroll":0,"zoom":1}),
        });
        assert!(matches!(
            read(&mut m, &s, &key(&s, "b"), true, 2),
            Hint { .. }
        ));
        assert!(matches!(
            m.reduce(Save {
                scope: s.clone(),
                key: a.clone(),
                revision: 1,
                viewport: json!({"draft":"changed", "scroll":0,"zoom":0})
            }),
            Explain {
                reason: "invalid_viewport"
            }
        ));
        m.reduce(Interact { scope: s.clone() });
        assert_eq!(m.active.unwrap().key, a);
        let v = m.saved[&s.local(&a)].viewport.as_ref().unwrap();
        assert_eq!(v.selection.as_deref(), Some("1..3"));
        assert_eq!(v.draft.as_deref(), Some("mine"));
    }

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
                seq: None,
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
    fn application_requires_enabled_catalog_even_with_preferred_matching_impostor() {
        let mut views = catalog();
        views[1].document_kind = ResourceKind::Application;
        let choose = |views: &[View]| {
            select(
                views,
                ResourceKind::Application,
                Some("canvas"),
                Some(ViewId::Canvas),
            )
        };
        assert_eq!(choose(&views), None);
        views.push(View {
            id: ViewId::Catalog,
            status: PanelTabStatus::Disabled,
            document_kind: ResourceKind::Surface,
            accepts: vec!["surface".into()],
        });
        assert_eq!(choose(&views), None);
        views.last_mut().unwrap().status = PanelTabStatus::Enabled;
        assert_eq!(choose(&views), Some(ViewId::Catalog));
    }

    #[test]
    fn application_manual_history_preserves_offer_floor_and_grant_lifetime() {
        let mut m = WorkbenchModel::default();
        let s = scope("s", "run", 1);
        let k = ResourceKey {
            kind: ResourceKind::Application,
            ..key(&s, "app")
        };
        let mut workspace = catalog();
        workspace.push(View {
            id: ViewId::Catalog,
            status: PanelTabStatus::Enabled,
            document_kind: ResourceKind::Surface,
            accepts: vec!["surface".into()],
        });
        m.reduce(Switch {
            scope: s.clone(),
            workspace: workspace.clone(),
        });
        let grant = |request, revision, instance: &str| {
            reply(
                &s,
                &k,
                request,
                revision,
                Activity {
                    instance: Some(instance.into()),
                    ..Default::default()
                },
            )
        };
        for revision in [3, 1] {
            let request = begin(&mut m, &s, &k, false);
            let Show { resource, .. } = m.reduce(grant(request, revision, "a")) else {
                panic!("expected summary")
            };
            assert_eq!(
                (resource.view, resource.revision, resource.key),
                (ViewId::Catalog, revision, k.clone())
            );
        }
        let request = begin(&mut m, &s, &k, true);
        assert_eq!(m.reduce(grant(request, 2, "a")), keep());
        let stale = begin(&mut m, &s, &k, false);
        let request = begin(&mut m, &s, &k, false);
        assert_eq!(m.reduce(grant(request, 1, "b")), Close);
        assert_eq!(m.reduce(grant(stale, 1, "a")), keep());
        let late = begin(&mut m, &s, &k, false);
        m.reduce(Switch {
            scope: scope("s", "run", 2),
            workspace,
        });
        assert_eq!(m.reduce(grant(late, 3, "a")), keep());
        let next = scope("s", "run", 2);
        let pending = begin(&mut m, &next, &k, false);
        assert_eq!(
            m.reduce(Revoke {
                scope: next.clone()
            }),
            Close
        );
        assert_eq!(
            m.reduce(reply(&next, &k, pending, 1, Activity::default())),
            keep()
        );
        assert!(m.active.is_none());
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
                seq: None,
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
                seq: None,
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

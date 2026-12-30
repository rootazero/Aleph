//! Validate static catalog data. Resource existence and revisions are checked by Store.
use super::{
    composition::{source_kind, supports_catalog, validate_composition},
    Access, Action as Permission,
    WorkbenchError::{self, Invalid},
};
use aleph_protocol::workbench::{catalog::*, Body, Op, ResourceKey, Revision};
use std::collections::{HashMap, HashSet};

impl super::Store {
    pub fn review_action(
        &self,
        key: &ResourceKey,
        revision: Revision,
        button_id: &str,
        access: &Access,
    ) -> Result<ActionPreview, WorkbenchError> {
        access.authorize(Permission::Edit, key)?;
        let document = self.get(access, key)?;
        if document.revision != revision {
            return Err(WorkbenchError::Conflict {
                current: document.revision,
            });
        }
        let Body::Surface(surface) = document.body else {
            return Err(Invalid);
        };
        if surface.enabled_actions().next().is_none() {
            return Err(WorkbenchError::Denied);
        }
        let Some(Component::Button { action, .. }) =
            surface.components.iter().find(|c| c.id() == button_id)
        else {
            return Err(Invalid);
        };
        let (action, recipient, ids) = match action {
            Action::SaveInputs { fields } => (PreviewAction::SaveInputs, key.id.clone(), fields),
            Action::SendToChat { fields } => {
                (PreviewAction::SendToChat, access.session.clone(), fields)
            }
        };
        let fields = ids
            .iter()
            .filter_map(|id| {
                // An unselected design option has no value. An empty string is not an option.
                if !surface.inputs.contains_key(id) && surface.components.iter().any(|c| {
                    matches!(c, Component::DesignSelection { id: choice, .. } if choice == id)
                }) {
                    return None;
                }
                Some((
                    id.clone(),
                    surface.inputs.get(id).cloned().unwrap_or_default(),
                ))
            })
            .collect();
        Ok(ActionPreview {
            button_id: button_id.into(),
            revision,
            action,
            recipient,
            fields,
            subject: access.subject.clone(),
            project: access.project.clone(),
        })
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn plain(text: &str) -> bool {
    use pulldown_cmark::{Event, Parser, Tag};

    let compact = normalized(text);
    if compact.contains("<script") {
        return false;
    }
    // Check explicit link targets even when the scheme contains whitespace.
    // Bare data URLs need a comma in the URL itself, not later in a sentence.
    let script =
        |target: &str| target.starts_with("javascript:") || target.starts_with("vbscript:");
    if script(&compact) {
        return false;
    }
    // Resolve reference definitions and character entities before checking destinations.
    for event in Parser::new(text) {
        if let Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) = event {
            let target = normalized(&dest_url);
            if script(&target) || target.starts_with("data:") {
                return false;
            }
        }
    }
    // Also reject malformed inline targets that Markdown treats as literal text.
    for marker in ["](", "<", "href="] {
        for target in compact.split(marker).skip(1) {
            let target = target.trim_start_matches(['"', '\'']);
            if script(target) || target.starts_with("data:") {
                return false;
            }
        }
    }
    !text.split_whitespace().any(|word| {
        let word = word.to_ascii_lowercase();
        script(&word) || (word.starts_with("data:") && word.contains(','))
    })
}

pub fn validate_surface(surface: &Surface, access: &Access) -> Result<(), WorkbenchError> {
    validate_composition(surface)?;
    for reference in &surface.references {
        access.authorize(
            Permission::Read,
            &reference.key.resource().ok_or(WorkbenchError::Denied)?,
        )?;
    }
    Ok(())
}

pub(super) fn validate_structure(surface: &Surface) -> Result<(), WorkbenchError> {
    if !supports_catalog(surface.catalog_version)
        || surface.components.len() > MAX_COMPONENTS
        || surface.layout.len() != surface.components.len()
        || surface.references.len() > MAX_COMPONENTS
        || surface.inputs.len() > surface.components.len()
    {
        return Err(Invalid);
    }
    let mut sources = HashMap::new();
    for r in &surface.references {
        if !valid_id(&r.id)
            || sources.insert(&r.id, &r.key.kind).is_some()
            || r.revision.0 == 0
            || (surface.catalog_version == CATALOG_VERSION
                && !matches!(r.key.kind, SourceKind::Sheet | SourceKind::Simulation))
        {
            return Err(Invalid);
        }
    }
    let mut ids = HashSet::new();
    let mut fields = HashSet::new();
    for c in &surface.components {
        let id = c.id();
        if !valid_id(id) || !ids.insert(id) {
            return Err(Invalid);
        }
        match c {
            Component::Input { label, .. } => {
                if !plain(label) {
                    return Err(Invalid);
                }
                fields.insert(id);
            }
            Component::DesignSelection { options, .. } => {
                if options.is_empty()
                    || options.len() > MAX_COMPONENTS
                    || options.iter().any(|v| !valid_id(v))
                    || options.iter().collect::<HashSet<_>>().len() != options.len()
                    || surface.inputs.get(id).is_some_and(|v| !options.contains(v))
                {
                    return Err(Invalid);
                }
                fields.insert(id);
            }
            Component::Table { reference, .. } | Component::Chart { reference, .. } => {
                if !matches!(
                    sources.get(reference).copied(),
                    Some(SourceKind::Sheet | SourceKind::Simulation)
                ) {
                    return Err(Invalid);
                }
            }
            Component::Embed {
                reference, role, ..
            } => {
                if surface.catalog_version != COMPOSITION_VERSION
                    || sources.get(reference).copied() != Some(&source_kind(*role))
                {
                    return Err(Invalid);
                }
            }
            Component::Text { text, .. } => {
                if !plain(text) {
                    return Err(Invalid);
                }
            }
            Component::Button { label, .. } => {
                if !plain(label) {
                    return Err(Invalid);
                }
            }
        }
    }
    if surface
        .inputs
        .keys()
        .any(|id| !fields.contains(id.as_str()))
    {
        return Err(Invalid);
    }
    for c in &surface.components {
        if let Component::Button { action, .. } = c {
            let (Action::SaveInputs { fields: selected } | Action::SendToChat { fields: selected }) =
                action;
            let mut used = HashSet::new();
            if selected.is_empty()
                || selected.len() > fields.len()
                || selected
                    .iter()
                    .any(|id| !fields.contains(id.as_str()) || !used.insert(id))
            {
                return Err(Invalid);
            }
        }
    }
    let mut parents = HashMap::new();
    for node in &surface.layout {
        if !ids.contains(node.id.as_str())
            || parents.insert(&node.id, node.parent.as_ref()).is_some()
        {
            return Err(Invalid);
        }
    }
    // A bounded walk rejects both cycles and overly deep trees without recursion.
    for node in &surface.layout {
        let mut current = Some(&node.id);
        for _ in 0..MAX_DEPTH {
            let Some(id) = current else { break };
            current = *parents.get(id).ok_or(Invalid)?;
        }
        if current.is_some() {
            return Err(Invalid);
        }
    }
    Ok(())
}

pub(super) fn apply(
    surface: &mut Surface,
    ops: Vec<Op>,
    mut check_reference: impl FnMut(&Reference) -> Result<(), WorkbenchError>,
) -> Result<(), WorkbenchError> {
    validate_composition(surface)?;
    // Creation, appending and finishing require a fully authorized snapshot.
    // Independent edits never consume sources. A refresh checks only its own source.
    if ops.is_empty() {
        for reference in &surface.references {
            check_reference(reference)?;
        }
    }
    for op in ops {
        let require_all = matches!(op, Op::AppendComponents { .. } | Op::FinishSurface {});
        match op {
            Op::AppendComponents {
                components,
                layout,
                references,
            } if !surface.complete && !components.is_empty() => {
                surface.components.extend(components);
                surface.layout.extend(layout);
                surface.references.extend(references);
            }
            Op::FinishSurface {} if !surface.complete => surface.complete = true,
            Op::RefreshReference { id, revision } => {
                let reference = surface
                    .references
                    .iter_mut()
                    .find(|r| r.id == id)
                    .ok_or(Invalid)?;
                if revision.0 <= reference.revision.0 {
                    return Err(Invalid);
                }
                reference.revision = revision;
                check_reference(reference)?;
            }
            Op::SetInput { id, value } if surface.complete => {
                surface.inputs.insert(id, value);
            }
            Op::MoveComponent { id, parent, index }
                if surface.complete && index < surface.layout.len() =>
            {
                let old = surface
                    .layout
                    .iter()
                    .position(|node| node.id == id)
                    .ok_or(Invalid)?;
                surface.layout.remove(old);
                surface.layout.insert(index, Placement { id, parent });
            }
            _ => return Err(Invalid),
        }
        validate_composition(surface)?;
        if require_all {
            for reference in &surface.references {
                check_reference(reference)?;
            }
        }
    }
    if surface.references.iter().any(|r| r.available.is_some()) {
        return Err(Invalid);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::tests::{access, edit, setup};
    use aleph_protocol::workbench::{Body, Document, Edit, Op, Revision};
    use serde_json::json;

    fn draft() -> Document {
        serde_json::from_value(json!({
            "key":{"session":"session","kind":"surface","id":"s"},"revision":"0",
            "body":{
                "kind":"surface","catalog_version":1,"surface_kind":"form",
                "layout":[{"id":"name"},{"id":"send"}],
                "components":[
                    {"type":"input","id":"name","label":"Name"},
                    {"type":"button","id":"send","label":"Send","action":{"type":"send_to_chat","fields":["name"]}}
                ],
                "inputs":{},"references":[],"complete":false
            }
        })).unwrap()
    }
    fn surface(doc: &mut Document) -> &mut Surface {
        let Body::Surface(s) = &mut doc.body else {
            panic!()
        };
        s
    }
    #[test]
    fn review_action_checks_fields_revision_and_permissions() {
        let (_dir, mut store) = setup();
        let mut a = access();
        let mut doc = draft();
        surface(&mut doc).complete = true;
        surface(&mut doc)
            .inputs
            .insert("name".into(), "/approve".into());
        store.create(&a, doc.clone(), "first").unwrap();
        let review = |a: &Access, revision, button: &str| {
            store.review_action(&doc.key, Revision(revision), button, a)
        };
        let preview = review(&a, 1, "send").unwrap();
        assert_eq!(preview.recipient, "session");
        assert_eq!(preview.fields["name"], "/approve");
        assert!(review(&a, 0, "send").is_err());
        assert!(review(&a, 1, "name").is_err());
        a.actions.remove(&Permission::Edit);
        assert!(review(&a, 1, "send").is_err());
    }

    #[test]
    fn review_save_preserves_unselected_design_and_mixed_fields() {
        let (_dir, mut store) = setup();
        let a = access();
        let mut doc = draft();
        let s = surface(&mut doc);
        s.complete = true;
        s.inputs.insert("name".into(), "Ada".into());
        s.layout.push(Placement {
            id: "pick".into(),
            parent: None,
        });
        s.components.push(Component::DesignSelection {
            id: "pick".into(),
            options: vec!["A".into(), "B".into()],
        });
        let Component::Button { action, .. } = &mut s.components[1] else {
            panic!()
        };
        *action = Action::SaveInputs {
            fields: vec!["name".into(), "pick".into()],
        };
        store.create(&a, doc.clone(), "create").unwrap();
        let preview = store
            .review_action(&doc.key, Revision(1), "send", &a)
            .unwrap();
        assert!(!preview.fields.contains_key("pick"));
        let ops = preview
            .fields
            .into_iter()
            .map(|(id, value)| json!({"op":"set_input", "id":id,"value":value}))
            .collect::<Vec<_>>();
        store.apply(&a, patch(&doc, 1, "save", json!(ops))).unwrap();
        store
            .apply(
                &a,
                patch(
                    &doc,
                    2,
                    "select",
                    json!([{"op":"set_input","id":"pick","value":"B"}]),
                ),
            )
            .unwrap();
        let chosen = store
            .review_action(&doc.key, Revision(3), "send", &a)
            .unwrap();
        assert_eq!(chosen.fields["pick"], "B");
        assert_eq!(chosen.fields["name"], "Ada");
    }

    #[test]
    fn review_action_refuses_stale_sources() {
        let (_dir, store, doc) = changed_sources();
        assert!(store
            .review_action(&doc.key, Revision(1), "send", &access())
            .is_err());
    }

    #[test]
    fn composition_rejects_invalid_append() {
        assert_eq!((MAX_COMPONENTS, MAX_DEPTH), (256, 8));
        assert!(supports_catalog(1) && supports_catalog(2) && !supports_catalog(92));
        let (_dir, mut store) = setup();
        let a = access();
        let mut doc = draft();
        surface(&mut doc).catalog_version = 2;
        store.create(&a, doc.clone(), "create").unwrap();
        let before = store.get(&a, &doc.key).unwrap();
        let mut cyclic = surface(&mut doc).clone();
        cyclic.layout[0].parent = Some("send".into());
        cyclic.layout[1].parent = Some("name".into());
        assert!(validate_composition(&cyclic).is_err());
        for (id, placement, session) in [
            ("name", json!({"id":"name"}), "session"),
            ("x", json!({"id":"name"}), "session"),
            ("x", json!({"id":"x","parent":"missing"}), "session"),
            ("x", json!({"id":"x"}), "other"),
        ] {
            let edit = patch(
                &doc,
                1,
                "append",
                json!([
                    {"op":"append_components","components":[{"type":"embed","id":id,"reference":"r","role":"grid"}],"layout":[placement],
                     "references":[{"id":"r","key":{"kind":"sheet","session":session,"id":"sheet"},"revision":"1"}]},
                    {"op":"finish_surface"}
                ]),
            );
            assert!(store.apply(&a, edit).is_err());
            assert_eq!(store.receipt(&a, &doc.key, "append").unwrap(), None);
            let mut saved = store.get(&a, &doc.key).unwrap();
            assert_eq!(saved, before);
            assert_eq!(surface(&mut saved).enabled_actions().count(), 0);
        }

        for (nested, limit) in [(false, 256), (true, 8)] {
            let (_dir, mut store) = setup();
            let mut doc = draft();
            surface(&mut doc).catalog_version = 2;
            if nested {
                surface(&mut doc).layout[1].parent = Some("name".into());
            }
            store.create(&a, doc.clone(), "create").unwrap();
            let append = |range: std::ops::RangeInclusive<usize>| {
                let mut components = Vec::new();
                let mut layout = Vec::new();
                for n in range {
                    let id = n.to_string();
                    components.push(Component::Text {
                        id: id.clone(),
                        text: "safe".into(),
                    });
                    layout.push(Placement {
                        id,
                        parent: nested.then(|| {
                            if n == 3 {
                                "send".into()
                            } else {
                                (n - 1).to_string()
                            }
                        }),
                    });
                }
                json!({"op":"append_components","components":components,"layout":layout})
            };
            let at_limit = patch(&doc, 1, "limit", json!([append(3..=limit)]));
            let receipt = store.apply(&a, at_limit).unwrap();
            assert_eq!(receipt.revision, Revision(2));
            let mut saved = store.get(&a, &doc.key).unwrap();
            assert_eq!(saved.revision, Revision(2));
            assert_eq!(surface(&mut saved).components.len(), limit);
            assert_eq!(surface(&mut saved).enabled_actions().count(), 0);
            let overflow = patch(
                &doc,
                2,
                "overflow",
                json!([append(limit + 1..=limit + 1), {"op":"finish_surface"}]),
            );
            assert!(matches!(
                store.apply(&a, overflow),
                Err(WorkbenchError::Invalid)
            ));
            assert_eq!(store.receipt(&a, &doc.key, "overflow").unwrap(), None);
            assert_eq!(store.receipt(&a, &doc.key, "limit").unwrap(), Some(receipt));
            let mut after = store.get(&a, &doc.key).unwrap();
            assert_eq!(after, saved);
            assert_eq!(surface(&mut after).enabled_actions().count(), 0);
        }
    }

    #[test]
    fn composition_roles_require_their_exact_v2_sources() {
        use EmbedRole::*;
        let mut doc = dashboard();
        let s = surface(&mut doc);
        for (role, kind) in [
            (Grid, SourceKind::Sheet),
            (Trend, SourceKind::Sheet),
            (PriceChart, SourceKind::Simulation),
            (RiskTable, SourceKind::Simulation),
            (Paragraph, SourceKind::Document),
            (Design, SourceKind::DesignDraft),
            (Diagnostic, SourceKind::Evidence),
            (Diff, SourceKind::Evidence),
            (Verification, SourceKind::Evidence),
        ] {
            s.components[2] = Component::Embed {
                id: "sheet".into(),
                reference: "sheet".into(),
                role,
            };
            s.references[0].key.kind = kind.clone();
            s.catalog_version = 1;
            assert!(validate_composition(s).is_err());
            s.catalog_version = 2;
            assert!(validate_composition(s).is_ok());
            if matches!(kind, SourceKind::DesignDraft | SourceKind::Evidence) {
                assert!(validate_surface(s, &access()).is_err());
            }
            s.references[0].key.kind = if kind == SourceKind::Sheet {
                SourceKind::Document
            } else {
                SourceKind::Sheet
            };
            assert!(validate_composition(s).is_err());
        }
        s.components[2] = Component::Text {
            id: "sheet".into(),
            text: "ok".into(),
        };
        s.catalog_version = 1;
        s.references[0].key.kind = SourceKind::Document;
        assert!(validate_composition(s).is_err());
    }

    #[test]
    fn late_duplicate_never_enables() {
        let (_dir, mut store) = setup();
        let a = access();
        let mut doc = draft();
        store.create(&a, doc.clone(), "first").unwrap();
        doc.revision = Revision(1);
        let mut patch = Edit {
            key: doc.key.clone(),
            request_id: "last".into(),
            base_revision: Revision(1),
            ops: serde_json::from_value(json!([
                {"op":"append_components","components":[{"type":"text","id":"send","text":"oops"}],"layout":[{"id":"send"}]},
                {"op":"finish_surface"}
            ])).unwrap(),
        };
        assert!(store.apply(&a, patch.clone()).is_err());
        let mut saved = store.get(&a, &doc.key).unwrap();
        assert_eq!(saved, doc);
        let enabled_actions = surface(&mut saved).enabled_actions().count();
        assert_eq!(enabled_actions, 0);
        patch.ops.remove(0);
        let receipt = store.apply(&a, patch.clone()).unwrap();
        assert_eq!(receipt.revision, Revision(2));
        assert_eq!(store.receipt(&a, &doc.key, "last").unwrap(), Some(receipt));
        assert!(matches!(
            store.apply_commit(&a, patch).unwrap(),
            crate::workbench::Commit::Replay(_)
        ));
        assert_eq!(
            surface(&mut store.get(&a, &doc.key).unwrap())
                .enabled_actions()
                .count(),
            1
        );
    }
    #[test]
    fn workbench_catalog_versions_round_trip_without_changing_receipt_shape() {
        let (_dir, mut store) = setup();
        let a = access();
        for version in [1, 2] {
            let mut doc = draft();
            doc.key.id = format!("surface-{version}");
            surface(&mut doc).catalog_version = version;
            let receipt = store.create(&a, doc.clone(), "create").unwrap();
            assert_eq!(
                serde_json::to_value(&receipt)
                    .unwrap()
                    .as_object()
                    .unwrap()
                    .len(),
                3
            );
            assert_eq!(
                surface(&mut store.get(&a, &doc.key).unwrap()).catalog_version,
                version
            );
            assert_eq!(store.create(&a, doc, "create").unwrap(), receipt);
        }
    }

    #[test]
    fn workbench_catalog_visibility_covers_reads_writes_reviews_and_replays() {
        use crate::workbench::{CatalogAccess, Commit};
        let dir = tempfile::tempdir().unwrap();
        let open = |v1, v2| {
            super::super::Store::open(dir.path().join("workbench.db"))
                .unwrap()
                .with_catalog_access(CatalogAccess { v1, v2 })
        };
        let a = access();
        let mut modern = open(true, true);
        assert!(modern.list(&a).unwrap().is_empty());
        let mut doc = draft();
        surface(&mut doc).complete = true;
        surface(&mut doc).catalog_version = 2;
        let mut legacy = open(true, false);
        assert!(matches!(
            legacy.create(&a, doc.clone(), "new"),
            Err(WorkbenchError::Denied)
        ));
        let Commit::Written(written) = modern.create_commit(&a, doc.clone(), "new").unwrap() else {
            panic!()
        };
        assert_eq!(written.catalog_version, Some(2));
        assert_eq!(
            serde_json::to_value(&written).unwrap(),
            serde_json::to_value(&written.receipt).unwrap()
        );
        let op = patch(
            &doc,
            1,
            "edit",
            json!([{"op":"set_input","id":"name","value":"Ada"}]),
        );
        let Commit::Written(written) = modern.apply_commit(&a, op.clone()).unwrap() else {
            panic!()
        };
        assert_eq!(written.catalog_version, Some(2));
        assert_eq!(modern.list(&a).unwrap(), vec![doc.key.clone()]);
        assert_eq!(
            modern
                .review_action(&doc.key, Revision(2), "send", &a)
                .unwrap()
                .fields["name"],
            "Ada"
        );
        assert_eq!(
            modern.receipt(&a, &doc.key, "edit").unwrap(),
            Some(written.receipt)
        );
        for mut denied in [legacy, open(false, false), open(false, true)] {
            assert!(denied.list(&a).unwrap().is_empty());
            assert!(matches!(
                denied.get(&a, &doc.key),
                Err(WorkbenchError::Denied)
            ));
            assert!(matches!(
                denied.review_action(&doc.key, Revision(2), "send", &a),
                Err(WorkbenchError::Denied)
            ));
            assert!(matches!(
                denied.receipt(&a, &doc.key, "edit"),
                Err(WorkbenchError::Denied)
            ));
            assert!(matches!(
                denied.apply_commit(&a, op.clone()),
                Err(WorkbenchError::Denied)
            ));
            let mut replacement = doc.clone();
            surface(&mut replacement).catalog_version = 1;
            assert!(matches!(
                denied.create(&a, replacement, "new"),
                Err(WorkbenchError::Denied)
            ));
        }
        assert!(matches!(modern.apply_commit(&a, op), Ok(Commit::Replay(_))));
        assert_eq!(modern.get(&a, &doc.key).unwrap().revision, Revision(2));
    }

    #[test]
    fn unknown_version_recovers_readonly() {
        let (_dir, mut store) = setup();
        let a = access();
        let mut doc = draft();
        store.create(&a, doc.clone(), "first").unwrap();
        doc.revision = Revision(1);
        let mut v = serde_json::to_value(&doc).unwrap();
        v["body"] = json!({"kind":"surface","catalog_version":92,"future":[1,2]});
        let original_bytes = serde_json::to_string_pretty(&v).unwrap();
        store
            .db
            .execute(
                "UPDATE documents SET document=? WHERE resource=?",
                rusqlite::params![original_bytes, serde_json::to_string(&doc.key).unwrap()],
            )
            .unwrap();
        let Body::UnsupportedSurface {
            original_document: recovered_bytes,
            ..
        } = store.get(&a, &doc.key).unwrap().body
        else {
            panic!()
        };
        assert_eq!(recovered_bytes, original_bytes);
        assert!(store
            .apply(
                &a,
                Edit {
                    key: doc.key.clone(),
                    request_id: "finish".into(),
                    base_revision: Revision(1),
                    ops: vec![Op::FinishSurface {}]
                }
            )
            .is_err());
        assert_eq!(store.get(&a, &doc.key).unwrap().revision, Revision(1));
        let projected =
            store.with_catalog_access(crate::workbench::CatalogAccess { v1: true, v2: true });
        assert!(!projected.list(&a).unwrap().contains(&doc.key));
        assert!(matches!(
            projected.get(&a, &doc.key),
            Err(WorkbenchError::Denied)
        ));
        assert!(matches!(
            projected.receipt(&a, &doc.key, "first"),
            Err(WorkbenchError::Denied)
        ));
        projected.db.execute(
            "UPDATE documents SET document=json_set(document, '$.body.catalog_version', json('true')) WHERE resource=?",
            [serde_json::to_string(&doc.key).unwrap()],
        ).unwrap();
        assert!(!projected.list(&a).unwrap().contains(&doc.key));
    }
    #[test]
    fn invalid_reference_not_materialized() {
        let (_dir, mut store) = setup();
        let a = access();
        let mut doc = draft();
        let s = surface(&mut doc);
        s.kind = SurfaceKind::Dashboard;
        s.references = serde_json::from_value(json!([
            {"id":"src","key":{"session":"other","kind":"sheet","id":"sheet"},"revision":"1"}
        ]))
        .unwrap();
        s.components[0] =
            serde_json::from_value(json!({"type":"table","id":"name","reference":"src"})).unwrap();
        s.components.pop();
        s.layout.pop();
        let cross_session = store.create(&a, doc.clone(), "first");
        assert!(cross_session.is_err());
        surface(&mut doc).references[0].key.session = "session".into();
        store.apply(&a, edit("secret", 1, "private")).unwrap();
        assert!(store.create(&a, doc.clone(), "first").is_err());
        surface(&mut doc).references[0].revision = Revision(2);
        let mut other = access();
        other.subject = "stranger".into();
        assert!(store.create(&other, doc.clone(), "first").is_err());
        let mut denied = access();
        denied.actions.remove(&Permission::Read);
        assert!(store.create(&denied, doc.clone(), "first").is_err());
        surface(&mut doc).references[0].available = Some(true);
        assert!(store.create(&a, doc.clone(), "first").is_err());
        surface(&mut doc).references[0].available = None;
        store.create(&a, doc.clone(), "first").unwrap();
        let mut fresh = store.get(&a, &doc.key).unwrap();
        assert_eq!(surface(&mut fresh).references[0].available, Some(true));
        let stored: String = store
            .db
            .query_row(
                "SELECT document FROM documents WHERE resource=?",
                [serde_json::to_string(&doc.key).unwrap()],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!stored.contains("private") && !stored.contains("available"));
        store.apply(&a, edit("later", 2, "updated")).unwrap();
        let mut saved = store.get(&a, &doc.key).unwrap();
        assert!(!serde_json::to_string(&saved).unwrap().contains("private"));
        assert_eq!(surface(&mut saved).references[0].available, Some(false));
        assert!(store
            .apply(
                &a,
                Edit {
                    key: doc.key,
                    request_id: "finish".into(),
                    base_revision: Revision(1),
                    ops: vec![Op::FinishSurface {}]
                }
            )
            .is_err());
    }

    #[test]
    fn buttons_only_select_existing_fields_and_drafts_are_inert() {
        let a = access();
        let mut doc = draft();
        let s = surface(&mut doc);
        assert!(apply(
            s,
            vec![Op::SetInput {
                id: "name".into(),
                value: "early".into()
            }],
            |_| Ok(())
        )
        .is_err());
        s.components[0] = Component::DesignSelection {
            id: "name".into(),
            options: vec!["a".into(), "b".into()],
        };
        s.inputs.insert("name".into(), "a".into());
        assert!(validate_surface(s, &a).is_ok());
        s.inputs.insert("name".into(), "other".into());
        assert!(validate_surface(s, &a).is_err());
        s.inputs.clear();
        s.components[1] = Component::Button {
            id: "send".into(),
            label: "Save".into(),
            action: Action::SaveInputs {
                fields: vec!["send".into()],
            },
        };
        assert!(validate_surface(s, &a).is_err());
    }

    #[test]
    fn layout_component_limits_cycles_and_script_links() {
        let mut doc = draft();
        let s = surface(&mut doc);
        let a = access();
        s.components.clear();
        s.layout.clear();
        for n in 1..=257 {
            let id = n.to_string();
            s.components.push(Component::Text {
                id: id.clone(),
                text: "safe".into(),
            });
            s.layout.push(Placement {
                id,
                parent: (n > 1 && n <= 9).then(|| (n - 1).to_string()),
            });
            if matches!(n, 8 | 9 | 256 | 257) {
                assert_eq!(validate_surface(s, &a).is_ok(), matches!(n, 8 | 256), "{n}");
            }
            if n == 9 {
                s.layout[8].parent = None;
            }
        }
        s.components.pop();
        s.layout.pop();
        s.layout[0].parent = Some("2".into());
        assert!(validate_surface(s, &a).is_err());
        s.layout[0].parent = None;
        s.components[0] = Component::Text {
            id: "1".into(),
            text: "[bad](JaVa\nScript:alert(1))".into(),
        };
        assert!(validate_surface(s, &a).is_err());
    }
    #[test]
    fn append_finish_move_input_and_reopen() {
        let (dir, mut store) = setup();
        let a = access();
        let doc = draft();
        store.create(&a, doc.clone(), "first").unwrap();
        let change = Edit {
            key: doc.key.clone(),
            request_id: "batch".into(),
            base_revision: Revision(1),
            ops: serde_json::from_value(json!([
                {"op":"append_components","components":[{"type":"text","id":"new","text":"ok"}],"layout":[{"id":"new"}]},
                {"op":"finish_surface"},
                {"op":"set_input","id":"name","value":"Ada"},
                {"op":"move_component","id":"new","index":0}
            ])).unwrap(),
        };
        store.apply(&a, change.clone()).unwrap();
        drop(store);
        let mut store = crate::workbench::Store::open(dir.path().join("workbench.db")).unwrap();
        let mut saved = store.get(&a, &doc.key).unwrap();
        assert_eq!(surface(&mut saved).inputs["name"], "Ada");
        assert_eq!(surface(&mut saved).layout[0].id, "new");
        let mut stale = change.clone();
        stale.request_id = "stale".into();
        assert!(matches!(
            store.apply(&a, stale),
            Err(WorkbenchError::Conflict { .. })
        ));
        assert_eq!(store.apply(&a, change).unwrap().revision, Revision(2));
    }
    fn dashboard() -> Document {
        let mut doc = draft();
        let s = surface(&mut doc);
        s.kind = SurfaceKind::Dashboard;
        s.complete = true;
        for id in ["sheet", "other"] {
            s.references.push(Reference {
                id: id.into(),
                key: SourceKey {
                    session: "session".into(),
                    kind: SourceKind::Sheet,
                    id: id.into(),
                },
                revision: Revision(1),
                available: None,
            });
            s.components.push(Component::Chart {
                id: id.into(),
                reference: id.into(),
            });
            s.layout.push(Placement {
                id: id.into(),
                parent: None,
            });
        }
        doc
    }

    fn changed_sources() -> (tempfile::TempDir, crate::workbench::Store, Document) {
        let (dir, mut store) = setup();
        let a = access();
        let mut other = crate::workbench::tests::document();
        other.key.id = "other".into();
        store.create(&a, other, "second").unwrap();
        let doc = dashboard();
        store.create(&a, doc.clone(), "create").unwrap();
        for id in ["sheet", "other"] {
            let mut update = edit("change", 1, "private");
            update.key.id = id.into();
            store.apply(&a, update).unwrap();
        }
        (dir, store, doc)
    }

    fn patch(doc: &Document, base: u64, request: &str, ops: serde_json::Value) -> Edit {
        Edit {
            key: doc.key.clone(),
            base_revision: Revision(base),
            request_id: request.into(),
            ops: serde_json::from_value(ops).unwrap(),
        }
    }

    #[test]
    fn stale_sources_allow_independent_input_and_layout_without_read_grant() {
        let (dir, mut store, doc) = changed_sources();
        let mut writer = access();
        writer.actions.remove(&Permission::Read);
        let save = patch(
            &doc,
            1,
            "save",
            json!([
                {"op":"set_input","id":"name","value":"Ada"},
                {"op":"move_component","id":"send","index":0}
            ]),
        );
        store.apply(&writer, save.clone()).unwrap();
        drop(store);
        let mut store = crate::workbench::Store::open(dir.path().join("workbench.db")).unwrap();
        let mut saved = store.get(&access(), &doc.key).unwrap();
        assert_eq!(saved.revision, Revision(2));
        assert!(!serde_json::to_string(&saved).unwrap().contains("private"));
        let s = surface(&mut saved);
        assert_eq!(s.inputs["name"], "Ada");
        assert_eq!(s.layout[0].id, "send");
        assert!(s
            .references
            .iter()
            .all(|r| r.available == Some(false) && r.revision == Revision(1)));
        assert_eq!(s.enabled_actions().count(), 0);
        assert!(matches!(
            store.apply_commit(&writer, save).unwrap(),
            crate::workbench::Commit::Replay(_)
        ));
    }

    #[test]
    fn explicit_refresh_revalidates_each_source_and_replays_without_following() {
        let (dir, mut store, doc) = changed_sources();
        let a = access();
        let refresh = |base, request: &str, id: &str, revision: &str| {
            patch(
                &doc,
                base,
                request,
                json!([
                    {"op":"refresh_reference","id":id,"revision":revision}
                ]),
            )
        };
        let first = refresh(1, "refresh", "sheet", "2");
        let mut denied = access();
        denied.actions.remove(&Permission::Read);
        assert!(store.apply(&denied, first.clone()).is_err());
        for bad in [
            refresh(1, "missing", "missing", "2"),
            refresh(1, "stale", "sheet", "1"),
            refresh(1, "future", "sheet", "3"),
        ] {
            assert!(store.apply(&a, bad.clone()).is_err());
            assert!(store
                .receipt(&a, &doc.key, &bad.request_id)
                .unwrap()
                .is_none());
        }
        assert!(serde_json::from_value::<Op>(json!({"op":"refresh_reference","id":"sheet","revision":"2","key":{"session":"session","kind":"sheet","id":"other"}})).is_err());
        assert_eq!(
            store.apply(&a, first.clone()).unwrap().revision,
            Revision(2)
        );
        let mut half = store.get(&a, &doc.key).unwrap();
        let s = surface(&mut half);
        assert_eq!(s.references[0].available, Some(true));
        assert_eq!(s.references[1].available, Some(false));
        assert_eq!(s.enabled_actions().count(), 0);
        assert!(matches!(
            store.apply(&a, refresh(1, "second", "other", "2")),
            Err(WorkbenchError::Conflict { .. })
        ));
        assert!(matches!(
            store.apply(&a, refresh(2, "refresh", "other", "2")),
            Err(WorkbenchError::RequestMismatch)
        ));
        store.apply(&a, refresh(2, "second", "other", "2")).unwrap();
        drop(store);
        let mut store = crate::workbench::Store::open(dir.path().join("workbench.db")).unwrap();
        let mut restored = store.get(&a, &doc.key).unwrap();
        assert_eq!(surface(&mut restored).enabled_actions().count(), 1);
        store.apply(&a, edit("newer", 2, "secret")).unwrap();
        assert!(matches!(
            store.apply_commit(&a, first).unwrap(),
            crate::workbench::Commit::Replay(_)
        ));
        let mut saved = store.get(&a, &doc.key).unwrap();
        assert_eq!(saved.revision, Revision(3));
        assert_eq!(surface(&mut saved).references[0].revision, Revision(2));
        assert_eq!(surface(&mut saved).enabled_actions().count(), 0);
    }

    #[test]
    fn markdown_reference_targets_are_checked_after_resolution() {
        let mut doc = draft();
        let s = surface(&mut doc);
        s.layout.push(Placement {
            id: "summary".into(),
            parent: None,
        });
        for (destination, allowed) in [
            ("https://example.org/report", true),
            ("javascript:alert(1)", false),
            ("JaVaScRiPt:alert(1)", false),
            ("javascript&#58;alert(1)", false),
            ("vbscript:msgbox(1)", false),
            ("data:text/html,evil", false),
        ] {
            s.components.push(Component::Text {
                id: "summary".into(),
                text: format!("[查看报告][report]\n\n[report]:{destination}"),
            });
            assert_eq!(
                validate_surface(s, &access()).is_ok(),
                allowed,
                "{destination}"
            );
            s.components.pop();
        }
    }

    #[test]
    fn descriptive_text_is_not_a_script_link() {
        let mut doc = draft();
        let s = surface(&mut doc);
        let Component::Input { label, .. } = &mut s.components[0] else {
            panic!()
        };
        *label = "Data: 2026".into();
        s.components.push(Component::Text {
            id: "summary".into(),
            text: "Metadata: monthly report".into(),
        });
        s.layout.push(Placement {
            id: "summary".into(),
            parent: None,
        });
        validate_surface(s, &access()).unwrap();
        for caption in ["Data: 2026, 2027", "Summary (Data: 2026)"] {
            assert!(plain(caption));
        }
        for link in [
            "data:text/html,evil",
            "<a href='JaVaScript:alert(1)'>bad</a>",
            "[bad](JaVa\nScript:alert(1))",
            "<DaTa:text/html,evil>",
            "[bad](data: text/html,evil)",
            "javascript:alert(1)",
            "<script>alert(1)</script>",
        ] {
            s.components[2] = Component::Text {
                id: "summary".into(),
                text: link.into(),
            };
            assert!(validate_surface(s, &access()).is_err(), "{link}");
        }
    }
    #[test]
    fn draft_refresh_does_not_bypass_finish_or_create_checks() {
        let (_dir, mut store) = setup();
        let a = access();
        let mut doc = dashboard();
        let s = surface(&mut doc);
        s.complete = false;
        s.references.pop();
        s.components.pop();
        s.layout.pop();
        store.create(&a, doc.clone(), "create").unwrap();
        store
            .apply(&a, edit("change-source", 1, "private"))
            .unwrap();
        let mut copy = doc.clone();
        copy.key.id = "copy".into();
        assert!(store.create(&a, copy, "copy").is_err());
        let finish = patch(&doc, 1, "finish", json!([{"op":"finish_surface"}]));
        assert!(store.apply(&a, finish).is_err());
        let refresh = patch(
            &doc,
            1,
            "refresh",
            json!([{"op":"refresh_reference","id":"sheet","revision":"2"}]),
        );
        store.apply(&a, refresh).unwrap();
        let mut saved = store.get(&a, &doc.key).unwrap();
        assert_eq!(surface(&mut saved).enabled_actions().count(), 0);
        let finish = patch(&doc, 2, "finish", json!([{"op":"finish_surface"}]));
        store.apply(&a, finish).unwrap();
        let mut saved = store.get(&a, &doc.key).unwrap();
        assert_eq!(surface(&mut saved).enabled_actions().count(), 1);
    }
}

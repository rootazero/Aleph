//! Validate static catalog data. Resource existence and revisions are checked by Store.
use super::{
    Access, Action as Permission,
    WorkbenchError::{self, Invalid},
};
use aleph_protocol::workbench::{catalog::*, Op};
use std::collections::{HashMap, HashSet};

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn plain(text: &str) -> bool {
    let compact: String = text
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && !c.is_control())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    !["javascript:", "vbscript:", "data:", "<script"]
        .iter()
        .any(|token| compact.contains(token))
}

pub fn validate_surface(surface: &Surface, access: &Access) -> Result<(), WorkbenchError> {
    if surface.catalog_version != CATALOG_VERSION
        || surface.components.len() > MAX_COMPONENTS
        || surface.layout.len() != surface.components.len()
        || surface.references.len() > MAX_COMPONENTS
        || surface.inputs.len() > surface.components.len()
    {
        return Err(Invalid);
    }
    let mut sources = HashSet::new();
    for r in &surface.references {
        access.authorize(Permission::Read, &r.key.resource())?;
        if !valid_id(&r.id) || !sources.insert(&r.id) || r.revision.0 == 0 {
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
                if !sources.contains(reference) {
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
    access: &Access,
    ops: Vec<Op>,
) -> Result<(), WorkbenchError> {
    validate_surface(surface, access)?;
    for op in ops {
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
        validate_surface(surface, access)?;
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
            &a,
            vec![Op::SetInput {
                id: "name".into(),
                value: "early".into()
            }]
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
}

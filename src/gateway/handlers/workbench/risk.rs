use super::{Error, Value};
use crate::workbench::composition::{risk_window, RiskWindow};
use aleph_protocol::workbench::{
    catalog::{Component, EmbedRole, Surface, COMPOSITION_VERSION},
    trade::{Simulation, Units},
    ResourceKey, Revision,
};
use serde_json::json;

pub(super) struct Query {
    component: String,
    source_revision: Revision,
    window: RiskWindow,
}

impl Query {
    pub(super) fn parse(value: Value) -> Result<Self, Error> {
        #[derive(serde::Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum Wire {
            Risk {
                component: String,
                source_revision: Revision,
                symbol: String,
                start: String,
                end: String,
                quantity: Units,
            },
        }
        fn time(text: &str) -> Result<u64, Error> {
            if !text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::Invalid);
            }
            text.parse().map_err(|_| Error::Invalid)
        }
        if !value.is_object() {
            return Err(Error::Invalid);
        }
        let Wire::Risk {
            component,
            source_revision,
            symbol,
            start,
            end,
            quantity,
        } = serde_json::from_value(value).map_err(|_| Error::Invalid)?;
        let start = time(&start)?;
        let end = time(&end)?;
        if component.is_empty() || symbol.is_empty() || start > end || quantity.units() == 0 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            component,
            source_revision,
            window: RiskWindow {
                symbol,
                start,
                end,
                quantity,
            },
        })
    }

    pub(super) fn reference<'a>(&self, surface: &'a Surface) -> Result<&'a str, Error> {
        if surface.catalog_version != COMPOSITION_VERSION {
            return Err(Error::Denied);
        }
        let mut components = surface
            .components
            .iter()
            .filter(|c| c.id() == self.component);
        let (
            Some(Component::Embed {
                reference,
                role: EmbedRole::RiskTable,
                ..
            }),
            None,
        ) = (components.next(), components.next())
        else {
            return Err(Error::Invalid);
        };
        let mut sources = surface.references.iter().filter(|r| r.id == *reference);
        let (Some(source), None) = (sources.next(), sources.next()) else {
            return Err(Error::Invalid);
        };
        if source.available != Some(true) || source.revision != self.source_revision {
            return Err(Error::Denied);
        }
        Ok(reference)
    }

    pub(super) fn project(
        &self,
        reference: &str,
        key: &ResourceKey,
        sim: &Simulation,
    ) -> Result<Value, Error> {
        let result = risk_window(sim, &self.window)?;
        Ok(json!({
            "component": self.component, "reference": reference,
            "source_key": key, "source_revision": self.source_revision,
            "count": result.count, "downside": result.downside
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::workbench::CatalogAccess;

    fn request() -> Value {
        json!({"key":{"session":"s","kind":"surface","id":"dashboard"},"presentation":"editor",
            "query":{"component":"risk","kind":"risk","source_revision":"1","symbol":"A",
                "start":"9007199254740993","end":"18446744073709551615","quantity":"3"}})
    }

    #[test]
    fn composition_risk_requires_strict_editor_get() {
        let parse = |value| parse_panel("workbench.get", value, true, true);
        let input = request();
        assert!(parse(input.clone()).is_ok());
        assert!(parse_panel("workbench.get", input.clone(), true, false).is_err());
        assert!(parse_panel("workbench.list", input.clone(), true, true).is_err());
        for (field, value) in [
            ("simulation", json!({})),
            ("key", input["key"].clone()),
            ("kind", json!("trade")),
            ("source_revision", json!(1)),
            ("quantity", json!(3)),
            ("quantity", json!("-1")),
            ("quantity", json!("0")),
            ("start", json!(1)),
            ("start", json!("+1")),
            ("end", json!("18446744073709551616")),
            ("end", json!("1")),
        ] {
            let mut bad = input.clone();
            bad["query"][field] = value;
            assert!(parse(bad).is_err(), "{field}");
        }
        for (field, value) in [
            ("extra", json!(true)),
            ("key", json!(["s", "surface", "dashboard"])),
            ("presentation", json!("preview")),
            ("query", json!(null)),
            ("query", json!(["risk", "risk", "1", "A", "1", "2", "3"])),
        ] {
            let mut bad = input.clone();
            bad[field] = value;
            assert!(parse(bad).is_err(), "{field}");
        }
        let mut bad = input.clone();
        bad.as_object_mut().unwrap().remove("presentation");
        assert!(parse(bad).is_err());
        let mut bad = input;
        bad["key"]["kind"] = json!("simulation");
        assert!(parse(bad).is_err());
    }

    #[test]
    fn composition_risk_uses_only_the_authorized_current_reference() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let mut store = Store::open(&path)
            .unwrap()
            .with_catalog_access(CatalogAccess { v1: true, v2: true });
        let mut access = Access {
            subject: "owner".into(),
            session: "s".into(),
            project: None,
            actions: [Action::Read, Action::Edit, Action::Create].into(),
        };
        let input = request();
        let key: ResourceKey = serde_json::from_value(input["key"].clone()).unwrap();
        let sim = ResourceKey {
            kind: ResourceKind::Simulation,
            ..key.clone()
        };
        let other = ResourceKey {
            id: "risk".into(),
            ..sim.clone()
        };
        for (source, low) in [(&sim, 8), (&other, 1)] {
            let csv = format!(
                "symbol,timestamp,open,high,low,close,volume\n\
                A,9007199254740993,10,11,{low},10,5\n\
                A,9007199254740994,10,11,1,10,5"
            );
            let create = serde_json::from_value(json!({
                "key": source, "request_id": source.id, "base_revision": "0", "cursor": 0,
                "dataset_id": "market", "command": {"type":"create","csv":csv,"initial_cash":"100"}
            }))
            .unwrap();
            store.trade(&access, create, || false, || Ok(())).unwrap();
        }
        let doc = serde_json::from_value(json!({
            "key":key, "revision":"0", "body":{
                "kind":"surface", "catalog_version":2, "surface_kind":"dashboard",
                "layout":[{"id":"chart"},{"id":"risk"}],
                "components":[
                    {"type":"embed","id":"chart","reference":"risk","role":"price_chart"},
                    {"type":"embed","id":"risk","reference":"prices","role":"risk_table"}
                ],
                "inputs":{}, "references":[
                    {"id":"risk","key":other,"revision":"1"},
                    {"id":"prices","key":sim,"revision":"1"}
                ], "complete":true
            }
        }))
        .unwrap();
        store.create(&access, doc, "surface").unwrap();
        let read = |store: &Store, access: &Access, input: Value| {
            let (_, Some(PanelRequest::Risk(query))) =
                parse_panel("workbench.get", input, true, true).unwrap()
            else {
                panic!()
            };
            surface_editor(store, access, &key, "live", Some(&query))
        };
        let before = store.get(&access, &sim).unwrap();
        let baseline = surface_editor(&store, &access, &key, "live", None).unwrap();
        assert!(baseline.get("risk").is_none());
        let mut result = read(&store, &access, input.clone()).unwrap();
        assert_eq!(
            result.as_object_mut().unwrap().remove("risk").unwrap(),
            json!({"component":"risk","reference":"prices","source_key":sim,"source_revision":"1","count":1,"downside":"6"})
        );
        assert_eq!(result, baseline);
        assert_eq!(result["session_instance"], "live");
        assert_eq!(result["sources"][1]["rows"][0][1], "9007199254740993");
        assert_eq!(store.get(&access, &sim).unwrap(), before);
        for (field, value) in [
            ("component", "chart"),
            ("component", "missing"),
            ("source_revision", "2"),
        ] {
            let mut bad = input.clone();
            bad["query"][field] = json!(value);
            assert!(read(&store, &access, bad).is_err());
        }
        let revoked = Store::open(&path)
            .unwrap()
            .with_source_access(SourceAccess {
                trade: false,
                sheets: true,
                documents: true,
            });
        assert!(read(&revoked, &access, input.clone()).is_err());
        let v1 = Store::open(&path)
            .unwrap()
            .with_catalog_access(CatalogAccess {
                v1: true,
                v2: false,
            });
        assert!(read(&v1, &access, input.clone()).is_err());
        access.session = "other".into();
        assert!(read(&store, &access, input.clone()).is_err());
        access.session = "s".into();
        access.project = Some("other".into());
        assert!(read(&store, &access, input.clone()).is_err());
        access.project = None;
        access.actions.remove(&Action::Read);
        assert!(read(&store, &access, input.clone()).is_err());
        access.actions.insert(Action::Read);
        let advance = serde_json::from_value(json!({
            "key":sim, "request_id":"advance", "base_revision":"1", "cursor":1,
            "dataset_id":"market", "command":{"type":"advance"}
        }))
        .unwrap();
        store.trade(&access, advance, || false, || Ok(())).unwrap();
        assert!(read(&store, &access, input).is_err());
    }
}

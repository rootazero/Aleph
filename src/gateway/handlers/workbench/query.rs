use super::{Error, Value};
use crate::workbench::composition::{
    check_cells_request, risk_window, selected_column, RiskWindow,
};
use aleph_protocol::workbench::{
    catalog::{Component, EmbedRole, Surface, COMPOSITION_VERSION},
    trade::Units,
    Body, ResourceKey, Revision,
};
use serde_json::json;

pub(super) struct Query {
    component: String,
    source_revision: Revision,
    selection: Selection,
}

enum Selection {
    Risk(RiskWindow),
    Cells { rows: Vec<String>, column: String },
}

impl Query {
    pub(super) fn parse(value: Value) -> Result<Self, Error> {
        #[derive(serde::Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
        enum Wire {
            Cells {
                component: String,
                source_revision: Revision,
                rows: Vec<String>,
                column: String,
            },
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
        let (component, source_revision, selection) =
            match serde_json::from_value(value).map_err(|_| Error::Invalid)? {
                Wire::Risk {
                    component,
                    source_revision,
                    symbol,
                    start,
                    end,
                    quantity,
                } => {
                    let start = time(&start)?;
                    let end = time(&end)?;
                    if symbol.is_empty() || start > end || quantity.units() == 0 {
                        return Err(Error::Invalid);
                    }
                    (
                        component,
                        source_revision,
                        Selection::Risk(RiskWindow {
                            symbol,
                            start,
                            end,
                            quantity,
                        }),
                    )
                }
                Wire::Cells {
                    component,
                    source_revision,
                    rows,
                    column,
                } => {
                    if component.trim().is_empty() || source_revision.0 == 0 {
                        return Err(Error::Invalid);
                    }
                    check_cells_request(&rows, &column)?;
                    (
                        component,
                        source_revision,
                        Selection::Cells { rows, column },
                    )
                }
            };
        if component.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(Self {
            component,
            source_revision,
            selection,
        })
    }

    pub(super) fn is_cells(&self) -> bool {
        matches!(self.selection, Selection::Cells { .. })
    }

    pub(super) fn allowed(&self, sheets: bool, trade: bool) -> bool {
        if self.is_cells() {
            sheets
        } else {
            trade
        }
    }

    pub(super) fn field(&self) -> &'static str {
        if self.is_cells() {
            "cells"
        } else {
            "risk"
        }
    }

    pub(super) fn reference<'a>(&self, surface: &'a Surface) -> Result<&'a str, Error> {
        if surface.catalog_version != COMPOSITION_VERSION || (self.is_cells() && !surface.complete)
        {
            return Err(Error::Denied);
        }
        let mut components = surface
            .components
            .iter()
            .filter(|c| c.id() == self.component);
        let (
            Some(Component::Embed {
                reference, role, ..
            }),
            None,
        ) = (components.next(), components.next())
        else {
            return Err(Error::Invalid);
        };
        let expected = if self.is_cells() {
            EmbedRole::Trend
        } else {
            EmbedRole::RiskTable
        };
        if *role != expected {
            return Err(Error::Invalid);
        }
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
        body: &Body,
    ) -> Result<Value, Error> {
        match (&self.selection, body) {
            (Selection::Cells { rows, column }, Body::Sheet(grid)) => {
                let (rows, values) = selected_column(grid, rows, column)?;
                Ok(json!({"component": self.component, "reference": reference,
                    "source_key": key, "source_revision": self.source_revision,
                    "rows": rows, "column": column, "values": values}))
            }
            (Selection::Risk(window), Body::Simulation(sim)) => {
                let result = risk_window(sim, window)?;
                Ok(json!({
                    "component": self.component, "reference": reference,
                    "source_key": key, "source_revision": self.source_revision,
                    "count": result.count, "downside": result.downside
                }))
            }
            _ => Err(Error::Invalid),
        }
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
    fn composition_query_negotiation_precedes_payload_validation() {
        let parse = |input: Value, sheets, trade| {
            let allowed = query_negotiated(&input, true, sheets, trade);
            parse_panel("workbench.get", input, true, allowed)
        };
        let mut input = request();
        input["query"]["quantity"] = json!("0");
        assert!(matches!(
            parse(input.clone(), true, false),
            Err(Error::Denied)
        ));
        assert!(matches!(
            parse(input.clone(), false, true),
            Err(Error::Invalid)
        ));
        input["query"] = json!({"kind":"cells","rows":[]});
        assert!(matches!(
            parse(input.clone(), false, true),
            Err(Error::Denied)
        ));
        assert!(matches!(
            parse(input.clone(), true, false),
            Err(Error::Invalid)
        ));
        input["query"] = json!({"kind":"unknown"});
        assert!(matches!(
            parse(input.clone(), false, false),
            Err(Error::Invalid)
        ));
        input.as_object_mut().unwrap().remove("query");
        assert!(matches!(
            parse(input, false, false),
            Ok((_, Some(PanelRequest::Document(Presentation::Editor))))
        ));
    }

    #[test]
    fn composition_cells_response_counts_encoded_id_at_frame_boundary() {
        let limit = aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize;
        let response = |id: &str, bytes| {
            JsonRpcResponse::success(
                Some(json!(id)),
                json!({"cells":{"values":["x".repeat(bytes)]}}),
            )
        };
        for id in [
            "normal".into(),
            "a".repeat(65536),
            "\n".repeat(32768),
            "\0".repeat(16384),
        ] {
            let room = limit - serde_json::to_vec(&response(&id, 0)).unwrap().len();
            let exact = response(&id, room);
            assert_eq!(serde_json::to_vec(&exact).unwrap().len(), limit);
            assert!(check_panel_response(&exact, true).is_ok());
            let over = response(&id, room + 1);
            assert!(matches!(
                check_panel_response(&over, true),
                Err(Error::TooLarge)
            ));
            assert!(check_panel_response(&over, false).is_ok());
        }
    }

    #[test]
    fn composition_risk_requires_strict_editor_get() {
        let parse = |value| parse_panel("workbench.get", value, true, true);
        let input = request();
        assert!(parse(input.clone()).is_ok());
        let query = super::Query::parse(input["query"].clone()).unwrap();
        assert!(!query.allowed(true, false));
        assert!(query.allowed(false, true));
        assert!(!query.allowed(false, false));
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
            let (_, Some(PanelRequest::Query(query))) =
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

    #[test]
    fn composition_grid_editor_uses_trend_source_in_sheet_order() {
        let mut input = request();
        input["query"] = json!({"kind":"cells","component":"trend","source_revision":"1","rows":["end","blank","first"],"column":"amount"});
        let parse = |value| parse_panel("workbench.get", value, true, true);
        assert!(parse(input.clone()).is_ok());
        let query = super::Query::parse(input["query"].clone()).unwrap();
        assert!(query.allowed(true, false));
        assert!(!query.allowed(false, true));
        assert!(!query.allowed(false, false));
        assert!(parse_panel("workbench.get", input.clone(), true, false).is_err());
        for (field, value) in [
            ("component", json!("  ")),
            ("source_revision", json!("0")),
            ("rows", json!([])),
            ("rows", json!(["first", "first"])),
            ("rows", json!([1])),
            ("column", json!(" ")),
            ("source_revision", json!(1)),
            ("source_key", input["key"].clone()),
            ("reference", json!("src")),
        ] {
            let mut bad = input.clone();
            bad["query"][field] = value;
            assert!(parse(bad).is_err(), "{field}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.db");
        let mut store = Store::open(&path)
            .unwrap()
            .with_catalog_access(CatalogAccess { v1: true, v2: true });
        let access = Access {
            subject: "owner".into(),
            session: "s".into(),
            project: None,
            actions: [Action::Read, Action::Edit, Action::Create].into(),
        };
        let key: ResourceKey = serde_json::from_value(input["key"].clone()).unwrap();
        let sheet = ResourceKey {
            kind: ResourceKind::Sheet,
            id: "data".into(),
            ..key.clone()
        };
        let other = ResourceKey {
            id: "trend".into(),
            ..sheet.clone()
        };
        let mut rows = vec!["first".to_string(), "blank".into()];
        rows.extend((3..=50).map(|n| format!("r{n}")));
        rows.push("end".into());
        let full = format!(" {} ", "值".repeat(140));
        for (source, last) in [(&sheet, "999"), (&other, "0")] {
            let mut cells = json!({"first":{"amount":full},"end":{"amount":last}});
            if source == &sheet {
                // The column alone fits. Adding the ordinary preview exceeds the wire limit.
                for row in &rows[2..18] {
                    cells[row] = json!({"a":"x".repeat(65_400)});
                }
            }
            let doc = serde_json::from_value(json!({"key":source,"revision":"0","body":{
                "kind":"sheet","rows":rows,"columns":["a","b","c","d","e","f","g","h","amount"],"cells":cells
            }})).unwrap();
            store.create(&access, doc, &source.id).unwrap();
        }
        let doc = serde_json::from_value(json!({"key":key,"revision":"0","body":{
            "kind":"surface","catalog_version":2,"surface_kind":"dashboard","layout":[{"id":"table"},{"id":"trend"}],
            "components":[{"type":"embed","id":"table","reference":"trend","role":"grid"},{"type":"embed","id":"trend","reference":"src","role":"trend"}],
            "inputs":{},"references":[{"id":"trend","key":other,"revision":"1"},{"id":"src","key":sheet,"revision":"1"}],"complete":true}})).unwrap();
        store.create(&access, doc, "panel").unwrap();
        let read = |store: &Store, input| {
            let (_, Some(PanelRequest::Query(query))) = parse(input).unwrap() else {
                panic!()
            };
            surface_editor(store, &access, &key, "live", Some(&query))
        };
        let mut panel = store.get(&access, &key).unwrap();
        let Body::Surface(surface) = &mut panel.body else {
            panic!()
        };
        assert_eq!(query.reference(surface).unwrap(), "src");
        surface.complete = false;
        assert!(query.reference(surface).is_err());
        surface.complete = true;
        surface.references[1].available = Some(false);
        assert!(query.reference(surface).is_err());
        surface.references[1].available = Some(true);
        surface.references.push(surface.references[1].clone());
        assert!(query.reference(surface).is_err());
        let before = store.get(&access, &sheet).unwrap();
        let baseline = surface_editor(&store, &access, &key, "live", None).unwrap();
        let mut result = read(&store, input.clone()).unwrap();
        assert_eq!(
            result.as_object_mut().unwrap().remove("cells").unwrap(),
            json!({"component":"trend","reference":"src","source_key":sheet,"source_revision":"1","rows":["first","blank","end"],"column":"amount","values":[full,"","999"]})
        );
        assert_eq!(result, baseline);
        for (field, value) in [
            ("component", json!("table")),
            ("source_revision", json!("2")),
            ("column", json!("i")),
            ("rows", json!(["r51"])),
        ] {
            let mut bad = input.clone();
            bad["query"][field] = value;
            assert!(read(&store, bad).is_err());
        }
        let revoked = Store::open(&path)
            .unwrap()
            .with_source_access(SourceAccess {
                trade: true,
                sheets: false,
                documents: true,
            });
        let mut large = input.clone();
        large["query"]["column"] = json!("a");
        large["query"]["rows"] = json!(rows[2..17]);
        let mut response =
            JsonRpcResponse::success(Some(json!("normal")), read(&store, large.clone()).unwrap());
        assert!(check_panel_response(&response, true).is_ok());
        for id in ["a".repeat(65536), "\n".repeat(32768), "\0".repeat(16384)] {
            response.id = Some(Value::String(id));
            assert!(matches!(
                check_panel_response(&response, true),
                Err(Error::TooLarge)
            ));
        }
        large["query"]["rows"] = json!(rows[2..18]);
        let oversized =
            JsonRpcResponse::success(Some(json!("normal")), read(&store, large).unwrap());
        assert!(matches!(
            check_panel_response(&oversized, true),
            Err(Error::TooLarge)
        ));
        assert!(read(&revoked, input.clone()).is_err());
        assert_eq!(store.get(&access, &sheet).unwrap(), before);
        assert_eq!(
            surface_editor(&store, &access, &key, "live", None).unwrap(),
            baseline
        );

        let edit = serde_json::from_value(
            json!({"key":sheet,"request_id":"update","base_revision":"1",
            "ops":[{"op":"set_cell","row_id":"end","column_id":"amount","text":"1000"}]}),
        )
        .unwrap();
        store.apply(&access, edit).unwrap();
        assert!(read(&store, input).is_err());
    }
}

mod execution;
use super::*;
use aleph_protocol::{
    canvas::{CanvasDoc, Deck, Shape, Timeline, MAX_DOCUMENT_BYTES},
    workbench::{
        catalog::valid_id,
        design_review::{Anchor, Change, Review, Source, MAX_SOURCES},
        Revision,
    },
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
pub(super) use execution::Plan;
use serde_json::Map;

const CHUNK_BYTES: usize = 512 * 1024;
const SEGMENT_BYTES: usize = aleph_client::local_ipc::MAX_STRING_BYTES / 4 * 3;

pub(super) struct Request {
    pub(super) session: String,
    pub(super) instance: String,
    pub(super) command: Operation,
}

pub(super) enum Operation {
    List,
    Get {
        review_id: String,
        revision: Option<Revision>,
    },
    Source {
        review_id: String,
        revision: Revision,
        source: Source,
        chunk: usize,
    },
    Create {
        review_id: String,
        request_id: String,
        sources: Vec<Source>,
    },
    Apply {
        review_id: String,
        request_id: String,
        base_revision: Revision,
        change: Change,
    },
}

fn take<T: serde::de::DeserializeOwned>(
    fields: &mut Map<String, Value>,
    key: &str,
) -> Result<T, Error> {
    serde_json::from_value(fields.remove(key).ok_or(Error::Invalid)?).map_err(|_| Error::Invalid)
}
fn take_id(fields: &mut Map<String, Value>, key: &str) -> Result<String, Error> {
    let value: String = take(fields, key)?;
    id(&value)?;
    Ok(value)
}

fn id(value: &str) -> Result<(), Error> {
    if value.len() > 64 || !valid_id(value) {
        return Err(Error::Invalid);
    }
    Ok(())
}
fn revision(value: Revision) -> Result<Revision, Error> {
    if value.0 == 0 || value.0 > i64::MAX as u64 {
        return Err(Error::Invalid);
    }
    Ok(value)
}
fn check_source(source: &Source) -> Result<(), Error> {
    id(&source.canvas_id)?;
    revision(source.revision)?;
    Ok(())
}

// Document-dependent checks belong to Review::apply under Store authority.
fn check_change(change: &Change) -> Result<(), Error> {
    match change {
        Change::Decide { source, .. } | Change::ClearInteraction { source } => check_source(source),
        Change::Configure {
            source,
            interaction,
        } => {
            check_source(source)?;
            id(&interaction.input)?;
            interaction.targets.iter().try_for_each(|target| id(target))
        }
        Change::Annotate { source, annotation } => {
            check_source(source)?;
            id(&annotation.id)?;
            match &annotation.anchor {
                Anchor::Element { element_id }
                | Anchor::Position {
                    element_id: Some(element_id),
                    ..
                } => id(element_id),
                Anchor::Position {
                    element_id: None, ..
                } => Ok(()),
            }
        }
        Change::Compose {
            appearance,
            layout,
            behavior,
        } => {
            for element in [appearance, layout] {
                check_source(&element.source)?;
                id(&element.element_id)?;
            }
            check_source(behavior)
        }
    }
}

impl Request {
    pub(super) fn parse(method: &str, mut params: Value, admitted: bool) -> Result<Self, Error> {
        if !admitted {
            return Err(Error::Denied);
        }
        let fields = params.as_object_mut().ok_or(Error::Invalid)?;
        if take::<String>(fields, "presentation")? != "design_review" {
            return Err(Error::Invalid);
        }
        let session: String = take(fields, "session")?;
        let instance: String = take(fields, "session_instance")?;
        if session.trim().is_empty() || instance.trim().is_empty() || instance.len() > 256 {
            return Err(Error::Invalid);
        }
        let command = match method {
            "workbench.list" => Operation::List,
            "workbench.get" => {
                let review_id = take_id(fields, "review_id")?;
                let at = fields
                    .contains_key("revision")
                    .then(|| revision(take(fields, "revision")?))
                    .transpose()?;
                if fields.contains_key("source") {
                    let source = take(fields, "source")?;
                    check_source(&source)?;
                    let chunk = if fields.contains_key("chunk") {
                        take(fields, "chunk")?
                    } else {
                        0
                    };
                    if chunk >= MAX_DOCUMENT_BYTES.div_ceil(CHUNK_BYTES) {
                        return Err(Error::Invalid);
                    }
                    Operation::Source {
                        review_id,
                        revision: at.ok_or(Error::Invalid)?,
                        source,
                        chunk,
                    }
                } else {
                    Operation::Get {
                        review_id,
                        revision: at,
                    }
                }
            }
            "workbench.create" => {
                let sources: Vec<Source> = take(fields, "sources")?;
                if !(2..=MAX_SOURCES).contains(&sources.len()) {
                    return Err(Error::Invalid);
                }
                for (index, source) in sources.iter().enumerate() {
                    check_source(source)?;
                    if sources[..index].contains(source) {
                        return Err(Error::Invalid);
                    }
                }
                Operation::Create {
                    review_id: take_id(fields, "review_id")?,
                    request_id: take_id(fields, "request_id")?,
                    sources,
                }
            }
            "workbench.apply" => {
                let change = take(fields, "change")?;
                check_change(&change)?;
                Operation::Apply {
                    review_id: take_id(fields, "review_id")?,
                    request_id: take_id(fields, "request_id")?,
                    base_revision: revision(take(fields, "base_revision")?)?,
                    change,
                }
            }
            _ => return Err(Error::Invalid),
        };
        if !fields.is_empty() {
            return Err(Error::Invalid);
        }
        Ok(Self {
            session,
            instance,
            command,
        })
    }
}

pub(super) fn directory(instance: &str, entries: Vec<(String, Revision)>) -> Value {
    let reviews: Vec<_> = entries
        .into_iter()
        .map(|(review_id, revision)| json!({"review_id":review_id,"revision":revision}))
        .collect();
    json!({"session_instance":instance,"reviews":reviews})
}
pub(super) fn receipt(instance: &str, review: &Review) -> Value {
    json!({"session_instance":instance,"review_id":review.review_id,"revision":review.revision})
}
pub(super) fn snapshot(instance: &str, review: &Review) -> Value {
    json!({"session_instance":instance,"review":review})
}

pub(super) fn source_chunk(
    instance: &str,
    review: &Review,
    source: &Source,
    doc: &CanvasDoc,
    chunk: usize,
) -> Result<Value, Error> {
    if doc.id != source.canvas_id
        || doc.revision != source.revision.0
        || !review.sources.iter().any(|option| option.source == *source)
    {
        return Err(Error::Denied);
    }
    // Ordered fields and slices keep independently requested byte ranges stable.
    #[derive(serde::Serialize)]
    struct Drawing<'a> {
        title: &'a str,
        shapes: &'a [Shape],
        decks: &'a [Deck],
        timeline: &'a Option<Timeline>,
    }
    let bytes = serde_json::to_vec(&Drawing {
        title: &doc.title,
        shapes: &doc.shapes,
        decks: &doc.decks,
        timeline: &doc.timeline,
    })?;
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(Error::TooLarge);
    }
    let mut chunks = bytes.chunks(CHUNK_BYTES);
    let count = chunks.len();
    let part = chunks.nth(chunk).ok_or(Error::Invalid)?;
    // Both transports return a nonempty array of independently encoded standard Base64
    // strings. Decode each in order, then join chunks by index before parsing UTF-8.
    let data: Vec<_> = part
        .chunks(SEGMENT_BYTES)
        .map(|bytes| STANDARD.encode(bytes))
        .collect();
    Ok(json!({
        "session_instance":instance, "review_id":review.review_id, "revision":review.revision,
        "source":source, "chunk":chunk, "chunks":count, "data":data
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn common() -> Value {
        json!({"presentation":"design_review","session":"s","session_instance":"i"})
    }

    #[test]
    fn design_review_limits_raw_and_encoded_envelopes_only_for_bounded_requests() {
        let limit = aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize;
        for method in [
            "workbench.list",
            "workbench.create",
            "workbench.get",
            "workbench.apply",
        ] {
            let mut params = common();
            params["session"] = json!("评审");
            let mut request = JsonRpcRequest::new(method, Some(params), Some(json!("")));
            let mut text = serde_json::to_string(&request).unwrap();
            let room = limit - text.len();
            text.push_str(&" ".repeat(room));
            assert!(check_desktop_request(&request, &text).is_ok());
            text.push(' ');
            assert!(matches!(
                check_desktop_request(&request, &text),
                Err(Error::TooLarge)
            ));
            request.id = Some(json!("x".repeat(room)));
            assert!(check_panel_request(&request).is_ok());
            request.id = Some(json!("x".repeat(room + 1)));
            assert!(matches!(
                check_panel_request(&request),
                Err(Error::TooLarge)
            ));
            request.params = Some(json!({"session":"ordinary"}));
            assert!(check_panel_request(&request).is_ok());
            assert!(check_desktop_request(&request, &text).is_ok());
        }
    }
    fn request(method: &str, extra: Value) -> Result<Request, Error> {
        let mut params = common();
        params
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert!(parse(method, params.clone()).is_err());
        Request::parse(method, params, true)
    }

    #[test]
    fn strict_review_methods_and_legacy_list() {
        let list = request("workbench.list", json!({})).unwrap();
        assert_eq!((list.session.as_str(), list.instance.as_str()), ("s", "i"));
        assert!(matches!(list.command, Operation::List));
        assert!(matches!(
            parse("workbench.list", json!({"session":"s"})),
            Ok(Command::List { .. })
        ));
        assert!(matches!(
            Request::parse("workbench.list", common(), false),
            Err(Error::Denied)
        ));
        for bad in [
            json!([]),
            json!(null),
            json!({"session":"s","session_instance":"i"}),
        ] {
            assert!(Request::parse("workbench.list", bad, true).is_err());
        }
        for bad in [
            json!({"session":" "}),
            json!({"session_instance":""}),
            json!({"session_instance":"中".repeat(86)}),
            json!({"evidence":true}),
            json!({"review_id":"r"}),
            json!({"presentation":"editor"}),
        ] {
            assert!(request("workbench.list", bad).is_err());
        }
        let a = json!({"canvas_id":"a","revision":"1"});
        let b = json!({"canvas_id":"a","revision":"2"});
        let mut create = json!({"review_id":"r","request_id":"q","sources":[a,b]});
        assert!(matches!(
            request("workbench.create", create.clone()).unwrap().command,
            Operation::Create { review_id, request_id, sources }
                if review_id == "r" && request_id == "q" && sources.len() == 2
        ));
        let mut sources: Vec<_> = (1..=8)
            .map(|n| json!({"canvas_id":"a","revision":n.to_string()}))
            .collect();
        create["sources"] = json!(sources);
        assert!(request("workbench.create", create.clone()).is_ok());
        sources.push(json!({"canvas_id":"a","revision":"9"}));
        for bad in [
            json!([a]),
            json!([a, a]),
            json!(sources),
            json!([a,{"canvas_id":"bad.id","revision":"2"}]),
            json!([a, ["b", "2"]]),
        ] {
            create["sources"] = bad;
            assert!(request("workbench.create", create.clone()).is_err());
        }
        let mut apply = json!({"review_id":"r","request_id":"q","base_revision":"1","change":{"op":"decide","source":a,"decision":"keep"}});
        assert!(matches!(
            request("workbench.apply", apply.clone()).unwrap().command,
            Operation::Apply { base_revision: Revision(1), change: Change::Decide{..}, review_id, request_id }
                if review_id == "r" && request_id == "q"
        ));
        for bad in [
            json!(1),
            json!("01"),
            json!("0"),
            json!(null),
            json!("9223372036854775808"),
        ] {
            for path in ["/base_revision", "/change/source/revision"] {
                let mut params = apply.clone();
                *params.pointer_mut(path).unwrap() = bad.clone();
                assert!(request("workbench.apply", params).is_err());
            }
            assert!(request("workbench.get", json!({"review_id":"r","revision":bad})).is_err());
        }
        for field in ["request_id", "review_id"] {
            let mut bad = apply.clone();
            bad[field] = json!("x".repeat(65));
            assert!(request("workbench.apply", bad).is_err());
        }
        let mut bad_source = apply.clone();
        bad_source["change"]["source"]["canvas_id"] = json!("bad.id");
        assert!(request("workbench.apply", bad_source).is_err());
        apply["change"]["extra"] = json!(false);
        assert!(request("workbench.apply", apply).is_err());
        assert!(matches!(
            request("workbench.get", json!({"review_id":"r"})).unwrap().command,
            Operation::Get { review_id, revision: None }
                if review_id == "r"
        ));
        for bad in [
            json!({"review_id":"r","source":a}),
            json!({"review_id":"r","chunk":0}),
            json!({"review_id":"r","revision":"1","source":a,"chunk":16}),
        ] {
            assert!(request("workbench.get", bad).is_err());
        }
        assert!(matches!(
            request("workbench.get", json!({"review_id":"r", "revision":"3", "source":a})).unwrap().command,
            Operation::Source { review_id, revision: Revision(3), source, chunk: 0 }
                if review_id == "r" && source.canvas_id == "a"
        ));
    }

    fn review_fixture() -> (Review, Source, CanvasDoc, CanvasDoc) {
        let doc:CanvasDoc=serde_json::from_value(json!({
            "id":"a","revision":1,"title":"demo",
            "owner_user_id":"owner","project_id":"project","created_at_ms":0,"updated_at_ms":0,
            "shapes":[{"type":"image","id":"logo","asset_id":"asset","x":0,"y":0,"w":2,"h":2,"z":"U"}]
        })).unwrap();
        let mut second = doc.clone();
        second.id = "b".into();
        let a = Source {
            canvas_id: "a".into(),
            revision: Revision(1),
        };
        let b = Source {
            canvas_id: "b".into(),
            revision: Revision(1),
        };
        let review = Review::new(
            "r".into(),
            vec![a.clone(), b],
            &[doc.clone(), second.clone()],
        )
        .unwrap();
        (review, a, doc, second)
    }

    #[test]
    fn source_chunks_round_trip_through_desktop_ipc_and_web() {
        use aleph_client::local_ipc::{parse_desktop_response, DesktopReply, MAX_STRING_BYTES};

        let (review, source, mut doc, _) = review_fixture();
        doc.shapes.clear();
        let prefix = r#"{"title":""#;
        let suffix = r#"","shapes":[],"decks":[],"timeline":null}"#;
        for size in [49_153, 49_152, CHUNK_BYTES + 49_153] {
            doc.title = "a".repeat(size - prefix.len() - suffix.len());
            if size > CHUNK_BYTES {
                for boundary in [49_152, CHUNK_BYTES] {
                    let start = boundary - prefix.len() - 1;
                    doc.title.replace_range(start..start + 3, "汉");
                }
            }
            let expected = format!("{prefix}{}{suffix}", doc.title);
            let count = size.div_ceil(CHUNK_BYTES);
            let mut parts = vec![Vec::new(); count];
            for index in (0..count).rev() {
                let part = source_chunk("i", &review, &source, &doc, index).unwrap();
                let response = JsonRpcResponse::success(Some(json!("1")), part);
                let wire = serde_json::to_string(&response).unwrap();
                let parsed = parse_desktop_response(&wire, |id| {
                    (id == "1").then_some(DesktopReply::Ordinary)
                })
                .unwrap();
                assert!(wire.len() <= aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize);
                assert_eq!(
                    aleph_client::local_ipc::parse_payload(&wire).unwrap(),
                    parsed
                );
                let result = &parsed["result"];
                assert_eq!(result["chunk"], index);
                assert_eq!(result["chunks"], count);
                let segments = result["data"].as_array().unwrap();
                let start = index * CHUNK_BYTES;
                let bytes = &expected.as_bytes()[start..size.min(start + CHUNK_BYTES)];
                assert_eq!(segments.len(), bytes.len().div_ceil(49_152));
                for (segment, raw) in segments.iter().zip(bytes.chunks(49_152)) {
                    let encoded = segment.as_str().unwrap();
                    assert!((1..=MAX_STRING_BYTES).contains(&encoded.len()));
                    assert_eq!(encoded, STANDARD.encode(raw));
                    parts[index].extend(STANDARD.decode(encoded).unwrap());
                }
            }
            assert_eq!(parts.concat(), expected.as_bytes());
        }
    }

    #[test]
    fn minimal_results_and_pinned_source_chunks_count_actual_response_id() {
        let (review, a, mut doc, mut second) = review_fixture();
        assert_eq!(
            directory("i", vec![("r".into(), Revision(1))]),
            json!({"session_instance":"i","reviews":[{"review_id":"r","revision":"1"}]})
        );
        assert_eq!(
            receipt("i", &review),
            json!({"session_instance":"i","review_id":"r","revision":"1"})
        );
        assert_eq!(
            snapshot("i", &review),
            json!({"session_instance":"i","review":review})
        );
        assert!(source_chunk("i", &review, &a, &second, 0).is_err());
        assert!(source_chunk("i", &review, &a, &doc, 1).is_err());
        second.id = "unlisted".into();
        let unlisted = Source {
            canvas_id: second.id.clone(),
            revision: Revision(1),
        };
        assert!(matches!(
            source_chunk("i", &review, &unlisted, &second, 0),
            Err(Error::Denied)
        ));
        for i in 0..64 {
            doc.shapes.push(
                serde_json::from_value(json!({
                    "type":"text","id":format!("text{i}"),"text":"汉".repeat(3000),
                    "x":0,"y":0,"w":2,"h":2,"z":"U"
                }))
                .unwrap(),
            );
        }
        let mut bytes = Vec::new();
        let first = source_chunk("i", &review, &a, &doc, 0).unwrap();
        assert!(first["chunks"].as_u64().unwrap() > 1);
        for i in 0..first["chunks"].as_u64().unwrap() as usize {
            let part = source_chunk("i", &review, &a, &doc, i).unwrap();
            assert_eq!(part["chunk"], i);
            assert_eq!(part["source"], json!(a));
            assert_eq!(part["revision"], "1");
            assert_eq!(part["review_id"], "r");
            for segment in part["data"].as_array().unwrap() {
                bytes.extend(STANDARD.decode(segment.as_str().unwrap()).unwrap());
            }
        }
        let drawing: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            drawing,
            json!({"title":doc.title,"shapes":doc.shapes,"decks":[],"timeline":null})
        );
        let mut response = JsonRpcResponse::success(Some(json!("")), first);
        let room = aleph_protocol::framing::WEB_MAX_PAYLOAD_BYTES as usize
            - serde_json::to_vec(&response).unwrap().len();
        response.id = Some(json!("x".repeat(room)));
        assert!(check_panel_response(&response, true).is_ok());
        response.id = Some(json!("x".repeat(room + 1)));
        assert!(matches!(
            check_panel_response(&response, true),
            Err(Error::TooLarge)
        ));
    }
}

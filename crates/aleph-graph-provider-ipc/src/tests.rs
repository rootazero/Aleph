use super::*;

fn node(i: usize) -> GraphNode {
    GraphNode {
        path: format!("topics/{i}"),
        category: "topics".into(),
        sources: vec![],
    }
}

fn request() -> RecomputeRequest {
    RecomputeRequest {
        identity: JobIdentity {
            generation: 1,
            request_id: 1,
            partition: "main".into(),
        },
        graph: GraphSnapshot {
            nodes: vec![node(0), node(1)],
            edges: vec![],
        },
        documents: vec![],
    }
}

#[test]
fn frame_is_bounded_and_versioned() {
    for limit in [REQUEST_LIMIT, RESPONSE_LIMIT] {
        assert_eq!(
            frame_length((limit as u32).to_be_bytes(), limit).unwrap(),
            limit
        );
        assert!(frame_length((limit as u32 + 1).to_be_bytes(), limit).is_err());
        assert!(frame_length([0; 4], limit).is_err());
    }
    let mut frame = encode_frame(Request::Handshake, REQUEST_LIMIT).unwrap();
    let len = frame.len() - 4;
    assert!(encode_frame(Request::Handshake, len - 1).is_err());
    assert!(matches!(
        read_frame(frame.as_slice(), len).unwrap(),
        Request::Handshake
    ));
    assert!(read_frame::<Request>(&frame[..frame.len() - 1], len).is_err());
    frame.push(0);
    assert!(read_frame::<Request>(frame.as_slice(), len).is_err());
    assert!(decode_payload::<Request>(br#"{"version":2,"message":{"kind":"handshake"}}"#).is_err());
}

#[test]
fn input_rejects_oversized_work_and_foreign_data() {
    let mut input = request();
    input.graph.nodes = (0..MAX_NODES).map(node).collect();
    input.graph.edges = vec![
        GraphEdge {
            from: "topics/0".into(),
            to: "topics/1".into(),
            rel_type: None,
            confidence: 1.0,
        };
        MAX_EDGES
    ];
    input.graph.nodes[0].sources = vec!["x".repeat(MAX_TEXT_KEY); MAX_SOURCES_PER_NODE];
    assert!(input.validate().is_ok());
    input.graph.nodes.push(node(MAX_NODES));
    assert!(input.validate().is_err());
    input.graph.nodes.pop();
    input.graph.edges.push(input.graph.edges[0].clone());
    assert!(input.validate().is_err());
    input.graph.edges.pop();
    input.graph.nodes[0].sources.push("x".into());
    assert!(input.validate().is_err());

    input = request();
    input.documents = vec![("topics/0".into(), "x".repeat(MAX_DOCUMENT_BYTES))];
    assert!(input.validate().is_ok());
    input.documents[0].1.push('x');
    assert!(input.validate().is_err());
    input.documents[0] = ("other/0".into(), "x".into());
    assert!(input.validate().is_err());

    let total_documents = MAX_TOTAL_DOCUMENT_BYTES / MAX_DOCUMENT_BYTES;
    input.graph.nodes = (0..=total_documents).map(node).collect();
    input.documents = (0..total_documents)
        .map(|i| (node(i).path, "x".repeat(MAX_DOCUMENT_BYTES)))
        .collect();
    assert!(input.validate().is_ok());
    input
        .documents
        .push((node(total_documents).path, "x".into()));
    assert!(input.validate().is_err());
}

#[test]
fn response_is_scoped_to_one_snapshot_and_identity() {
    let input = request();
    let mut response = RecomputeResponse {
        identity: input.identity.clone(),
        derived: GraphDerivedRows {
            communities: vec![
                ("topics/0".into(), 0, 1.0, 1),
                ("topics/1".into(), 0, 1.0, 1),
            ],
            insights: ["isolated", "bridge", "sparse", "surprising"]
                .into_iter()
                .map(|kind| (kind.into(), "[]".into()))
                .collect(),
            related: vec![("topics/0".into(), "topics/1".into(), 1.0)],
        },
    };
    assert!(response.validate(&input.identity, &input.graph).is_ok());
    response.identity.partition = "other".into();
    assert!(response.validate(&input.identity, &input.graph).is_err());
    response.identity = input.identity.clone();
    response.derived.related[0].2 = f32::INFINITY;
    assert!(response.validate(&input.identity, &input.graph).is_err());
    response.derived.related[0].2 = 1.0;
    response.derived.related[0].1 = "other/1".into();
    assert!(response.validate(&input.identity, &input.graph).is_err());
    response.derived.related[0].1 = "topics/1".into();
    response.derived.insights[1].1 = r#"["other/1"]"#.into();
    assert!(response.validate(&input.identity, &input.graph).is_err());
}

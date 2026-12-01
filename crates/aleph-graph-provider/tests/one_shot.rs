use std::io::Write;
use std::process::{Command, Output, Stdio};

use aleph_graph_provider_ipc::{
    encode_frame, read_frame, GraphEdge, GraphNode, GraphSnapshot, JobIdentity, RecomputeRequest,
    Request, Response, REQUEST_LIMIT, RESPONSE_LIMIT,
};

fn invoke(stdin: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_aleph-graph-provider"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn graph_provider_one_job_then_exit() {
    let identity = JobIdentity {
        generation: 7,
        request_id: 11,
        partition: "project".into(),
    };
    let graph = GraphSnapshot {
        nodes: ["topics/one", "topics/two", "topics/three"]
            .map(|path| GraphNode {
                path: path.into(),
                category: "topics".into(),
                sources: vec![],
            })
            .to_vec(),
        edges: vec![GraphEdge {
            from: "topics/one".into(),
            to: "topics/two".into(),
            rel_type: None,
            confidence: 1.0,
        }],
    };
    let body = "A common block of indexed content for lexical relatedness";
    let documents = vec![
        ("topics/one".into(), body.into()),
        ("topics/three".into(), body.into()),
    ];
    let frame = encode_frame(
        Request::Recompute(RecomputeRequest {
            identity: identity.clone(),
            graph: graph.clone(),
            documents,
        }),
        REQUEST_LIMIT,
    )
    .unwrap();
    let output = invoke(&frame);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let Response::Recomputed(response) =
        read_frame(output.stdout.as_slice(), RESPONSE_LIMIT).unwrap()
    else {
        panic!("missing recompute result");
    };
    response.validate(&identity, &graph).unwrap();
    assert_eq!(response.derived.communities.len(), 3);
    assert_eq!(response.derived.insights.len(), 4);
    assert!(response
        .derived
        .related
        .contains(&("topics/one".into(), "topics/two".into(), 4.0)));
    assert!(response
        .derived
        .related
        .contains(&("topics/one".into(), "topics/three".into(), 3.0)));

    let mut two_frames = frame.clone();
    two_frames.extend(frame);
    let double = invoke(&two_frames);
    assert!(!double.status.success());
    assert!(double.stdout.is_empty());
}

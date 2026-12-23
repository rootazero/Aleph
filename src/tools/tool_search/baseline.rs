use super::{tests::corpus, ToolDoc, ToolSearchTool};
use crate::tools::scoped::DeferredTools;
use serde_json::{json, Value};

const PR_TARGETS: [(&str, &str); 6] = [
    ("pr_checks", "pr_checks"),
    ("pull request checks", "pr_checks"),
    ("PR 检查", "pr_checks"),
    ("合并请求的流水线咋样了", "pr_checks"),
    ("send report", "send_report"),
    ("list branches", "list_branches"),
];
const PR_NEGATIVES: [&str; 2] = ["book a flight", "预订机票"];
const PR_AMBIGUOUS: [&str; 1] = ["report"];

fn rank_cases() -> Vec<Value> {
    let mut rows = Vec::new();
    let mut record = |suite: &str, tool: &ToolSearchTool, query: &str, expected: Option<&str>| {
        let top3: Vec<_> = tool
            .top_k(query, 3)
            .into_iter()
            .map(|(index, _)| tool.docs[index].name.as_str())
            .collect();
        rows.push(json!({
            "suite": suite, "query": query, "expected": expected,
            "top1": top3.first(), "top3": top3, "empty": top3.is_empty(),
        }));
    };

    let github = Some("github_create_issue");
    let historical_top1 = [
        ("github issue", github, github),
        ("file a bug", None, None),
        ("提交缺陷报告", None, github),
        ("报告故障", None, github),
        ("github", github, github),
        ("create ticket", github, github),
        ("发送报告", None, github),
    ];
    let mut docs = corpus();
    let original = ToolSearchTool::new(docs.clone(), DeferredTools::empty());
    docs[1].description.push_str(" 提交缺陷报告");
    let augmented = ToolSearchTool::new(docs, DeferredTools::empty());
    for (query, before, after) in historical_top1 {
        record("original", &original, query, before);
        record("augmented", &augmented, query, after);
    }

    let docs = [
        ("pr_checks", "Read pull request checks for a repository"),
        ("send_report", "Send a report"),
        ("list_branches", "List branches"),
    ]
    .into_iter()
    .map(|(name, description)| ToolDoc {
        name: name.into(),
        description: description.into(),
        schema: json!({"type": "object"}),
    })
    .collect();
    let pr = ToolSearchTool::new(docs, DeferredTools::empty());
    for (query, target) in PR_TARGETS {
        record("pr", &pr, query, Some(target));
    }
    for query in PR_NEGATIVES.into_iter().chain(PR_AMBIGUOUS) {
        record("pr", &pr, query, None);
    }
    rows
}

#[test]
fn ranking_baseline() {
    let rows = rank_cases();
    assert_eq!(rows.len(), 23);
    for row in &rows {
        println!("RANK_CASE {row}");
    }
    for suite in ["original", "augmented"] {
        let research = rows.iter().filter(|row| row["suite"] == suite);
        assert_eq!(research.clone().count(), 7);
        for row in research {
            assert_eq!(row["top1"], row["expected"], "{row}");
        }
    }

    let pr = rows.iter().filter(|row| row["suite"] == "pr");
    let (targets, unlabeled): (Vec<_>, Vec<_>) = pr.partition(|row| row["expected"].is_string());
    let (negative, ambiguous): (Vec<_>, Vec<_>) = unlabeled
        .into_iter()
        .partition(|row| PR_NEGATIVES.contains(&row["query"].as_str().unwrap()));
    assert_eq!(targets.len(), 6);
    assert_eq!(negative.len(), 2);
    assert_eq!(ambiguous.len(), 1);

    let top1 = targets
        .iter()
        .filter(|row| row["top1"] == row["expected"])
        .count();
    let top3 = targets
        .iter()
        .filter(|row| row["top3"].as_array().unwrap().contains(&row["expected"]))
        .count();
    let nonempty = negative.iter().filter(|row| row["empty"] == false).count();
    println!(
        "PR top1={top1}/{total} top3={top3}/{total} negative_nonempty={nonempty}/{}",
        negative.len(),
        total = targets.len()
    );
}

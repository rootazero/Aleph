//! Run the existing source census without the monolithic Core unit harness.
pub use alephcore::sync_primitives;

#[path = "../src/gateway/lane.rs"]
pub(crate) mod lane;
#[path = "../src/gateway/method_admin.rs"]
mod method_admin;
#[path = "../src/gateway/source_census.rs"]
pub(crate) mod source_census;
mod gateway {
    pub(crate) use crate::{lane, source_census};
}
#[path = "../src/utils/source_scan.rs"]
pub(crate) mod source_scan;
mod utils {
    pub(crate) use crate::source_scan;
}
#[path = "../src/gateway/method_census.rs"]
mod method_census;

#[test]
fn composed_topic_exemptions_require_both_file_and_expression() {
    use source_census::{composed_topic_for, TopicProducer, COMPOSED_TOPICS};

    for row in COMPOSED_TOPICS {
        let lookup = |file: &str, expr: &str| {
            composed_topic_for(&TopicProducer {
                file: file.into(),
                expr: expr.into(),
                topic: None,
            })
        };
        assert!(lookup(row.file, row.expr).is_some());
        assert!(lookup("src/unrelated.rs", row.expr).is_none());
        assert!(lookup(row.file, "different.topic()").is_none());
    }
}

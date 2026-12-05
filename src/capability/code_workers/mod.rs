mod apply;
mod batch;
mod candidate;
mod operations;
mod receipts;

pub(crate) use batch::WorkerBatchRequest;
pub(crate) use operations::{
    ApplyCandidateRequest, CodeWorkerApply, CodeWorkerStart, CodeWorkerStatus, WorkerStatusRequest,
};

pub(crate) const START: &str = "code_worker_start";
pub(crate) const STATUS: &str = "code_worker_status";
pub(crate) const APPLY: &str = "code_worker_apply";
pub(crate) const NAMES: [&str; 3] = [START, STATUS, APPLY];

//! Study-local checks. Core persists reservations and command history together
//! before dispatch and applies user consent and tool approvals separately.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

const MAX_PAIRS: u32 = 5;
const MAX_QUERIES: u32 = 20;
const MAX_FETCHES: u32 = 40;
const MAX_IN_FLIGHT: u32 = 3;
const MAX_DURATION_MS: i64 = 30 * 60 * 1000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExperimentPlan {
    pub baseline: String,
    pub candidate: String,
    pub metric: String,
    pub direction: String,
    #[serde(default = "one_pair")]
    pub repetitions: u32,
    pub cwd: String,
    pub inputs: Vec<String>,
}

fn one_pair() -> u32 {
    1
}

fn present(text: &str) -> bool {
    !text.trim().is_empty() && !text.contains('\0')
}

impl ExperimentPlan {
    pub fn validate(&self) -> Result<(), String> {
        if !present(&self.baseline) || !present(&self.candidate) || self.baseline == self.candidate
        {
            return Err("expected distinct baseline and candidate commands".into());
        }
        if !present(&self.metric) || !matches!(self.direction.as_str(), "lower" | "higher") {
            return Err("expected a metric and a lower or higher direction".into());
        }
        if !(1..=MAX_PAIRS).contains(&self.repetitions) {
            return Err(format!("expected 1 to {MAX_PAIRS} pairs"));
        }
        if !present(&self.cwd) || !Path::new(&self.cwd).is_absolute() {
            return Err("expected an absolute experiment directory".into());
        }
        if !self.inputs.iter().all(|input| present(input)) {
            return Err("invalid experiment input".into());
        }
        Ok(())
    }

    pub fn detail(&self, versions: &[String], environment: &str) -> String {
        serde_json::json!({
            "plan": self,
            "input_sha256": versions,
            "environment": environment,
            "order": ["baseline", "candidate"],
            "max_study_commands": 2 * MAX_PAIRS,
            "max_study_duration_ms": MAX_DURATION_MS,
        })
        .to_string()
    }

    fn commands(&self) -> impl Iterator<Item = &str> {
        (0..self.repetitions).flat_map(|_| [self.baseline.as_str(), self.candidate.as_str()])
    }
}

pub fn permits_exec(
    plan: &ExperimentPlan,
    command: &str,
    cwd: &str,
    prior: &[String],
) -> Result<(), String> {
    plan.validate()?;
    if cwd != plan.cwd {
        return Err("experiment directory changed".into());
    }
    let mut expected = plan.commands();
    for previous in prior.iter().map(String::as_str).chain([command]) {
        if expected.next() != Some(previous) {
            return Err("command outside confirmed experiment sequence".into());
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub queries: u32,
    pub fetches: u32,
    pub experiments: u32,
    pub in_flight: u32,
    started_ms: Option<i64>,
    last_ms: Option<i64>,
}

impl Budget {
    pub fn reserve(&mut self, tool: &str, args: &Value, now_ms: i64) -> Result<(), String> {
        if self.in_flight >= MAX_IN_FLIGHT {
            return Err("research concurrency limit reached".into());
        }
        if self.queries > MAX_QUERIES
            || self.fetches > MAX_FETCHES
            || self.experiments > 2 * MAX_PAIRS
        {
            return Err("invalid research usage".into());
        }
        match (self.started_ms, self.last_ms) {
            (None, None) if *self == Self::default() && now_ms >= 0 => (),
            (Some(start), Some(last)) if 0 <= start && start <= last && last <= now_ms => {
                if now_ms - start >= MAX_DURATION_MS {
                    return Err("research time limit reached".into());
                }
            }
            _ => return Err("invalid research clock or missing usage history".into()),
        }
        match tool {
            "search" => {
                let count = query_count(args)?;
                if count > MAX_QUERIES - self.queries {
                    return Err("research query limit reached".into());
                }
                self.queries += count;
            }
            "web_fetch" => {
                if !args["url"].as_str().is_some_and(present) {
                    return Err("expected a fetch URL".into());
                }
                if self.fetches == MAX_FETCHES {
                    return Err("research fetch limit reached".into());
                }
                self.fetches += 1;
            }
            "bash" => {
                if !args["cmd"].as_str().is_some_and(present)
                    || args
                        .get("working_dir")
                        .is_some_and(|dir| !dir.as_str().is_some_and(present))
                    || !args.as_object().is_some_and(|fields| {
                        fields
                            .keys()
                            .all(|key| matches!(key.as_str(), "cmd" | "working_dir"))
                    })
                {
                    return Err(
                        "expected a foreground experiment command and working_dir only".into(),
                    );
                }
                if self.experiments == 2 * MAX_PAIRS {
                    return Err("research experiment limit reached".into());
                }
                self.experiments += 1;
            }
            "file_read" | "grep" | "find" | "ctx_search" | "session_set_mode"
            | "artifact_publish" => {}
            _ => return Err("unsupported research tool".into()),
        }
        self.started_ms.get_or_insert(now_ms);
        self.last_ms = Some(now_ms);
        self.in_flight += 1;
        Ok(())
    }

    pub fn settle(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }
}

// Mirror SearchArgs normalization so a batch pays for each distinct provider walk.
fn query_count(args: &Value) -> Result<u32, String> {
    let batch = match args.get("queries") {
        Some(Value::Array(values)) => values.as_slice(),
        None => &[],
        _ => return Err("expected an array of queries".into()),
    };
    let mut distinct = std::collections::HashSet::new();
    for value in args.get("query").into_iter().chain(batch) {
        let query = value.as_str().ok_or("expected query text")?.trim();
        if !query.is_empty() {
            distinct.insert(query);
            if distinct.len() > 5 {
                return Err("at most five queries per search".into());
            }
        }
    }
    if distinct.is_empty() {
        return Err("expected at least one search query".into());
    }
    Ok(distinct.len() as u32)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sample {
    pub command: String,
    pub cwd: String,
    pub inputs: Vec<String>,
    pub environment: String,
    pub elapsed_ms: u64,
    pub exit_code: Option<i32>,
    pub failure: Option<String>,
    pub simulated: bool,
    pub value: Option<f64>,
    pub log_ref: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    #[serde(default)]
    pub versions: Vec<String>,
    #[serde(default)]
    pub environment: String,
    pub plan: ExperimentPlan,
    pub samples: Vec<Sample>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparison {
    // Shell samples attest observations, not the complete set of inputs read.
    Unverified {
        baseline_mean: f64,
        candidate_mean: f64,
    },
}

impl std::fmt::Display for Comparison {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::Unverified {
            baseline_mean,
            candidate_mean,
        } = self;
        write!(f, "Baseline mean {baseline_mean} · Candidate mean {candidate_mean} · Unverified input isolation")
    }
}

// Recheck only previously authorized regular workspace files. Limit work while
// holding the study transaction, including files that grow after the stat.
pub(super) fn input_versions(plan: &ExperimentPlan) -> Result<Vec<String>, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    const INVALID: &str = "experiment input unavailable or outside the workspace";
    let root = Path::new(&plan.cwd).canonicalize().map_err(|_| INVALID)?;
    if plan.inputs.len() > 32 {
        return Err("too many experiment inputs".into());
    }
    let mut remaining = 8_u64 * 1024 * 1024;
    plan.inputs
        .iter()
        .map(|name| {
            let path = Path::new(name);
            if !path.starts_with(&root)
                || !path.is_file()
                || path.canonicalize().map_err(|_| INVALID)? != path
                || !crate::builtin_tools::FileReadTool::can_read_saved_text(path, "")
            {
                return Err(INVALID.into());
            }
            let mut hash = Sha256::new();
            let file = std::fs::File::open(path).map_err(|_| INVALID)?;
            let mut buffer = [0; 16384];
            let mut reader = file.take(remaining + 1);
            loop {
                let size = reader.read(&mut buffer).map_err(|_| INVALID)?;
                if size == 0 {
                    break;
                }
                remaining = remaining
                    .checked_sub(size as u64)
                    .ok_or("experiment inputs exceed 8 MiB")?;
                hash.update(&buffer[..size]);
            }
            Ok(hex::encode(hash.finalize()))
        })
        .collect()
}

pub(super) fn environment() -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for key in [
        "PATH",
        "SHELL",
        "LANG",
        "LC_ALL",
        "TZ",
        "RAYON_NUM_THREADS",
        "OMP_NUM_THREADS",
    ] {
        let value = std::env::var_os(key).unwrap_or_default();
        hash.update(value.as_encoded_bytes());
        hash.update([0]);
    }
    format!(
        "{}-{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        hex::encode(hash.finalize())
    )
}

impl Receipt {
    pub fn detail(&self) -> String {
        self.plan.detail(&self.versions, &self.environment)
    }
    pub fn matches_inputs(&self) -> bool {
        environment() == self.environment
            && input_versions(&self.plan).is_ok_and(|versions| versions == self.versions)
    }
    pub fn new(plan: ExperimentPlan) -> Result<Self, String> {
        plan.validate()?;
        Ok(Self {
            versions: vec![],
            environment: environment(),
            plan,
            samples: Vec::new(),
        })
    }

    pub fn compare(&self) -> Result<Comparison, String> {
        self.plan.validate()?;
        if self.samples.len() != 2 * self.plan.repetitions as usize {
            return Err("expected all and only the planned measurements".into());
        }
        let mut totals = [0.0; 2];
        for (i, (sample, command)) in self.samples.iter().zip(self.plan.commands()).enumerate() {
            if sample.command != command
                || sample.cwd != self.plan.cwd
                || sample.inputs != self.versions
                || self.plan.inputs.len() != self.versions.len()
                || sample.environment != self.environment
                || !present(&sample.environment)
                || sample.environment != self.samples[0].environment
            {
                return Err(format!("measurement {} has different conditions", i + 1));
            }
            if sample.simulated
                || sample.failure.is_some()
                || sample.exit_code != Some(0)
                || !present(&sample.log_ref)
            {
                return Err(format!("measurement {} lacks a successful real run", i + 1));
            }
            let value = sample
                .value
                .filter(|v| v.is_finite())
                .ok_or("missing or invalid metric value")?;
            totals[i % 2] += value;
        }
        let [baseline, candidate] = totals.map(|sum| sum / f64::from(self.plan.repetitions));
        if !baseline.is_finite() || !candidate.is_finite() {
            return Err("experiment metric overflow".into());
        }
        Ok(Comparison::Unverified {
            baseline_mean: baseline,
            candidate_mean: candidate,
        })
    }
}

#[cfg(test)]
mod tests;

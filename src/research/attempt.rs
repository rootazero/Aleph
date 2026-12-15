//! Reserve in the study transaction before polling any external handler.
use super::{
    experiment::{permits_exec, Sample},
    state::{State, Study},
};
use serde_json::Value;

impl Study {
    pub fn reserve(&mut self, id: &str, tool: &str, args: &Value) -> Result<(), String> {
        let publish = tool == "artifact_publish";
        if self.calls.contains(id) || id.is_empty() || (!publish && self.state != State::Running) {
            return Err("inactive or duplicate research attempt".into());
        }
        match tool {
            "artifact_publish" => {
                let report = self.reports.last().ok_or("render a report first")?;
                if self.private
                    || report.private
                    || report.stale
                    || !matches!(self.state, State::Complete | State::Partial)
                    || self.publication_attempt.as_ref() == Some(&report.id)
                    || args["title"] != report.title
                    || args["content"] != report.content
                    || !args["diagram"].is_null()
                    || args
                        .get("figures")
                        .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
                {
                    return Err("only an unchanged public report can be published once".into());
                }
                self.check_export()?;
            }
            "bash" => {
                let receipt = self.receipt.as_ref().ok_or("no experiment plan")?;
                if !self.decisions.iter().any(|d| {
                    d.kind == "experiment"
                        && d.scope == self.scope
                        && d.status == "approved"
                        && d.detail == receipt.detail()
                }) || self.commands.len() != receipt.samples.len()
                    || self.budget.in_flight != 0
                {
                    return Err("confirm this plan and settle previous attempts first".into());
                }
                if !receipt.matches_inputs() {
                    return Err(
                        "experiment inputs or environment changed, start a new comparison".into(),
                    );
                }
                let cwd = args["working_dir"].as_str().unwrap_or(&self.cwd);
                if !std::path::Path::new(cwd).is_dir() {
                    return Err("experiment workspace unavailable".into());
                }
                permits_exec(
                    &receipt.plan,
                    args["cmd"].as_str().ok_or("missing command")?,
                    cwd,
                    &self.commands,
                )?;
            }
            "search" => {
                if !self.source_scope.permits_search(args)
                    || ["domains", "exclude_domains"].iter().any(|k| {
                        if *k == "domains" && self.source_scope.restricted() {
                            return false;
                        }
                        args.get(k)
                            .is_some_and(|v| !v.as_array().is_some_and(Vec::is_empty))
                    })
                {
                    return Err("use approved query terms only".into());
                }
            }
            "web_fetch" => {
                let mut url = url::Url::parse(args["url"].as_str().ok_or("missing URL")?)
                    .map_err(|_| "invalid URL")?;
                url.set_fragment(None);
                if !matches!(url.scheme(), "https" | "http")
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || !self.permits_locator(url.as_str())
                {
                    return Err("invalid or excluded URL".into());
                }
            }
            "file_read" | "grep" | "find" | "ctx_search" => {
                if self.sources.iter().any(|s| s.excluded && s.private) {
                    return Err("local material excluded from this study".into());
                }
            }
            "session_set_mode" => {}
            _ => return Err("not available inside a research study".into()),
        }
        self.budget
            .reserve(tool, args, chrono::Utc::now().timestamp_millis())?;
        self.calls.insert(id.to_owned());
        if tool == "bash" {
            self.commands
                .push(args["cmd"].as_str().unwrap_or_default().to_owned());
        }
        if publish {
            self.publication_attempt = self.reports.last().map(|r| r.id.clone());
            self.publication_call = Some(id.into());
        } else {
            self.private |= !matches!(tool, "search" | "web_fetch" | "session_set_mode");
        }
        Ok(())
    }
    // Only the store's explicit rollback can release an attempt. A lost reply
    // or a late error for an older call does not establish non-publication.
    pub fn publication_rolled_back(&mut self, id: &str) {
        if self.publication_call.as_deref() == Some(id) {
            self.publication_attempt = None;
            self.publication_call = None;
        }
    }
    pub fn finish_call(&mut self, generation: u64, id: &str, tool: &str, output: Option<&Value>) {
        let current = self.settle(generation);
        if tool == "bash" {
            let Some(r) = self.receipt.as_mut() else {
                return;
            };
            let Some(cmd) = self.commands.get(r.samples.len()) else {
                return;
            };
            let raw = output.unwrap_or(&Value::Null);
            let stdout = raw["stdout"].as_str().unwrap_or_default();
            let value = match r.plan.metric.as_str() {
                "duration_ms" => raw["duration_ms"].as_f64(),
                "bytes" => Some(stdout.len() as f64),
                name => serde_json::from_str::<Value>(stdout.trim())
                    .ok()
                    .and_then(|v| v.as_f64().or_else(|| v[name].as_f64())),
            };
            let versions = super::experiment::input_versions(&r.plan);
            let environment = super::experiment::environment();
            let valid = current
                && environment == r.environment
                && versions.as_ref() == Ok(&r.versions)
                && raw["success"] == true
                && raw["truncated"] != true
                && raw["stdout"].is_string()
                && value.is_some();
            self.logs.insert(id.into(), raw.clone());
            r.samples.push(Sample {
                command: cmd.clone(),
                cwd: self.cwd.clone(),
                inputs: versions.unwrap_or_default(),
                environment,
                elapsed_ms: raw["duration_ms"].as_u64().unwrap_or_default(),
                exit_code: raw["exit_code"]
                    .as_i64()
                    .and_then(|n| i32::try_from(n).ok()),
                failure: (!valid).then(|| "interrupted, incomplete or failed measurement".into()),
                simulated: false,
                value,
                log_ref: id.into(),
            });
            if let Ok(result) = r.compare() {
                let summary = format!("{result:?} · {}", serde_json::json!(&r));
                self.observe(
                    "experiment",
                    id,
                    &serde_json::json!({"summary":summary,"id":self.study_id}),
                );
            }
        } else if current {
            if let Some(value) = output {
                self.observe(tool, id, value);
            }
        }
    }
}
#[cfg(test)]
mod tests;

use super::state::{id, Kind, Report, State, Study};
use std::fmt::Write;
impl Study {
    // Session ownership and lease were checked by the RPC. A file can have
    // disappeared or become unreadable since the report was rendered.
    pub(super) fn check_export(&self) -> Result<(), String> {
        for f in self.findings.iter().filter(|f| !f.stale) {
            for key in f.dependencies.iter().chain(&f.counterevidence) {
                if self
                    .findings
                    .iter()
                    .any(|other| other.id == *key && !other.stale)
                {
                    continue;
                }
                let source = self
                    .sources
                    .iter()
                    .find(|s| s.id == *key && !s.excluded && !s.superseded && !s.lead_only)
                    .ok_or("citation unavailable")?;
                let locator = &source.locator;
                let allowed = if !source.private {
                    self.permits_locator(locator)
                } else if locator.starts_with("attachment:///") {
                    source.observed_ms.is_some() && !source.digest.is_empty()
                } else if locator == &format!("experiment:///{}", self.study_id) {
                    self.receipt.as_ref().is_some_and(|r| {
                        r.compare().is_ok()
                            && r.samples
                                .iter()
                                .all(|sample| self.logs.contains_key(&sample.log_ref))
                    })
                } else {
                    let path = std::path::Path::new(locator);
                    path.is_absolute()
                        && path.is_file()
                        && crate::builtin_tools::FileReadTool::can_read_saved_text(
                            path,
                            &source.excerpt,
                        )
                        && path.canonicalize().is_ok_and(|original| original == path)
                        && std::fs::File::open(path).is_ok()
                };
                if !allowed {
                    return Err("report evidence is no longer authorized or available".into());
                }
            }
        }
        Ok(())
    }
    pub fn report(&mut self, title: String) -> Result<(), String> {
        if !self.findings.iter().any(|f| !f.stale) {
            return Err("no current findings".into());
        }
        let mut body = format!("# {title}\n\n{}\n", self.brief);
        let mut partial = false;
        let mut cited_experiment = false;
        for q in &self.questions {
            let _ = writeln!(body, "\n## {}", q.text);
            let mut found = false;
            for f in self
                .findings
                .iter()
                .filter(|f| f.question_id == q.id && !f.stale)
            {
                found = true;
                partial |= matches!(f.kind, Kind::Insufficient | Kind::Disputed);
                let _ = writeln!(body, "\n[{}] {:?} · {}", f.id, f.kind, f.text);
                for (label, refs) in [
                    ("Evidence", &f.dependencies),
                    ("Counterevidence", &f.counterevidence),
                ] {
                    for key in refs {
                        if let Some(s) = self
                            .sources
                            .iter()
                            .find(|s| s.id == *key && !s.excluded && !s.lead_only && !s.superseded)
                        {
                            cited_experiment |=
                                s.locator == format!("experiment:///{}", self.study_id);
                            let _ = writeln!(
                                body,
                                "- {label} [{}] {} · {} · SHA256 {}\n  > {}",
                                s.id,
                                s.title,
                                s.locator,
                                s.digest,
                                s.excerpt.replace('\n', "\n  > ")
                            );
                        } else if self.findings.iter().any(|x| x.id == *key && !x.stale) {
                            let _ = writeln!(body, "- {label} [{key}]");
                        } else {
                            return Err("citation no longer available".into());
                        }
                    }
                }
            }
            if !found {
                body.push_str("\nInsufficient evidence.\n");
                partial = true
            }
        }
        if let Some(receipt) = self.receipt.as_ref().filter(|_| cited_experiment) {
            partial = true;
            let result = receipt
                .compare()
                .map(|observed| observed.to_string())
                .unwrap_or_else(|reason| format!("Unverified: {reason}"));
            let _ = writeln!(
                body,
                "\n## Experiment\n{result}\nNo winner established.\n\n```json\n{}\n```",
                serde_json::to_string_pretty(receipt).map_err(|e| e.to_string())?
            );
        }
        for prior in &mut self.reports {
            prior.stale = true;
        }
        self.reports.push(Report {
            id: id(),
            title,
            content: body,
            stale: false,
            private: self.private || self.receipt.is_some(),
        });
        self.state = if partial {
            State::Partial
        } else {
            State::Complete
        };
        Ok(())
    }
}

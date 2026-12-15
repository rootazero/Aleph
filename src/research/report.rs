use super::state::{id, Kind, Report, State, Study};
use std::fmt::Write;
impl Study {
    pub fn report(&mut self, title: String) -> Result<(), String> {
        if !self.findings.iter().any(|f| !f.stale) {
            return Err("no current findings".into());
        }
        let mut body = format!("# {title}\n\n{}\n", self.brief);
        let mut partial = false;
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
        if let Some(receipt) = &self.receipt {
            let result = receipt.compare();
            partial |= result.is_err();
            let _ = writeln!(
                body,
                "\n## Experiment\n{result:?}\n{}",
                serde_json::to_string_pretty(receipt).map_err(|e| e.to_string())?
            );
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

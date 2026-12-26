//! Mid-run trajectory resume configuration.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum RecoveryKind {
    Chat,
    Child,
    Task,
    Team,
    Swarm,
    Workflow,
    Wakeup,
    Tool,
    Unknown,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
pub enum ResumeMode {
    #[serde(rename = "A")]
    Wait,
    #[serde(rename = "B")]
    Safe,
    #[serde(rename = "C")]
    Automatic,
}

impl ResumeConfig {
    pub fn mode(&self, kind: RecoveryKind) -> ResumeMode {
        self.by_kind.get(&kind).copied().unwrap_or(ResumeMode::Safe)
    }
}

/// `[resume]` config section — boot-scan auto-resume of interrupted runs.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ResumeConfig {
    #[serde(default)]
    pub by_kind: BTreeMap<RecoveryKind, ResumeMode>,

    /// Automatic execution only. Reading, repair and explicit continuation remain available.
    #[serde(default = "default_resume_enabled")]
    pub enabled: bool,

    /// Publish protected recovery copies independently of automatic execution.
    #[serde(default = "default_resume_enabled")]
    pub replica_enabled: bool,

    /// Hold automatic execution at this age (default: 86400 = 24h).
    #[serde(default = "default_resume_max_age_secs")]
    pub max_age_secs: u64,

    /// Hold automatic execution after this many consecutive attempts (default: 3).
    #[serde(default = "default_resume_max_attempts")]
    pub max_attempts: u32,

    /// Cap simultaneous resumes to protect the freshly-booted process and
    /// provider rate limits (default: 2). One permit pool bounds the boot
    /// scan's fan-out (`ResumeCoordinator::launch_resume`) and on-demand
    /// `agent.resume` alike; a permit spans one candidate's boundary repair
    /// and its re-trigger.
    ///
    /// Lowered from 4 with the fan-out (spec §8.1): until then the knob
    /// bounded only `retrigger`, and the scan itself was serial, so
    /// contention never occurred and the 4 carried no evidence.
    #[serde(default = "default_resume_max_concurrent")]
    pub max_concurrent: usize,
}

const fn default_resume_enabled() -> bool {
    true
}

const fn default_resume_max_age_secs() -> u64 {
    86_400
}

const fn default_resume_max_attempts() -> u32 {
    3
}

const fn default_resume_max_concurrent() -> usize {
    2
}

impl Default for ResumeConfig {
    fn default() -> Self {
        Self {
            enabled: default_resume_enabled(),
            by_kind: BTreeMap::new(),
            replica_enabled: true,
            max_age_secs: default_resume_max_age_secs(),
            max_attempts: default_resume_max_attempts(),
            max_concurrent: default_resume_max_concurrent(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let c = ResumeConfig::default();
        assert!(c.enabled);
        assert_eq!(c.max_age_secs, 86_400);
        assert_eq!(c.max_attempts, 3);
        assert_eq!(c.max_concurrent, 2);
    }

    #[test]
    fn serde_with_missing_fields_uses_defaults() {
        let parsed: ResumeConfig = toml::from_str("").unwrap();
        assert!(parsed.enabled);
        assert!(parsed.replica_enabled);
        assert_eq!(parsed.max_attempts, 3);
    }

    #[test]
    fn serde_round_trip() {
        let c = ResumeConfig {
            enabled: false,
            by_kind: BTreeMap::new(),
            replica_enabled: true,
            max_age_secs: 100,
            max_attempts: 9,
            max_concurrent: 1,
        };
        let toml = toml::to_string(&c).unwrap();
        let back: ResumeConfig = toml::from_str(&toml).unwrap();
        assert!(!back.enabled);
        assert!(back.replica_enabled);
        assert_eq!(back.max_age_secs, 100);
        assert_eq!(back.max_attempts, 9);
        assert_eq!(back.max_concurrent, 1);
    }
}

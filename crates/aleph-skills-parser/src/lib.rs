//! Shared SKILL.md parsing and the pure predicates used by its callers.

pub mod cc_tool_aliases;
pub mod frontmatter;
pub mod guard;
pub mod manifest;
pub mod unicode;

use aleph_skills_provider_ipc::domain;
use yaml_serde as yaml;

use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{GroupRevision, GroupRuntime, GroupView, TOOL_NAME};
use crate::config::{Config, GroupDefinition, GroupId, GroupMember};
use crate::error::{AlephError, Result};
use crate::tools::descriptor::{ReplayPolicy, ToolCapabilityDescriptor, ToolKind, ToolSource};
use crate::tools::handlers::ToolHandler;
use crate::tools::registry::{RegistrationHandle, ToolHandlerRegistry};
use crate::tools::service::{ToolDefinition, ToolError, ToolOutput};
use crate::ConfigPatcher;

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    List,
    Get {
        id: GroupId,
    },
    Put {
        id: GroupId,
        expected_revision: Option<GroupRevision>,
        definition: GroupDefinition,
    },
    Start {
        id: GroupId,
        expected_revision: GroupRevision,
    },
    Stop {
        id: GroupId,
        expected_revision: GroupRevision,
    },
    Retry {
        id: GroupId,
        expected_revision: GroupRevision,
    },
    Move {
        member: GroupMember,
        from: GroupId,
        from_revision: GroupRevision,
        to: GroupId,
        to_revision: GroupRevision,
    },
    Delete {
        id: GroupId,
        expected_revision: GroupRevision,
    },
}

impl Request {
    fn apply(self, runtime: &GroupRuntime, config: &mut Config) -> Result<Option<GroupId>> {
        match self {
            Self::List | Self::Get { .. } => unreachable!("read requests bypass config edits"),
            Self::Put {
                id,
                expected_revision,
                definition,
            } => {
                match (
                    config.capability_groups.contains_key(&id),
                    expected_revision,
                ) {
                    (true, Some(revision)) => runtime.require_revision(&id, &revision)?,
                    (false, None) => {}
                    (true, None) => {
                        return Err(AlephError::invalid_config(format!(
                            "Existing capability group {id} requires its expected revision"
                        )));
                    }
                    (false, Some(_)) => return Err(missing(&id)),
                }
                config.capability_groups.insert(id, definition);
            }
            Self::Start {
                id,
                expected_revision,
            } => {
                existing(config, runtime, &id, &expected_revision)?.enabled = true;
            }
            Self::Stop {
                id,
                expected_revision,
            } => {
                existing(config, runtime, &id, &expected_revision)?.enabled = false;
            }
            Self::Retry {
                id,
                expected_revision,
            } => {
                existing(config, runtime, &id, &expected_revision)?;
                return Ok(Some(id));
            }
            Self::Move {
                member,
                from,
                from_revision,
                to,
                to_revision,
            } => {
                if from == to {
                    return Err(AlephError::invalid_config(
                        "Source and destination capability groups must differ",
                    ));
                }
                if !existing(config, runtime, &from, &from_revision)?
                    .members
                    .remove(&member)
                {
                    return Err(AlephError::invalid_config(format!(
                        "Capability group {from} does not contain {member}"
                    )));
                }
                existing(config, runtime, &to, &to_revision)?
                    .members
                    .insert(member);
            }
            Self::Delete {
                id,
                expected_revision,
            } => {
                if existing(config, runtime, &id, &expected_revision)?.enabled {
                    return Err(AlephError::invalid_config(format!(
                        "Stop capability group {id} before deleting it"
                    )));
                }
                config.capability_groups.remove(&id);
            }
        }
        Ok(None)
    }
}

fn existing<'a>(
    config: &'a mut Config,
    runtime: &GroupRuntime,
    id: &GroupId,
    revision: &GroupRevision,
) -> Result<&'a mut GroupDefinition> {
    let definition = config
        .capability_groups
        .get_mut(id)
        .ok_or_else(|| missing(id))?;
    runtime.require_revision(id, revision)?;
    Ok(definition)
}

fn missing(id: &GroupId) -> AlephError {
    AlephError::invalid_config(format!("Unknown capability group {id}"))
}

struct GroupTool {
    runtime: Arc<GroupRuntime>,
    patcher: Arc<ConfigPatcher>,
    definition: ToolDefinition,
}

impl GroupTool {
    async fn run(&self, request: Request) -> Result<Value> {
        match request {
            Request::List => Ok(json!({ "groups": self.runtime.views().await })),
            Request::Get { id } => {
                let group: GroupView = self
                    .runtime
                    .views()
                    .await
                    .into_iter()
                    .find(|group| group.id == id)
                    .ok_or_else(|| missing(&id))?;
                Ok(json!({ "group": group }))
            }
            mutation => {
                let groups = self
                    .patcher
                    .edit_capability_groups(|runtime, config| mutation.apply(runtime, config))
                    .await?;
                Ok(json!({ "groups": groups }))
            }
        }
    }
}

#[async_trait]
impl ToolHandler for GroupTool {
    fn definition(&self) -> ToolDefinition {
        self.definition.clone()
    }

    async fn invoke(&self, input: Value) -> std::result::Result<ToolOutput, ToolError> {
        use crate::tools::turn_context::current_turn_context;
        if current_turn_context().is_some_and(|context| !context.caller_is_operator()) {
            return Err(ToolError::PermissionDenied {
                name: TOOL_NAME.into(),
                reason: "Capability group management requires the operator role".into(),
            });
        }
        let request =
            serde_json::from_value(input).map_err(|error| ToolError::ValidationFailed {
                name: TOOL_NAME.into(),
                cause: error.to_string(),
            })?;
        let value = self
            .run(request)
            .await
            .map_err(|error| ToolError::Execution {
                name: TOOL_NAME.into(),
                cause: error.to_string(),
            })?;
        Ok(ToolOutput {
            value,
            metadata: Default::default(),
        })
    }
}

pub fn register_tool(
    registry: &ToolHandlerRegistry,
    runtime: Arc<GroupRuntime>,
    patcher: Arc<ConfigPatcher>,
) -> std::result::Result<RegistrationHandle, ToolError> {
    let descriptor = ToolCapabilityDescriptor {
        name: TOOL_NAME.into(),
        kind: ToolKind::default(),
        schema_version: 1,
        description: "Discover and manage capability groups. List or get the current revision before editing. Stop members under their current assignment and wait for cleanup before moving or removing them.".into(),
        input_schema: json!(schemars::schema_for!(Request)),
        source: ToolSource::Builtin,
        services: Vec::new(),
        replay_policy: ReplayPolicy::Unsafe,
        requires_confirmation: false,
        idempotent: false,
        concurrent_safe: false,
        max_duration_ms: None,
        revision: 0,
        implementation_contract: None,
    };
    let definition = ToolDefinition::from_descriptor(&descriptor);
    registry.register(
        descriptor,
        Arc::new(GroupTool {
            runtime,
            patcher,
            definition,
        }),
    )
}

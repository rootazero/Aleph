//! Session-local high water marks. The file and binding remain the only durable state.
use super::{plan_snapshot_dto, scratchpad_registry, ScratchpadSnapshot};
use crate::error::{AlephError, Result};
use crate::gateway::{GatewayEventBus, GatewayEventFrame};
use crate::sync_primitives::Mutex;
use aleph_protocol::plan::{PlanChanged, PlanSnapshot, PlanStamp, PLAN_CHANGED_TOPIC};
use std::{collections::HashMap, sync::LazyLock};

static INSTANCE: LazyLock<String> = LazyLock::new(|| uuid::Uuid::new_v4().to_string());
#[derive(Default)]
struct Revisions {
    sessions: HashMap<String, u64>,
    // New incarnations must sort after every stamp retired by this process.
    floor: u64,
}
static REVISIONS: LazyLock<Mutex<Revisions>> = LazyLock::new(Default::default);

pub(crate) fn registration() -> crate::capability::owned_resource::OwnedResource {
    use crate::capability::owned_resource::{
        OwnedResource, ResourceAudience, ResourceContract, ResourceOrder, ResourceSource,
    };
    static SCHEMA: LazyLock<serde_json::Value> = LazyLock::new(|| {
        serde_json::json!({
            "contract_version":1, "read":"chat.history", "write":"scratchpad", "write_scope":"authorized_run",
            "topic":PLAN_CHANGED_TOPIC, "snapshot":"PlanSnapshot", "clear":null,
            "actions":["initialize","read","set_objective","set_plan","start_item","complete_item","append_note","request_approval","clear"]
        })
    });
    static CONTRACT: LazyLock<ResourceContract> = LazyLock::new(|| {
        let mut contract = ResourceContract::operator(&SCHEMA, ResourceOrder::SessionPlan);
        contract.audience = ResourceAudience::MemberAndOperator;
        contract
    });
    OwnedResource::new(
        crate::capability::descriptor::CapabilityId {
            namespace: "aleph/chat".into(),
            name: "plan".into(),
        },
        &CONTRACT,
        ResourceSource::Static,
    )
}

pub(super) fn visible(snapshot: &ScratchpadSnapshot) -> Option<PlanSnapshot> {
    (snapshot.objective.is_some() || !snapshot.items.is_empty())
        .then(|| plan_snapshot_dto(snapshot))
}

pub(super) fn stamp(session: &str) -> PlanStamp {
    let mut revisions = REVISIONS.lock().unwrap_or_else(|e| e.into_inner());
    let floor = revisions.floor;
    PlanStamp {
        instance_id: INSTANCE.clone(),
        revision: *revisions.sessions.entry(session.into()).or_insert(floor),
    }
}

pub(crate) fn forget(session: &str) {
    let mut revisions = REVISIONS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(last) = revisions.sessions.remove(session) {
        revisions.floor = revisions.floor.max(last.saturating_add(1));
    }
}

pub(crate) async fn read_committed(session: &str) -> Result<PlanChanged> {
    let _guards = scratchpad_registry::lock(session, None).await;
    let plan = super::read_bound(session).await?.as_ref().and_then(visible);
    Ok(PlanChanged {
        session_key: session.into(),
        plan_stamp: stamp(session),
        plan,
    })
}

/// The caller retains all path locks until the frame has entered the broadcast queue.
pub(super) fn record(
    bus: Option<&GatewayEventBus>,
    session: &str,
    plan: Option<&PlanSnapshot>,
) -> Result<()> {
    let revision = {
        let mut revisions = REVISIONS.lock().unwrap_or_else(|e| e.into_inner());
        let floor = revisions.floor;
        let revision = revisions.sessions.entry(session.into()).or_insert(floor);
        *revision = revision
            .checked_add(1)
            .ok_or_else(|| AlephError::other("Plan revision exhausted".to_owned()))?;
        *revision
    };
    if let Some(bus) = bus {
        publish_committed(
            bus,
            PlanChanged {
                session_key: session.into(),
                plan_stamp: PlanStamp {
                    instance_id: INSTANCE.clone(),
                    revision,
                },
                plan: plan.cloned(),
            },
        )?;
    }
    Ok(())
}

fn publish_committed(bus: &GatewayEventBus, change: PlanChanged) -> Result<()> {
    bus.publish_frame(&GatewayEventFrame::PlanChanged(change))
        .map_err(|e| {
            AlephError::other(format!("Plan saved, delivery failed: {e}. Reload history."))
        })?;
    Ok(())
}

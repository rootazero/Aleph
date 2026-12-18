//! Model-only delivery witnesses. The event already holds the visible text.
//! Never duplicate a body here or turn a preview into an original.
use super::{ToolOutput, ToolResultSource, ToolResultStore, ToolSourceGap, RESULT_CAPTURE};
use crate::context::fabric::{
    ContextCapabilityMode, ContextMode, ContextOwner, ContextPhase, PolicySnapshot,
};
use aleph_slot_api::tool::ToolModelDelivery;
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Clone, Default)]
pub(super) struct Capture {
    admission: Option<String>,
    reminder_bytes: usize,
    replaced: bool,
    visible: Option<[u8; 32]>,
}

fn admission_key(policy: &PolicySnapshot, producer: &str) -> String {
    policy.cache_key(&policy.session_id, producer, "tool-admission-v1")
}

fn eligible(policy: &PolicySnapshot, key: &str) -> bool {
    policy.mode != ContextMode::Off
        && policy.owners.iter().any(|(owner, mode, phases)| {
            owner == key
                && phases.contains(&ContextPhase::Admission)
                && !matches!(
                    mode,
                    ContextCapabilityMode::Builtin | ContextCapabilityMode::Observer
                )
        })
}

pub(crate) fn admitted(policy: Option<&PolicySnapshot>, owner: &ContextOwner, text: &str) {
    let Some(policy) = policy else { return };
    let producer = match owner {
        ContextOwner::Plugin(key) if eligible(policy, key) => format!("plugin:{key}"),
        ContextOwner::Builtin | ContextOwner::BuiltinFallback { .. }
            if policy.mode == ContextMode::BuiltinAllowed =>
        {
            "builtin".into()
        }
        _ => return,
    };
    let _ = RESULT_CAPTURE.try_with(|frame| {
        let body = frame.body.borrow();
        let Some(Ok(source)) = body.as_ref() else {
            return;
        };
        if text != source.text {
            let mut capture = frame.delivery.borrow_mut();
            capture.admission = Some(admission_key(policy, &producer));
            capture.visible = Some(Sha256::digest(text).into());
        }
    });
}

pub(crate) fn replacement(text: &str) {
    let _ = RESULT_CAPTURE.try_with(|frame| {
        let bound = matches!(*frame.body.borrow(), Some(Ok(_)));
        super::discard_replaced_source();
        if bound {
            *frame.delivery.borrow_mut() = Capture {
                replaced: true,
                visible: Some(Sha256::digest(text).into()),
                ..Default::default()
            };
        }
    });
}

pub(crate) fn wrapped(text: &str, original_bytes: usize) {
    let _ = RESULT_CAPTURE.try_with(|frame| {
        let mut capture = frame.delivery.borrow_mut();
        let Some(prefix) = text.len().checked_sub(original_bytes) else {
            return;
        };
        let Some(body) = text.get(prefix..) else {
            return;
        };
        if capture
            .visible
            .is_some_and(|digest| digest != <[u8; 32]>::from(Sha256::digest(body)))
        {
            return;
        }
        capture.reminder_bytes = prefix;
        capture.visible = Some(Sha256::digest(text).into());
    });
}

fn binding(
    session: &str,
    call: &str,
    tool: &str,
    output: &ToolOutput,
    delivery: &ToolModelDelivery,
) -> Option<String> {
    let mut digest = Sha256::new();
    digest.update(
        serde_json::to_vec(&(
            "model-delivery-v1",
            session,
            call,
            tool,
            &output.metadata.source,
            &output.metadata.linked_sources,
            &delivery.admission,
            delivery.reminder_bytes,
            delivery.replaced,
        ))
        .ok()?,
    );
    digest.update(output.value.as_str()?);
    Some(hex::encode(digest.finalize()))
}

impl Capture {
    pub(super) fn seal(
        self,
        session: &str,
        call: &str,
        tool: &str,
        output: &ToolOutput,
    ) -> Option<ToolModelDelivery> {
        let visible = self.visible?;
        match (&output.metadata.source, self.replaced) {
            (Some(ToolResultSource::Archived(_)), false) => (),
            (Some(ToolResultSource::Gap(ToolSourceGap::Protected)), true) => (),
            _ => return None,
        }
        let text = output.value.as_str()?;
        if visible != <[u8; 32]>::from(Sha256::digest(text))
            || ToolResultStore::protected_body(text)
        {
            return None;
        }
        let mut delivery = ToolModelDelivery {
            admission: self.admission,
            reminder_bytes: self.reminder_bytes,
            replaced: self.replaced,
            binding: String::new(),
        };
        delivery.binding = binding(session, call, tool, output, &delivery)?;
        Some(delivery)
    }
}

/// Layer 3 runs after capture. Rebind only its own replacement of a verified
/// rendering. A shortened prefix is no longer a complete Hook reminder.
pub(crate) fn apply_spill(
    session: &str,
    output: &mut ToolOutput,
    spill: crate::tools::turn_budget::SpillInstruction,
    store: Option<&ToolResultStore>,
    recovery: super::RecoveryTools,
) {
    let call = &spill.call_id;
    let tool = &spill.tool_name;
    let mut delivery = output.metadata.model_delivery.take().filter(|d| {
        output.value.as_str() == Some(spill.original_text.as_str())
            && binding(session, call, tool, output, d).as_ref() == Some(&d.binding)
    });
    let text = super::spill_replacement(store, call, tool, &spill.original_text, recovery);
    if let Some(d) = &mut delivery {
        if !spill
            .original_text
            .get(..d.reminder_bytes)
            .is_some_and(|prefix| text.starts_with(prefix))
        {
            d.reminder_bytes = 0;
        }
    }
    output.value = Value::String(text);
    output.metadata.model_delivery = delivery.and_then(|mut d| {
        d.binding = binding(session, call, tool, output, &d)?;
        Some(d)
    });
}

/// Called only for paired model rows, after checking every archived object.
pub(crate) fn render(
    session: &str,
    call: &str,
    tool: &str,
    output: &ToolOutput,
    original: Option<&Value>,
    policy: Option<&PolicySnapshot>,
) -> Option<Value> {
    let delivery = output.metadata.model_delivery.as_ref()?;
    if binding(session, call, tool, output, delivery)? != delivery.binding {
        return None;
    }
    let text = output.value.as_str()?;
    if ToolResultStore::protected_body(text) {
        return None;
    }
    if delivery.replaced {
        return (original.is_none()
            && delivery.admission.is_none()
            && output.metadata.source == Some(ToolResultSource::Gap(ToolSourceGap::Protected))
            && output.metadata.linked_sources.is_empty())
        .then(|| output.value.clone());
    }
    let original = original?;
    if let (Some(key), Some(policy)) = (&delivery.admission, policy) {
        if (policy.mode == ContextMode::BuiltinAllowed && admission_key(policy, "builtin") == *key)
            || policy.owners.iter().any(|(owner, _, _)| {
                eligible(policy, owner) && admission_key(policy, &format!("plugin:{owner}")) == *key
            })
        {
            return Some(output.value.clone());
        }
    }
    if delivery.reminder_bytes == 0 {
        return None;
    }
    let prefix = text.get(..delivery.reminder_bytes)?;
    Some(Value::String(format!(
        "{prefix}{}",
        crate::providers::message::value_as_model_text(original)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::result_processing::{capture_scoped_source, with_result_source};
    use crate::tools::result_store::install_test_tool_result_store;

    #[tokio::test]
    async fn view_model_delivery_spill_keeps_the_original_policy_and_rejects_substitution() {
        use crate::tools::turn_budget::SpillInstruction;
        let session = "delivery-spill";
        let store = ToolResultStore::for_session(&install_test_tool_result_store(), session);
        let mut policy = PolicySnapshot {
            session_id: session.into(),
            session_epoch: 0,
            policy_version: 1,
            mode: ContextMode::BuiltinAllowed,
            authorization_version: "issued".into(),
            owners: vec![(
                "p".into(),
                ContextCapabilityMode::Replace,
                vec![ContextPhase::Admission],
            )],
        };
        let raw = Value::String("original".into());
        let text = "admitted ".repeat(3000);
        let (result, _) =
            with_result_source(Some(store.clone()), session, "call", "probe", async {
                capture_scoped_source("call", "probe", &raw);
                admitted(Some(&policy), &ContextOwner::Plugin("p".into()), &text);
                (
                    Ok(ToolOutput {
                        value: Value::String(text.clone()),
                        metadata: Default::default(),
                    }),
                    None,
                )
            })
            .await;
        let mut output = result.unwrap();
        let mut forged = output.clone();
        forged.value = Value::String("substituted".into());
        for result in [&mut output, &mut forged] {
            let spill = SpillInstruction {
                call_id: "call".into(),
                tool_name: "probe".into(),
                original_text: result.value.as_str().unwrap().into(),
            };
            apply_spill(
                session,
                result,
                spill,
                None,
                super::super::RecoveryTools::ALL,
            );
        }
        assert!(forged.metadata.model_delivery.is_none());
        assert!(output.value.as_str().unwrap().len() < text.len());
        let read = |policy: &PolicySnapshot| {
            render(session, "call", "probe", &output, Some(&raw), Some(policy))
        };
        assert_eq!(read(&policy), Some(output.value.clone()));
        policy.authorization_version = "reissued".into();
        assert!(read(&policy).is_none());
        policy.authorization_version = "issued".into();
        policy.mode = ContextMode::Off;
        assert!(read(&policy).is_none());
    }

    #[tokio::test]
    async fn view_model_delivery_rejects_untrusted_protected_or_modified_results() {
        let session = "delivery-binding";
        let store = ToolResultStore::for_session(&install_test_tool_result_store(), session);
        for visible in [
            "safe",
            "<thinking>hidden</thinking>",
            r#"{"password":"hidden"}"#,
        ] {
            let (result, _) =
                with_result_source(Some(store.clone()), session, "call", "probe", async {
                    capture_scoped_source("call", "probe", &Value::String("discarded".into()));
                    replacement(visible);
                    (
                        Ok(ToolOutput {
                            value: Value::String(visible.into()),
                            metadata: Default::default(),
                        }),
                        None,
                    )
                })
                .await;
            let output = result.unwrap();
            let read = |output: &ToolOutput| render(session, "call", "probe", output, None, None);
            if visible != "safe" {
                assert!(read(&output).is_none());
                continue;
            }
            assert_eq!(read(&output), Some(Value::String("safe".into())));
            assert!(render("foreign", "call", "probe", &output, None, None).is_none());
            assert!(render(session, "other", "probe", &output, None, None).is_none());
            assert!(render(session, "call", "other", &output, None, None).is_none());
            let mut changed = output.clone();
            changed.value = Value::String("discarded".into());
            assert!(read(&changed).is_none());
            for gap in [
                ToolSourceGap::Protected,
                ToolSourceGap::Unavailable,
                ToolSourceGap::Unbound,
                ToolSourceGap::Duplicate,
            ] {
                let mut copy = output.clone();
                copy.metadata.source_gap(gap);
                assert!(read(&copy).is_none());
            }
            let (untrusted, _) =
                with_result_source(Some(store.clone()), session, "call", "probe", async {
                    super::super::discard_replaced_source();
                    (Ok(output), None)
                })
                .await;
            assert!(read(&untrusted.unwrap()).is_none());
        }
    }
}

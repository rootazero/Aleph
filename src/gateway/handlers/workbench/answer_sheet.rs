use super::{Access, Error, Store};
use crate::{
    session::events::SessionEventRecord,
    workbench::{
        answer::{message_seq, visible_series, AnswerOrigin, AnswerSheet},
        Commit,
    },
};
use aleph_protocol::workbench::{answer::ChatAnswer, ResourceKey, ResourceKind, Revision};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[cfg(test)]
pub(super) mod tests;

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Source {
    source_seq: String,
    run_id: String,
    block_id: String,
    revision: Revision,
    series_id: String,
}

impl From<AnswerOrigin> for Source {
    fn from(origin: AnswerOrigin) -> Self {
        Self {
            source_seq: origin.assistant_seq,
            run_id: origin.run_id,
            block_id: origin.block_id,
            revision: origin.revision,
            series_id: origin.series,
        }
    }
}

pub(super) struct Verified {
    source: Source,
    answer: ChatAnswer,
}

impl Source {
    pub(super) fn resolve(
        &self,
        events: &[SessionEventRecord],
        access: &Access,
        instance: &str,
    ) -> Result<Verified, Error> {
        let seq = message_seq(instance, &self.source_seq)?;
        let answer = super::super::chat::stamped_answer(
            events,
            seq,
            &self.run_id,
            &access.subject,
            &access.session,
            instance,
        )
        .ok_or(Error::Denied)?;
        if answer.revision != self.revision || answer.block.id != self.block_id {
            return Err(Error::Denied);
        }
        let answer = ChatAnswer {
            session_key: access.session.clone(),
            answer,
        };
        visible_series(&answer, &self.series_id)?;
        Ok(Verified {
            source: self.clone(),
            answer,
        })
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Target {
    Message { source: Source },
    Sheet { key: ResourceKey },
}

struct CopyRequest {
    request_id: String,
    factor: Option<u64>,
}

pub(super) struct Request {
    pub(super) session: String,
    pub(super) instance: String,
    target: Target,
    copy: Option<CopyRequest>,
}

impl Request {
    pub(super) fn parse(method: &str, mut params: Value) -> Result<Self, Error> {
        let fields = params.as_object_mut().ok_or(Error::Invalid)?;
        let Some(Value::String(session)) = fields.remove("session") else {
            return Err(Error::Invalid);
        };
        let Some(Value::String(instance)) = fields.remove("session_instance") else {
            return Err(Error::Invalid);
        };
        let copy = match method {
            "workbench.list" => None,
            "workbench.create" => {
                let Some(Value::String(request_id)) = fields.remove("request_id") else {
                    return Err(Error::Invalid);
                };
                let factor = fields
                    .remove("factor")
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|_| Error::Invalid)?;
                Some(CopyRequest { request_id, factor })
            }
            _ => return Err(Error::Invalid),
        };
        let target = serde_json::from_value(params).map_err(|_| Error::Invalid)?;
        match &target {
            Target::Message { source } => {
                message_seq(&instance, &source.source_seq)?;
            }
            Target::Sheet { key }
                if copy.is_none()
                    && key.session == session
                    && key.kind == ResourceKind::Sheet
                    && !instance.trim().is_empty() => {}
            _ => return Err(Error::Invalid),
        }
        Ok(Self {
            session,
            instance,
            target,
            copy,
        })
    }

    pub(super) fn source(&self, db: &Store, access: &Access) -> Result<Option<Source>, Error> {
        match &self.target {
            Target::Message { source } => Ok(Some(source.clone())),
            Target::Sheet { key } => Ok(db
                .answer_sheet_origin(access, &self.instance, key)?
                .map(Into::into)),
        }
    }

    pub(super) fn verify(
        &self,
        source: &Source,
        events: &[SessionEventRecord],
        access: &Access,
    ) -> Result<Option<Verified>, Error> {
        match source.resolve(events, access, &self.instance) {
            // A sheet alone must not disclose a missing or no longer visible message.
            Err(Error::Denied | Error::Invalid) if matches!(self.target, Target::Sheet { .. }) => {
                Ok(None)
            }
            result => result.map(Some),
        }
    }

    pub(super) fn execute<G, P>(
        &self,
        db: &mut Store,
        access: &Access,
        verified: Option<&Verified>,
        current: impl FnOnce() -> Result<G, Error>,
        pin_source: impl FnOnce() -> Result<P, Error>,
    ) -> Result<Value, Error> {
        // Acquire both only at the Store boundary, after any wait for a writer.
        let current = || Ok((current()?, pin_source()?));
        if let Some(copy) = &self.copy {
            let Verified { source, answer } = verified.ok_or(Error::Denied)?;
            let commit = db.create_answer_sheet(
                access,
                &copy.request_id,
                AnswerSheet {
                    answer,
                    instance: &self.instance,
                    assistant_seq: &source.source_seq,
                    series: &source.series_id,
                    multiplier: copy.factor,
                },
                current,
            )?;
            if let Commit::Written(written) = &commit {
                crate::gateway::event_emitter::workbench::publish(written, None);
            }
            return Ok(serde_json::to_value(commit.receipt())?);
        }
        let _authority = current()?;
        let mut sheets = Vec::new();
        if let Some(Verified { source, .. }) = verified {
            let rows = match &self.target {
                Target::Message { .. } => {
                    db.answer_sheets(access, &self.instance, &source.source_seq)?
                }
                Target::Sheet { key } => db
                    .answer_sheet_origin(access, &self.instance, key)?
                    .map(|origin| (key.clone(), origin))
                    .into_iter()
                    .collect(),
            };
            for (key, origin) in rows {
                let factor = origin.multiplier.as_ref().map(|(_, n)| *n);
                if Source::from(origin) == *source {
                    sheets.push(json!({"key":key,"source":source,"factor":factor}));
                }
            }
        }
        Ok(json!({"session_instance":self.instance,"sheets":sheets}))
    }
}

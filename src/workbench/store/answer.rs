use super::*;
use aleph_protocol::workbench::{
    answer::{AnswerSeries, ChatAnswer, MAX_ANSWER_MULTIPLIER},
    catalog::Component,
    CellValue, Grid,
};
use WorkbenchError::{Denied, Invalid};

#[cfg(test)]
mod tests;

pub(crate) struct AnswerSheet<'a> {
    pub answer: &'a ChatAnswer,
    pub instance: &'a str,
    pub assistant_seq: &'a str,
    pub series: &'a str,
    pub multiplier: Option<u64>,
}

#[derive(Clone, serde::Serialize)]
pub(crate) struct AnswerOrigin {
    pub instance: String,
    pub assistant_seq: String,
    pub run_id: String,
    pub block_id: String,
    pub revision: Revision,
    pub series: String,
    pub multiplier: Option<(String, u64)>,
}

pub(crate) fn message_seq(instance: &str, seq: &str) -> Result<u64> {
    if instance.trim().is_empty()
        || seq.starts_with('0')
        || !seq.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(Invalid);
    }
    seq.parse().map_err(|_| Invalid)
}

pub(crate) fn visible_series<'a>(answer: &'a ChatAnswer, series: &str) -> Result<&'a AnswerSeries> {
    let block = &answer.answer.block;
    let visible = block.components.iter().any(|item| {
        matches!(item, Component::Chart { reference, .. } | Component::Table { reference, .. }
                if reference == series)
    });
    if !visible {
        return Err(Invalid);
    }
    block.series.iter().find(|s| s.id == series).ok_or(Invalid)
}

impl AnswerOrigin {
    pub(super) fn insert(
        &self,
        tx: &Connection,
        session: &str,
        scope: &str,
        resource: &str,
    ) -> Result<()> {
        let (input, factor) = self
            .multiplier
            .as_ref()
            .map(|(id, n)| (Some(id), Some(*n as i64)))
            .unwrap_or_default();
        tx.execute(
            "INSERT INTO answer_sheet_origins(session,scope,resource,instance,assistant_seq,
            run_id,block_id,revision,series,input_id,multiplier) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            params![
                session,
                scope,
                resource,
                self.instance,
                self.assistant_seq,
                self.run_id,
                self.block_id,
                self.revision.0 as i64,
                self.series,
                input,
                factor
            ],
        )?;
        Ok(())
    }
}

impl Store {
    // The caller resolves the stamped history entry for the live owner and holds
    // the session lease. As with import, current guards both replay and commit.
    pub(crate) fn create_answer_sheet<G>(
        &mut self,
        access: &Access,
        request: &str,
        source: AnswerSheet<'_>,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Commit> {
        let AnswerSheet {
            answer,
            instance,
            assistant_seq,
            series,
            multiplier,
        } = source;
        let presented = &answer.answer;
        if !self.source_access.sheets
            || answer.session_key != access.session
            || presented.session_instance != instance
        {
            return Err(Denied);
        }
        message_seq(instance, assistant_seq)?;
        let block = &presented.block;
        if !block.complete || !answer.is_valid() {
            return Err(Invalid);
        }
        let selected = visible_series(answer, series)?;
        let multiplier = match (&selected.multiplier, multiplier) {
            (Some(id), Some(n)) if n <= MAX_ANSWER_MULTIPLIER => Some((id.clone(), n)),
            (None, None) => None,
            _ => return Err(Invalid),
        };
        // AnswerBlock::validate bounds every row for the largest allowed factor.
        let factor = multiplier.as_ref().map_or(1, |(_, n)| *n as i64);
        let mut grid = Grid {
            rows: Vec::new(),
            columns: vec!["name".into(), "value".into()],
            cells: Default::default(),
            sources: Default::default(),
            styles: Default::default(),
        };
        for (index, row) in selected.rows.iter().enumerate() {
            let id = format!("r{}", index + 1);
            grid.cells
                .insert(id.clone(), [("name".into(), row.label.clone())].into());
            let number = (row.value * factor).to_string();
            grid.sources.insert(
                id.clone(),
                [("value".into(), CellValue::Number { number })].into(),
            );
            grid.rows.push(id);
        }
        // The receipt is keyed by resource and request. Keep the source and
        // parameters in the fingerprint so changed retries cannot fork a copy.
        let digest = Sha256::digest(serde_json::to_vec(&(instance, request))?);
        let key = ResourceKey {
            session: access.session.clone(),
            kind: ResourceKind::Sheet,
            id: format!("answer-{}", hex::encode(digest)),
        };
        let doc = Document {
            key,
            revision: Revision(0),
            body: Body::Sheet(grid),
        };
        let origin = AnswerOrigin {
            instance: instance.into(),
            assistant_seq: assistant_seq.into(),
            run_id: presented.run_id.clone(),
            block_id: block.id.clone(),
            revision: presented.revision,
            series: series.into(),
            multiplier,
        };
        self.commit(access, request, Mutation::AnswerSheet(doc, origin), current)
    }

    pub(crate) fn answer_sheets(
        &self,
        access: &Access,
        instance: &str,
        assistant_seq: &str,
    ) -> Result<Vec<(ResourceKey, AnswerOrigin)>> {
        if !self.source_access.sheets {
            return Err(Denied);
        }
        message_seq(instance, assistant_seq)?;
        self.read_origins(access, instance, "assistant_seq", assistant_seq)
    }

    pub(crate) fn answer_sheet_origin(
        &self,
        access: &Access,
        instance: &str,
        key: &ResourceKey,
    ) -> Result<Option<AnswerOrigin>> {
        if !self.source_access.sheets || key.kind != ResourceKind::Sheet {
            return Err(Denied);
        }
        access.authorize(Action::Read, key)?;
        let resource = serde_json::to_string(key)?;
        Ok(self
            .read_origins(access, instance, "resource", &resource)?
            .pop()
            .map(|(_, origin)| origin))
    }

    fn read_origins(
        &self,
        access: &Access,
        instance: &str,
        column: &'static str,
        value: &str,
    ) -> Result<Vec<(ResourceKey, AnswerOrigin)>> {
        let scope = access.scope(Action::Read)?;
        let mut stmt = self.db.prepare(&format!(
            "SELECT resource,run_id,block_id,revision,series,input_id,multiplier,assistant_seq
            FROM answer_sheet_origins WHERE session=?1 AND scope=?2 AND instance=?3 AND {column}=?4
            AND NOT EXISTS(SELECT 1 FROM pending_deletions WHERE session=?1) ORDER BY resource",
        ))?;
        let mut rows = stmt.query(params![access.session, scope, instance, value])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let key: ResourceKey = serde_json::from_str(&row.get::<_, String>(0)?)?;
            access.authorize(Action::Read, &key)?;
            if key.kind != ResourceKind::Sheet {
                return Err(Denied);
            }
            found.push((
                key,
                AnswerOrigin {
                    instance: instance.into(),
                    assistant_seq: row.get(7)?,
                    run_id: row.get(1)?,
                    block_id: row.get(2)?,
                    revision: Revision(row.get::<_, u32>(3)?.into()),
                    series: row.get(4)?,
                    multiplier: row
                        .get::<_, Option<String>>(5)?
                        .zip(row.get::<_, Option<u32>>(6)?.map(u64::from)),
                },
            ));
        }
        Ok(found)
    }
}

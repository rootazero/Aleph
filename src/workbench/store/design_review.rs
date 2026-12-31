use super::*;
use aleph_protocol::{
    canvas::CanvasDoc,
    workbench::{
        catalog::valid_id,
        design_review::{Change, Review, Source, MAX_REVIEW_BYTES, MAX_SOURCES},
    },
};

// At most 16 MiB of snapshots per scoped instance. Never evict a revision.
pub(super) const MAX_SNAPSHOTS: i64 = 256;

pub(crate) struct ReviewCommit {
    pub(crate) review: Review,
    pub(crate) written: bool,
}

struct Directory<'a> {
    session: &'a str,
    scope: String,
    instance: &'a str,
}

fn check_id(value: &str) -> Result<()> {
    if value.len() > 64 || !valid_id(value) {
        return Err(WorkbenchError::Invalid);
    }
    Ok(())
}

fn revision(value: Revision) -> Result<i64> {
    if value.0 == 0 {
        return Err(WorkbenchError::Invalid);
    }
    i64::try_from(value.0).map_err(|_| WorkbenchError::Overflow)
}

impl<'a> Directory<'a> {
    fn new(access: &'a Access, instance: &'a str) -> Result<Self> {
        let scope = access.scope(Action::Read)?;
        if instance.trim().is_empty() || instance.len() > 256 {
            return Err(WorkbenchError::Invalid);
        }
        Ok(Self {
            session: &access.session,
            scope,
            instance,
        })
    }

    fn check_sources(&self, db: &Connection, review: &Review) -> Result<()> {
        if !(2..=MAX_SOURCES).contains(&review.sources.len()) {
            return Err(WorkbenchError::Invalid);
        }
        let mut linked = db.prepare(
            "SELECT 1 FROM design_drafts WHERE session=? AND scope=? AND instance=? AND canvas=?",
        )?;
        for (i, option) in review.sources.iter().enumerate() {
            let source = &option.source;
            check_id(&source.canvas_id)?;
            revision(source.revision)?;
            if review.sources[..i].iter().any(|o| o.source == *source) {
                return Err(WorkbenchError::Invalid);
            }
            if !linked.exists(params![
                self.session,
                self.scope,
                self.instance,
                source.canvas_id
            ])? {
                return Err(WorkbenchError::NotFound);
            }
        }
        Ok(())
    }

    fn load(&self, db: &Connection, id: &str, at: Option<Revision>) -> Result<Review> {
        check_id(id)?;
        let at = at.map(revision).transpose()?;
        let (number, json): (i64, String) = db
            .query_row(
                "SELECT revision,snapshot FROM design_reviews
                 WHERE session=?1 AND scope=?2 AND instance=?3 AND review_id=?4
                   AND (?5 IS NULL OR revision=?5) ORDER BY revision DESC LIMIT 1",
                params![self.session, self.scope, self.instance, id, at],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(WorkbenchError::NotFound)?;
        if json.len() > MAX_REVIEW_BYTES {
            return Err(WorkbenchError::TooLarge);
        }
        let review: Review = serde_json::from_str(&json)?;
        if review.review_id != id || revision(review.revision)? != number {
            return Err(WorkbenchError::Invalid);
        }
        self.check_sources(db, &review)?;
        Ok(review)
    }
}

fn validate(review: &Review, docs: &[CanvasDoc]) -> Result<()> {
    if review.sources.len() != docs.len() {
        return Err(WorkbenchError::Invalid);
    }
    review.validate(docs).map_err(|_| WorkbenchError::Invalid)
}

#[derive(serde::Serialize)]
enum Mutation {
    Create(Vec<Source>),
    Change(Revision, Change),
}
impl Store {
    // References only, for resolving authorized retained documents before the final read.
    pub(crate) fn design_review_sources<G>(
        &self,
        access: &Access,
        instance: &str,
        id: &str,
        at: Option<Revision>,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Vec<Source>> {
        let dir = Directory::new(access, instance)?;
        let tx = self.db.unchecked_transaction()?;
        let _authority = current()?;
        let review = dir.load(&tx, id, at)?;
        Ok(review.sources.into_iter().map(|o| o.source).collect())
    }

    pub(crate) fn design_review<G>(
        &self,
        access: &Access,
        instance: &str,
        id: &str,
        at: Option<Revision>,
        docs: &[CanvasDoc],
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Review> {
        let dir = Directory::new(access, instance)?;
        let tx = self.db.unchecked_transaction()?;
        let _authority = current()?;
        let review = dir.load(&tx, id, at)?;
        validate(&review, docs)?;
        Ok(review)
    }
    // No previews, notes or source references in the directory.
    #[cfg(test)]
    pub(crate) fn design_reviews<G>(
        &self,
        access: &Access,
        instance: &str,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Vec<(String, Revision)>> {
        Ok(self
            .design_review_directory(access, instance, false, current)?
            .into_iter()
            .map(|(id, rev, _)| (id, rev))
            .collect())
    }

    pub(crate) fn design_review_directory<G>(
        &self,
        access: &Access,
        instance: &str,
        skip_unlinked: bool,
        current: impl FnOnce() -> Result<G>,
    ) -> Result<Vec<(String, Revision, Vec<Source>)>> {
        let dir = Directory::new(access, instance)?;
        let tx = self.db.unchecked_transaction()?;
        let _authority = current()?;
        let mut stmt = tx.prepare(
            "SELECT DISTINCT review_id FROM design_reviews
             WHERE session=? AND scope=? AND instance=? ORDER BY review_id",
        )?;
        let ids = stmt.query_map(params![dir.session, dir.scope, dir.instance], |row| {
            row.get::<_, String>(0)
        })?;
        let mut entries = Vec::new();
        for id in ids {
            let review = match dir.load(&tx, &id?, None) {
                Err(WorkbenchError::NotFound) if skip_unlinked => continue,
                result => result?,
            };
            entries.push((
                review.review_id,
                review.revision,
                review.sources.into_iter().map(|o| o.source).collect(),
            ));
        }
        Ok(entries)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_design_review<G>(
        &mut self,
        access: &Access,
        instance: &str,
        id: &str,
        request: &str,
        sources: Vec<Source>,
        docs: &[CanvasDoc],
        current: impl FnOnce() -> Result<G>,
    ) -> Result<ReviewCommit> {
        self.create_design_review_with_publish(
            access,
            instance,
            id,
            request,
            sources,
            docs,
            current,
            || Ok(()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_design_review_with_publish<G>(
        &mut self,
        access: &Access,
        instance: &str,
        id: &str,
        request: &str,
        sources: Vec<Source>,
        docs: &[CanvasDoc],
        current: impl FnOnce() -> Result<G>,
        publish: impl FnOnce() -> Result<()>,
    ) -> Result<ReviewCommit> {
        self.commit_review(
            access,
            instance,
            id,
            request,
            Mutation::Create(sources),
            docs,
            current,
            publish,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn change_design_review<G>(
        &mut self,
        access: &Access,
        instance: &str,
        id: &str,
        request: &str,
        base: Revision,
        change: Change,
        docs: &[CanvasDoc],
        current: impl FnOnce() -> Result<G>,
    ) -> Result<ReviewCommit> {
        revision(base)?;
        self.commit_review(
            access,
            instance,
            id,
            request,
            Mutation::Change(base, change),
            docs,
            current,
            || Ok(()),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_review<G>(
        &mut self,
        access: &Access,
        instance: &str,
        id: &str,
        request: &str,
        mutation: Mutation,
        docs: &[CanvasDoc],
        current: impl FnOnce() -> Result<G>,
        publish: impl FnOnce() -> Result<()>,
    ) -> Result<ReviewCommit> {
        let dir = Directory::new(access, instance)?;
        access.scope(match mutation {
            Mutation::Create(_) => Action::Create,
            Mutation::Change(..) => Action::Edit,
        })?;
        check_id(id)?;
        check_id(request)?;
        if !(2..=MAX_SOURCES).contains(&docs.len()) {
            return Err(WorkbenchError::Invalid);
        }
        let fingerprint = Sha256::digest(serde_json::to_vec(&(id, &mutation))?);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let replay: Option<(String, i64, Vec<u8>)> = tx
            .query_row(
                "SELECT review_id,revision,fingerprint FROM design_reviews
                 WHERE session=? AND scope=? AND instance=? AND request=?",
                params![dir.session, dir.scope, instance, request],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        if let Some((original, number, digest)) = replay {
            let _authority = current()?;
            if original != id || digest != fingerprint[..] {
                return Err(WorkbenchError::RequestMismatch);
            }
            let number = u64::try_from(number).map_err(|_| WorkbenchError::Invalid)?;
            let review = dir.load(&tx, id, Some(Revision(number)))?;
            validate(&review, docs)?;
            return Ok(ReviewCommit {
                review,
                written: false,
            });
        }
        let review = match mutation {
            Mutation::Create(sources) => {
                if sources.len() != docs.len() {
                    return Err(WorkbenchError::Invalid);
                }
                let review = Review::new(id.to_owned(), sources, docs)
                    .map_err(|_| WorkbenchError::Invalid)?;
                dir.check_sources(&tx, &review)?;
                let exists = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM design_reviews
                     WHERE session=? AND scope=? AND instance=? AND review_id=?)",
                    params![dir.session, dir.scope, instance, id],
                    |row| row.get::<_, bool>(0),
                )?;
                if exists {
                    let _authority = current()?;
                    // As in design_reviews, only enumerate the version. The caller's
                    // documents may belong to a different set of sources.
                    let latest = dir.load(&tx, id, None)?;
                    return Err(WorkbenchError::Conflict {
                        current: latest.revision,
                    });
                }
                review
            }
            Mutation::Change(base, change) => {
                let old = dir.load(&tx, id, None)?;
                if base != old.revision {
                    validate(&old, docs)?;
                    let _authority = current()?;
                    return Err(WorkbenchError::Conflict {
                        current: old.revision,
                    });
                }
                old.apply(change, docs)
                    .map_err(|_| WorkbenchError::Invalid)?
            }
        };
        if review.sources.len() != docs.len() {
            return Err(WorkbenchError::Invalid);
        }
        let count: i64 = tx.query_row(
            "SELECT COUNT(*) FROM design_reviews WHERE session=? AND scope=? AND instance=?",
            params![dir.session, dir.scope, instance],
            |row| row.get(0),
        )?;
        if count >= MAX_SNAPSHOTS {
            return Err(WorkbenchError::TooLarge);
        }
        let snapshot = serde_json::to_string(&review)?;
        tx.execute(
            "INSERT INTO design_reviews(session,scope,instance,review_id,revision,snapshot,request,fingerprint)
             VALUES(?,?,?,?,?,?,?,?)",
            params![dir.session, dir.scope, instance, id, revision(review.revision)?, snapshot, request, &fingerprint[..]],
        )?;
        let _authority = current()?;
        publish()?;
        tx.commit()?;
        Ok(ReviewCommit {
            review,
            written: true,
        })
    }
}

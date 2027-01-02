use super::*;
use crate::canvas::CanvasStore;
use std::collections::{HashMap, HashSet};

type Entry = (String, Revision, Vec<Source>);
pub(in super::super) enum Plan {
    List(Vec<Entry>),
    Create(Vec<Source>),
    Read(Vec<Source>),
}

struct Retained {
    owner: Option<String>,
    project: Option<String>,
    versions: HashSet<u64>,
}

pub(in super::super) struct Resolved<P, F> {
    // Drop staging files before releasing their locks on every early return.
    publish: Option<F>,
    pinned: Option<P>,
    entries: Vec<Entry>,
    retained: HashMap<String, Retained>,
    _locks: Vec<tokio::sync::OwnedMutexGuard<()>>,
}

impl Plan {
    // The caller holds the workbench permit and live session and peer pins.
    pub(in super::super) fn new(
        store: &mut Store,
        access: &Access,
        request: &Request,
    ) -> Result<Self, Error> {
        let instance = &request.instance;
        if request.session != access.session {
            return Err(Error::Denied);
        }
        store.retry_deletion(&access.session, Some(instance))?;
        let sources =
            |id: &str, at| store.design_review_sources(access, instance, id, at, || Ok(()));
        Ok(match &request.command {
            Operation::List => {
                Self::List(store.design_review_directory(access, instance, true, || Ok(()))?)
            }
            Operation::Create { sources, .. } => {
                let links = store.design_drafts(access, instance, None, || Ok(()))?;
                if sources
                    .iter()
                    .any(|s| !links.iter().any(|key| key.id == s.canvas_id))
                {
                    return Err(Error::Denied);
                }
                Self::Create(sources.clone())
            }
            Operation::Get {
                review_id,
                revision,
            } => Self::Read(sources(review_id, *revision)?),
            Operation::Apply { review_id, .. } => Self::Read(sources(review_id, None)?),
            Operation::Source {
                review_id,
                revision,
                source,
                ..
            } => {
                let exact = sources(review_id, Some(*revision))?;
                if !exact.contains(source) {
                    return Err(Error::Denied);
                }
                Self::Read(exact)
            }
        })
    }

    pub(in super::super) async fn resolve(
        self,
        canvases: &CanvasStore,
        access: &Access,
    ) -> Result<
        Resolved<impl AsRef<[CanvasDoc]>, impl FnOnce() -> Result<(), crate::canvas::CanvasError>>,
        Error,
    > {
        let mut result = Resolved {
            publish: None,
            pinned: None,
            entries: Vec::new(),
            retained: HashMap::new(),
            _locks: Vec::new(),
        };
        if let Self::Create(sources) | Self::Read(sources) = &self {
            for source in sources {
                let doc = canvases
                    .get(&source.canvas_id)
                    .await
                    .map_err(|_| Error::Denied)?;
                if doc.id != source.canvas_id
                    || !visibility::canvas_visible_to(
                        doc.owner_user_id.as_deref(),
                        doc.project_id.as_deref(),
                        Some(&access.subject),
                    )
                {
                    return Err(Error::Denied);
                }
            }
        }
        match self {
            Self::List(entries) => {
                let ids = entries
                    .iter()
                    .flat_map(|(_, _, sources)| sources.iter().map(|s| s.canvas_id.as_str()));
                result._locks = canvases
                    .pin_review_directory(ids, |doc, versions| {
                        result.retained.insert(
                            doc.id,
                            Retained {
                                owner: doc.owner_user_id,
                                project: doc.project_id,
                                versions,
                            },
                        );
                    })
                    .await;
                result.entries = entries;
            }
            Self::Create(sources) => {
                let prepared = canvases.prepare_review_revisions(&sources).await.map_err(
                    |error| match error {
                        crate::canvas::CanvasError::Invalid(_) => Error::Invalid,
                        crate::canvas::CanvasError::Internal(_) => {
                            Error::Unavailable("canvas storage".into())
                        }
                        _ => Error::Denied,
                    },
                )?;
                let (publish, pinned) = prepared.split();
                result.publish = Some(publish);
                result.pinned = Some(pinned);
            }
            Self::Read(sources) => {
                result.pinned = Some(
                    canvases
                        .pin_retained_revisions(&sources)
                        .await
                        .map_err(|_| Error::Denied)?,
                )
            }
        }
        Ok(result)
    }
}

// Roster membership is read before taking any roster pins. A blocking read
// under another read guard could deadlock with a queued writer.
fn project_grant<'a>(
    owner: Option<&str>,
    project: Option<&'a str>,
    actor: &str,
) -> Result<Option<&'a str>, Error> {
    if !visibility::canvas_visible_to(owner, project, Some(actor)) {
        return Err(Error::Denied);
    }
    Ok(if visibility::owner_or_legacy(owner) == actor {
        None
    } else {
        project
    })
}

impl<P: AsRef<[CanvasDoc]>, F: FnOnce() -> Result<(), crate::canvas::CanvasError>> Resolved<P, F> {
    pub(in super::super) fn execute<G>(
        self,
        store: &mut Store,
        access: &Access,
        request: &Request,
        current: impl Fn() -> Result<G, Error>,
    ) -> Result<(Value, bool), Error> {
        let instance = &request.instance;
        let actor = &access.subject;
        if matches!(request.command, Operation::List) {
            let mut visible = HashMap::new();
            for (id, item) in &self.retained {
                if let Ok(grant) =
                    project_grant(item.owner.as_deref(), item.project.as_deref(), actor)
                {
                    visible.insert(id, grant);
                }
            }
            let _authority = current()?;
            let mut pins = Vec::new();
            visible.retain(|_, grant| match grant {
                None => true,
                Some(project) => {
                    if let Some(pin) = crate::projects::roster::try_pin_member(project, actor) {
                        pins.push(pin);
                        true
                    } else {
                        false
                    }
                }
            });
            let entries = store
                .design_review_directory(access, instance, true, || Ok(()))?
                .into_iter()
                .filter(|entry| {
                    self.entries.contains(entry)
                        && entry.2.iter().all(|s| {
                            visible.contains_key(&s.canvas_id)
                                && self.retained[&s.canvas_id].versions.contains(&s.revision.0)
                        })
                })
                .map(|(id, rev, _)| (id, rev))
                .collect();
            return Ok((directory(instance, entries), false));
        }
        let docs = self.pinned.as_ref().ok_or(Error::Denied)?.as_ref();
        let mut projects = HashSet::new();
        for doc in docs {
            if let Some(project) = project_grant(
                doc.owner_user_id.as_deref(),
                doc.project_id.as_deref(),
                actor,
            )? {
                projects.insert(project);
            }
        }
        let authorize = || {
            let guard = current()?;
            let pins = projects
                .iter()
                .map(|project| {
                    crate::projects::roster::try_pin_member(project, actor).ok_or(Error::Denied)
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok((guard, pins))
        };
        let commit = match &request.command {
            Operation::List => return Err(Error::Invalid),
            Operation::Get {
                review_id,
                revision,
            } => {
                let _authority = authorize()?;
                let review =
                    store.design_review(access, instance, review_id, *revision, docs, || Ok(()))?;
                return Ok((snapshot(instance, &review), false));
            }
            Operation::Source {
                review_id,
                revision,
                source,
                chunk,
            } => {
                let _authority = authorize()?;
                let review = store.design_review(
                    access,
                    instance,
                    review_id,
                    Some(*revision),
                    docs,
                    || Ok(()),
                )?;
                let doc = docs
                    .iter()
                    .find(|doc| doc.id == source.canvas_id && doc.revision == source.revision.0)
                    .ok_or(Error::Denied)?;
                return Ok((source_chunk(instance, &review, source, doc, *chunk)?, false));
            }
            Operation::Apply {
                review_id,
                request_id,
                base_revision,
                change,
            } => store.change_design_review(
                access,
                instance,
                review_id,
                request_id,
                *base_revision,
                change.clone(),
                docs,
                authorize,
            )?,
            Operation::Create {
                review_id,
                request_id,
                sources,
            } => {
                let publish = self.publish.ok_or(Error::Denied)?;
                match store.create_design_review_with_publish(
                    access,
                    instance,
                    review_id,
                    request_id,
                    sources.clone(),
                    docs,
                    authorize,
                    || publish().map_err(|_| Error::Unavailable("canvas storage".into())),
                ) {
                    // A duplicate name alone does not grant access to its revision.
                    Err(Error::Conflict { current }) => {
                        let original = store.design_review_sources(
                            access,
                            instance,
                            review_id,
                            Some(current),
                            authorize,
                        )?;
                        if &original != sources {
                            return Err(Error::Denied);
                        }
                        return Err(Error::Conflict { current });
                    }
                    other => other?,
                }
            }
        };
        Ok((receipt(instance, &commit.review), commit.written))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_supports_boxed_send_tool_calls() {
        use std::{future::Future, pin::Pin};

        fn boxed<'call, 'store: 'call, 'access: 'call>(
            plan: Plan,
            canvases: &'store CanvasStore,
            access: &'access Access,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + 'call>> {
            Box::pin(async move {
                let _ = plan.resolve(canvases, access).await;
            })
        }

        let _ = boxed;
    }

    #[tokio::test]
    async fn review_publication_requires_a_new_authorized_commit() {
        let dir = tempfile::tempdir().unwrap();
        let canvases = CanvasStore::new(dir.path().join("canvas"));
        let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
        let access = Access {
            subject: "owner".into(),
            session: "session".into(),
            project: None,
            actions: [Action::Create, Action::Read, Action::Edit].into(),
        };
        let mut sources = Vec::new();
        for owner in ["owner", "owner", "owner", "other"] {
            let doc = canvases
                .create(None, None, Some(owner.into()))
                .await
                .unwrap();
            sources.push(Source {
                canvas_id: doc.id,
                revision: Revision(doc.revision),
            });
        }
        let create = |id: &str, req: &str, a: usize, b: usize| Request {
            session: "session".into(),
            instance: "inst".into(),
            command: Operation::Create {
                review_id: id.into(),
                request_id: req.into(),
                sources: vec![sources[a].clone(), sources[b].clone()],
            },
        };
        assert!(Plan::new(&mut store, &access, &create("r", "q", 0, 1)).is_err());
        for source in &sources {
            store
                .design_drafts(&access, "inst", Some(&source.canvas_id), || Ok(()))
                .unwrap();
        }
        let hidden = create("r", "q", 0, 3);
        assert!(Plan::new(&mut store, &access, &hidden)
            .unwrap()
            .resolve(&canvases, &access)
            .await
            .is_err());
        let request = create("r", "q", 0, 1);
        let resolved = Plan::new(&mut store, &access, &request)
            .unwrap()
            .resolve(&canvases, &access)
            .await
            .unwrap();
        assert!(matches!(
            resolved.execute(&mut store, &access, &request, || Err::<(), _>(
                Error::Denied
            )),
            Err(Error::Denied)
        ));
        assert!(canvases
            .pin_retained_revisions(&sources[..2])
            .await
            .is_err());
        for written in [true, false] {
            let resolved = Plan::new(&mut store, &access, &request)
                .unwrap()
                .resolve(&canvases, &access)
                .await
                .unwrap();
            let (value, fresh) = resolved
                .execute(&mut store, &access, &request, || Ok(()))
                .unwrap();
            assert_eq!(fresh, written);
            assert_eq!(value["revision"], "1");
        }
        assert!(canvases.pin_retained_revisions(&sources[..2]).await.is_ok());
        let duplicate = create("r", "q2", 0, 2);
        let resolved = Plan::new(&mut store, &access, &duplicate)
            .unwrap()
            .resolve(&canvases, &access)
            .await
            .unwrap();
        assert!(matches!(
            resolved.execute(&mut store, &access, &duplicate, || Ok(())),
            Err(Error::Denied)
        ));
        let mismatch = create("new", "q", 0, 2);
        let resolved = Plan::new(&mut store, &access, &mismatch)
            .unwrap()
            .resolve(&canvases, &access)
            .await
            .unwrap();
        assert!(matches!(
            resolved.execute(&mut store, &access, &mismatch, || Ok(())),
            Err(Error::RequestMismatch)
        ));
        assert!(canvases
            .pin_retained_revisions(&sources[2..3])
            .await
            .is_err());
    }

    #[tokio::test]
    async fn review_reads_and_changes_pin_the_original_sources_and_filter_deleted_entries() {
        let dir = tempfile::tempdir().unwrap();
        let canvases = CanvasStore::new(dir.path().join("canvas"));
        let mut store = Store::open(dir.path().join("workbench.db")).unwrap();
        let access = Access {
            subject: "owner".into(),
            session: "session".into(),
            project: None,
            actions: [Action::Create, Action::Read, Action::Edit].into(),
        };
        let mut sources = Vec::new();
        for _ in 0..3 {
            let doc = canvases
                .create(None, None, Some("owner".into()))
                .await
                .unwrap();
            store
                .design_drafts(&access, "inst", Some(&doc.id), || Ok(()))
                .unwrap();
            sources.push(Source {
                canvas_id: doc.id,
                revision: Revision(doc.revision),
            });
        }
        async fn run(
            store: &mut Store,
            canvases: &CanvasStore,
            access: &Access,
            command: Operation,
        ) -> Result<(Value, bool), Error> {
            let request = Request {
                session: access.session.clone(),
                instance: "inst".into(),
                command,
            };
            let resolved = Plan::new(store, access, &request)?
                .resolve(canvases, access)
                .await?;
            fn blocking_input<T: Send + 'static>(_: &T) {}
            blocking_input(&resolved);
            resolved.execute(store, access, &request, || Ok(()))
        }
        for (index, id) in ["a", "b"].into_iter().enumerate() {
            run(
                &mut store,
                &canvases,
                &access,
                Operation::Create {
                    review_id: id.into(),
                    request_id: id.into(),
                    sources: sources[index..index + 2].to_vec(),
                },
            )
            .await
            .unwrap();
        }
        let apply = |req: &str| Operation::Apply {
            review_id: "a".into(),
            request_id: req.into(),
            base_revision: Revision(1),
            change: Change::Decide {
                source: sources[0].clone(),
                decision: aleph_protocol::workbench::design_review::Decision::Keep,
            },
        };
        for fresh in [true, false] {
            let (value, written) = run(&mut store, &canvases, &access, apply("edit"))
                .await
                .unwrap();
            assert_eq!(fresh, written);
            assert_eq!(value["revision"], "2");
        }
        assert!(matches!(
            run(&mut store, &canvases, &access, apply("stale")).await,
            Err(Error::Conflict {
                current: Revision(2)
            })
        ));
        let get = || Operation::Get {
            review_id: "a".into(),
            revision: Some(Revision(1)),
        };
        assert_eq!(
            run(&mut store, &canvases, &access, get()).await.unwrap().0["review"]["revision"],
            "1"
        );
        let source = |index: usize| Operation::Source {
            review_id: "a".into(),
            revision: Revision(2),
            source: sources[index].clone(),
            chunk: 0,
        };
        assert!(matches!(
            run(&mut store, &canvases, &access, source(2)).await,
            Err(Error::Denied)
        ));
        assert!(run(&mut store, &canvases, &access, source(1))
            .await
            .unwrap()
            .0["data"]
            .is_array());
        canvases.delete(&sources[0].canvas_id).await.unwrap();
        for command in [get(), source(1), apply("edit")] {
            assert!(matches!(
                run(&mut store, &canvases, &access, command).await,
                Err(Error::Denied)
            ));
        }
        let (value, _) = run(&mut store, &canvases, &access, Operation::List)
            .await
            .unwrap();
        assert_eq!(value["reviews"], json!([{"review_id":"b","revision":"1"}]));
    }
}

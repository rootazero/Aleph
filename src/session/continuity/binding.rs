//! Record a failover selection before it can send the next model request.
use crate::session::{EventSeq, SessionError, SessionEvent, SessionId, SessionService};
use std::{future::Future, sync::Arc};
use tokio::sync::Mutex;

struct Binding {
    service: Arc<dyn SessionService>,
    session: SessionId,
    target: EventSeq,
    run_id: String,
    current: Mutex<(String, Option<String>)>,
}

tokio::task_local! {
    static BINDING: Arc<Binding>;
}

pub(crate) async fn with_binding<F: Future>(
    service: Arc<dyn SessionService>,
    session: &SessionId,
    target: EventSeq,
    run_id: &str,
    initial: (String, Option<String>),
    future: F,
) -> F::Output {
    let binding = Binding {
        service,
        session: session.clone(),
        target,
        run_id: run_id.into(),
        current: Mutex::new(initial),
    };
    BINDING.scope(Arc::new(binding), future).await
}

pub(crate) async fn before_dial(
    session: &str,
    provider: &str,
    model: Option<String>,
) -> Result<(), SessionError> {
    if let Ok(result) = crate::agents::background_persistence::ACTIVE_CHILD
        .try_with(|child| child.before_dial(session, provider, model.as_deref()))
    {
        result.map_err(|error| SessionError::Other(error.to_string()))?;
    }
    let Ok(binding) = BINDING.try_with(Arc::clone) else {
        return Ok(());
    };
    if binding.session.to_string() != session {
        return Ok(());
    }
    let mut current = binding.current.lock().await;
    if current.0 == provider && current.1 == model {
        return Ok(());
    }
    binding
        .service
        .emit_event(
            &binding.session,
            SessionEvent::RunModelBound {
                target: binding.target,
                run_id: binding.run_id.clone(),
                provider: provider.into(),
                model: model.clone(),
            },
        )
        .await?;
    *current = (provider.into(), model);
    Ok(())
}

#[cfg(test)]
pub(crate) async fn while_dial_locked(future: impl Future<Output = ()>) {
    let binding = BINDING.with(Arc::clone);
    let _guard = binding.current.lock().await;
    future.await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        store::{migrate_add_session_events, SqliteEventStore},
        InProcessActorSessionService, SessionEventStore,
    };
    #[tokio::test]
    async fn before_dial_only_persists_changed_routes_of_the_bound_session() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        migrate_add_session_events(&db).unwrap();
        let store = Arc::new(SqliteEventStore::new(db));
        let service = Arc::new(InProcessActorSessionService::new(store.clone()));
        let id = SessionId::main("route-test");
        let key = id.to_string();
        let _handle = service.attach(id.clone()).await.unwrap();
        with_binding(
            service,
            &id,
            1,
            "run",
            ("a".into(), Some("one".into())),
            async {
                before_dial("unrelated", "b", None).await.unwrap();
                before_dial(&key, "a", Some("one".into())).await.unwrap();
                for _ in 0..2 {
                    before_dial(&key, "b", Some("two".into())).await.unwrap();
                }
            },
        )
        .await;
        let records = store.load_all_events(&id).await.unwrap();
        let mut changes = records.iter().filter_map(|r| match &r.event {
            SessionEvent::RunModelBound {
                target,
                run_id,
                provider,
                model,
            } => Some((
                *target,
                run_id.as_str(),
                provider.as_str(),
                model.as_deref(),
            )),
            _ => None,
        });
        assert_eq!(changes.next(), Some((1, "run", "b", Some("two"))));
        assert_eq!(changes.next(), None);
    }
}

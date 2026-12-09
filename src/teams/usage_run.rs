//! Core provenance for a model attempt's accounting run.

use crate::routing::session_key::SessionKey;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TeamUsageRun {
    pub(crate) team_id: String,
    pub(crate) session_key: String,
    pub(crate) coord_task_id: Option<String>,
}

tokio::task_local! {
    static TEAM_USAGE_RUN: (String, TeamUsageRun);
}

impl TeamUsageRun {
    pub(crate) fn new(
        team_id: &str,
        session_key: &SessionKey,
        coord_task_id: Option<&str>,
    ) -> Self {
        Self {
            team_id: team_id.to_owned(),
            session_key: session_key.to_key_string(),
            coord_task_id: coord_task_id.map(str::to_owned),
        }
    }

    /// Bind only the admitted team producer's own run, including child usage
    /// delivered to that run's persistence sink.
    pub(crate) async fn scope<F: std::future::Future>(
        self,
        run_id: String,
        future: F,
    ) -> F::Output {
        TEAM_USAGE_RUN.scope((run_id, self), future).await
    }

    pub(crate) fn for_run(run_id: &str, session_key: &SessionKey) -> Option<Self> {
        TEAM_USAGE_RUN
            .try_with(|(id, scope)| {
                (id == run_id && scope.session_key == session_key.to_key_string())
                    .then(|| scope.clone())
            })
            .ok()
            .flatten()
    }
}

//! Transport tests use the real catalog, approval queue and SQLite coordinator.
use super::{CallIdentity, PanelIngress, VerifiedOrigin};
use crate::approval::{
    guided::{
        coordinator::Coordinator, AuthorizationIntent, Consent, Policy, RefusalKey, Resource,
    },
    OperatorApprovalRequester,
};
use crate::gateway::{
    desktop_capability::provider::ShellCatalog,
    handlers::exec_approvals::guided,
    security::store::{SecurityStore, UserRole, OWNER_USER_ID},
};
use crate::sandbox::exec_approval::{ApprovalAction, ApprovalOutcome};
use aleph_desktop::{
    platform::{ConsentResponse, ShellAuthCapability, ShellConsentIsolation},
    shell_auth::{
        Artifact, HostBinding, InstallPlan, InstallPrivileges, NativeRequest, NativeStatus,
        NativeTarget, Observation, OperatorSession, PackageTrust, TargetLabel,
    },
};
use futures::FutureExt;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const REQUESTER: &str = "guided-requester";
struct Installer {
    session: OperatorSession,
    launches: AtomicUsize,
}
#[async_trait::async_trait]
impl ShellAuthCapability for Installer {
    fn targets(&self, requester: &str) -> Vec<NativeTarget> {
        if requester != REQUESTER {
            return vec![];
        }
        let label = |s: &str| TargetLabel::new(s).unwrap();
        let binding = self.session.binding().clone();
        vec![NativeTarget {
            binding: binding.clone(),
            operation: NativeRequest::Install(Box::new(InstallPlan {
                binding,
                installer: [1; 32],
                destination: label("apps"),
                privileges: InstallPrivileges::System,
                source: label("system"),
                trust: PackageTrust::Signed([3; 32]),
                package: Artifact {
                    name: label("git"),
                    version: label("1"),
                    digest: [5; 32],
                    scripts: vec![],
                },
                dependencies: vec![],
            })),
        }]
    }
    async fn observe(&self, _: &NativeTarget) -> Observation {
        Observation::Unknown
    }
    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
        Ok(vec![self.session.clone()])
    }
    fn begin_consent(
        &self,
        _: &OperatorSession,
        _: &NativeRequest,
        _: ShellConsentIsolation,
        _: CancellationToken,
        _: CancellationToken,
    ) -> ConsentResponse {
        panic!("test installer must not prompt")
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        requester: &str,
        _: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        if operator != &self.session || requester != REQUESTER || !release() {
            return false;
        }
        self.launches.fetch_add(1, Ordering::SeqCst);
        true
    }
}

pub fn test_guided_card<'a>(
    store: &'static SecurityStore,
    requester: &'a OperatorApprovalRequester,
    operator: &str,
    session: String,
) -> (Uuid, String, impl FnOnce() -> usize + 'a) {
    store
        .create_user(REQUESTER, "Requester", UserRole::Member)
        .unwrap();
    let binding = HostBinding::new("desktop", operator)
        .unwrap()
        .with_identity([1; 32], "os")
        .unwrap();
    let host = Arc::new(Installer {
        session: OperatorSession::new(binding, "login").unwrap(),
        launches: AtomicUsize::new(0),
    });
    let catalog =
        ShellCatalog::register(host.clone(), Some(host.clone()), None, None, None).unwrap();
    let target = catalog.targets(REQUESTER).pop().unwrap();
    let generation = store.conn.lock().unwrap().query_row(
        "INSERT INTO shell_operator_bindings(installation,requester_id,purpose_kind,target,account,scopes,
            operator_id,os_account_incarnation,created_at_ms)
         VALUES(?1,?2,'install','','','[]',?3,'os',0) RETURNING generation",
        rusqlite::params![[1u8; 32], REQUESTER, operator],
        |row| row.get(0),
    ).unwrap();
    let ingress = if operator == OWNER_USER_ID {
        PanelIngress::DesktopIpc
    } else {
        PanelIngress::GatewayPanel
    };
    let origin = VerifiedOrigin {
        requester: REQUESTER.into(),
        session: session.clone(),
        ingress,
        device: [1; 32],
        operator: operator.into(),
    };
    let call = CallIdentity {
        turn_id: Uuid::new_v4(),
        call_id: Uuid::new_v4().to_string(),
    };
    let intent = AuthorizationIntent {
        id: Uuid::new_v4().to_string(),
        tenant: format!("personal:{REQUESTER}"),
        session,
        step: call.call_id.clone(),
        call: call.call_id.clone(),
        tool: "bash".into(),
        ingress,
        operator: operator.into(),
        purpose: "install".into(),
        scope: "package".into(),
        target_digest: [2; 32],
        key: RefusalKey {
            root: "root".into(),
            requester: REQUESTER.into(),
            device: [1; 32],
            resource: Resource::Install("git".into()),
        },
        refused_key: None,
        policy: Policy::RequireConsent,
        available: true,
        requester_choice: Consent::Pending,
        operator_choice: Consent::Pending,
    };
    let coordinator = Arc::new(Coordinator::new(
        store,
        intent,
        target.clone(),
        call,
        generation,
        1,
    ));
    let id = coordinator.begin(&origin, None, &[]).unwrap();
    let pending = requester
        .begin_scoped_operator_once(
            &ApprovalAction::bare("bash", "install git"),
            CancellationToken::new(),
            tokio::time::Instant::now() + std::time::Duration::from_secs(60),
            || Some(()),
            Some(id),
        )
        .unwrap();
    let registration = pending.guided_registration();
    let approval = registration.0.clone();
    let card = guided::publish(id, coordinator, registration).unwrap();
    (id, approval, move || {
        if pending
            .wait()
            .now_or_never()
            .is_some_and(|reply| reply.outcome == ApprovalOutcome::Approved)
        {
            assert!(catalog.try_with_operator(
                &host.session,
                REQUESTER,
                &target.operation,
                &mut || true
            ));
        }
        drop(card);
        host.launches.load(Ordering::SeqCst)
    })
}

use super::*;
use SessionMode::{Chat, Code, Design, Work};

#[test]
fn research_catalog_round_trip() {
    assert_eq!(
        SessionMode::from_id("research").map(|m| m.id()),
        Some("research")
    );
    let host = ModeHost::new();
    let modes = host.installed_modes();
    assert_eq!(modes, SessionMode::ALL);
    assert_eq!(modes.len(), 6);
    assert_eq!(
        host.require_mode(SessionMode::Research),
        Ok(SessionMode::Research)
    );
}

#[tokio::test]
async fn replacement_changes_the_execution_instruction_without_leaking_it_to_the_router() {
    let host = ModeHost::new();
    host.install_profile(Code, "Implement firmware", "Use the local test rig")
        .unwrap();
    let next = Model(|prompt: &str| {
        assert!(prompt.contains("Implement firmware"));
        assert!(!prompt.contains("local test rig"));
        Ok("code".into())
    });
    let routed = host.route("{}", &next).await.unwrap();
    host.install_profile(Code, "New profile", "New instruction")
        .unwrap();
    assert_eq!(routed, (Code, Some("Use the local test rig".into())));
    assert_eq!(
        host.instruction(Code).await.unwrap().as_deref(),
        Some("New instruction")
    );
    host.remove_mode(Code).unwrap();
    assert!(host.instruction(Code).await.is_err());
}

struct Model<F>(F);

#[async_trait::async_trait]
impl<F> ModeModel for Model<F>
where
    F: Fn(&str) -> Result<String, String> + Send + Sync,
{
    async fn decide(&self, prompt: &str) -> Result<String, String> {
        (self.0)(prompt)
    }
}

#[tokio::test]
async fn removed_mode_is_not_a_candidate() {
    let host = ModeHost::new();
    assert_eq!(host.installed_modes(), SessionMode::ALL);
    host.remove_mode(Design).unwrap();
    assert!(!host.installed_modes().contains(&Design));
    let model = Model(|prompt: &str| {
        assert!(!prompt.contains("design"));
        assert!(prompt.contains(r#"{"task":"continue"}"#));
        host.install_mode(Design, "Visual previews").unwrap();
        Ok("design".into())
    });
    assert_eq!(
        host.route(r#"{"task":"continue"}"#, &model).await,
        Err(RouteError::InvalidOutput)
    );
}

#[test]
fn every_mode_can_be_removed_and_reinstalled_independently() {
    let host = ModeHost::new();
    for mode in SessionMode::ALL {
        assert!(host.remove_mode(mode).unwrap());
        assert!(!host.remove_mode(mode).unwrap());
        assert!(host.require_mode(mode).unwrap_err().contains(mode.id()));
        assert_eq!(host.installed_modes().len(), SessionMode::ALL.len() - 1);
        host.install_mode(mode, "Replacement").unwrap();
        assert_eq!(host.require_mode(mode), Ok(mode));
    }
}

#[tokio::test]
async fn replacement_does_not_mix_profiles() {
    let host = ModeHost::new();
    let replace = Model(|prompt: &str| {
        assert!(!prompt.contains("private board spec"));
        host.install_profile(Code, "Implement firmware", "private board spec")
            .unwrap();
        Ok("code".into())
    });
    assert_eq!(host.route("{}", &replace).await, Err(RouteError::Revoked));
    let next = Model(|prompt: &str| {
        assert!(prompt.contains("Implement firmware"));
        assert!(!prompt.contains("private board spec"));
        Ok("code".into())
    });
    assert_eq!(
        host.route("{}", &next).await,
        Ok((Code, Some("private board spec".into())))
    );
}

#[tokio::test]
async fn revoked_mode_cannot_finish_a_route() {
    let host = ModeHost::new();
    let model = Model(|_: &str| {
        host.facade.revoke_observed_bound(&id("chat"));
        Ok("chat".into())
    });
    assert_eq!(host.route("{}", &model).await, Err(RouteError::Revoked));
    assert!(host.require_mode(Chat).is_err());
}

struct FixedRouter(&'static str);

#[async_trait::async_trait]
impl CapabilityHandler for FixedRouter {
    async fn invoke(
        &self,
        _: Value,
        _: CapabilityHandlerCall,
        _: CancellationToken,
    ) -> Result<Value, CapabilityDispatchError> {
        Ok(json!(self.0))
    }
}

#[tokio::test]
async fn router_replacement_and_removal_affect_live_calls() {
    let host = ModeHost::new();
    let replace = Model(|_: &str| {
        host.install_router(Arc::new(FixedRouter("work"))).unwrap();
        Ok("code".into())
    });
    assert_eq!(host.route("{}", &replace).await, Err(RouteError::Revoked));
    let unused = Model(|_: &str| panic!("unexpected model request"));
    assert_eq!(host.route("{}", &unused).await, Ok((Work, None)));
    host.remove_mode(Work).unwrap();
    assert_eq!(
        host.route("{}", &unused).await,
        Err(RouteError::InvalidOutput)
    );
    host.remove_router().unwrap();
    assert_eq!(
        host.route("{}", &unused).await,
        Err(RouteError::Unavailable)
    );
    assert_eq!(host.require_mode(Chat), Ok(Chat));
    host.install_router(Arc::new(FixedRouter("chat"))).unwrap();
    assert_eq!(host.route("{}", &unused).await, Ok((Chat, None)));
}

#[tokio::test]
async fn only_bare_live_ids_are_accepted() {
    let host = ModeHost::new();
    for text in [
        "auto",
        "",
        "CODE",
        " code",
        "code\n",
        "\"work\"",
        "chat or work",
        "unknown",
    ] {
        let model = Model(|_: &str| Ok(text.to_owned()));
        assert_eq!(
            host.route("{}", &model).await,
            Err(RouteError::InvalidOutput)
        );
    }
    let failed = Model(|_: &str| Err("provider details".into()));
    assert_eq!(host.route("{}", &failed).await, Err(RouteError::Model));
}

#[test]
fn unscoped_callers_cannot_see_or_resolve_modes_or_router() {
    let host = ModeHost::new();
    assert!(host
        .facade
        .describe(Scope {
            namespace: Some(NAMESPACE.into()),
            ..Scope::default()
        })
        .capabilities
        .is_empty());
    for name in SessionMode::ALL
        .into_iter()
        .map(SessionMode::id)
        .chain([ROUTER])
    {
        assert!(host
            .facade
            .resolve(Reference {
                id: id(name),
                visibility: VisibilityScope::default(),
            })
            .is_err());
    }
}

#[tokio::test]
async fn routing_with_only_code_never_suggests_a_removed_fallback() {
    let host = ModeHost::new();
    for mode in SessionMode::ALL.into_iter().filter(|mode| *mode != Code) {
        host.remove_mode(mode).unwrap();
    }
    let model = Model(|prompt: &str| {
        assert!(!prompt.contains("chat"));
        Ok("code".into())
    });
    assert_eq!(host.route("{}", &model).await, Ok((Code, None)));
    host.remove_mode(Code).unwrap();
    let unused = Model(|_: &str| panic!("no candidates"));
    assert_eq!(
        host.route("{}", &unused).await,
        Err(RouteError::Unavailable)
    );
}

#[tokio::test]
async fn concurrent_turns_use_their_own_model_and_context() {
    struct Turn(&'static str, &'static str);
    #[async_trait::async_trait]
    impl ModeModel for Turn {
        async fn decide(&self, prompt: &str) -> Result<String, String> {
            tokio::task::yield_now().await;
            assert!(prompt.contains(self.0));
            Ok(self.1.into())
        }
    }
    let host = Arc::new(ModeHost::new());
    let run = |turn: Turn| {
        let host = host.clone();
        tokio::spawn(async move { host.route(turn.0, &turn).await })
    };
    let first = run(Turn(r#"{"task":"fix login"}"#, "code"));
    let second = run(Turn(r#"{"task":"weekly report"}"#, "work"));
    assert_eq!(first.await.unwrap(), Ok((Code, None)));
    assert_eq!(second.await.unwrap(), Ok((Work, None)));
}

#[tokio::test]
async fn trade_removed_during_route() {
    let host = ModeHost::new();
    let model = Model(|prompt: &str| {
        assert!(prompt.contains("trade"));
        host.remove_mode(SessionMode::Trade).unwrap();
        host.install_mode(SessionMode::Trade, "Simulation analysis")
            .unwrap();
        Ok("trade".into())
    });
    assert_eq!(host.route("{}", &model).await, Err(RouteError::Revoked));
}

#[tokio::test]
async fn trade_history_after_disable() {
    assert_eq!(SessionMode::ALL.len(), 6);
    assert_eq!(SessionMode::from_id("trade"), Some(SessionMode::Trade));
    let host = ModeHost::new();
    let saved = json!(host.require_mode(SessionMode::Trade).unwrap());
    assert!(host.remove_mode(SessionMode::Trade).unwrap());
    let history_mode_id = serde_json::from_value::<SessionMode>(saved).unwrap().id();
    assert_eq!(history_mode_id, "trade");
    assert!(host.require_mode(SessionMode::Trade).is_err());
    assert!(!host.installed_modes().contains(&SessionMode::Trade));
    let model = Model(|prompt: &str| {
        assert!(!prompt.contains("trade"));
        Ok("trade".into())
    });
    assert_eq!(
        host.route("{}", &model).await,
        Err(RouteError::InvalidOutput)
    );
}

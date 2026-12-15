//! Standalone fixture compiled against the same rlib as each measured server.
use alephcore::error::Result;
use alephcore::mcp::jsonrpc::mcp::{PromptRole, SamplingContent, SamplingMessage, SamplingRequest};
use alephcore::mcp::sampling_bridge;
use alephcore::providers::adapter::{ProviderResponse, RequestPayload};
use alephcore::providers::AiProvider;
use alephcore::thinker::{MultiProviderRegistry, ProviderRegistry};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;
use std::time::Instant;

struct Reply(&'static str, AtomicUsize);

impl AiProvider for Reply {
    fn process<'a>(
        &'a self,
        _: RequestPayload<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
        Box::pin(async {
            self.1.fetch_add(1, SeqCst);
            Ok(ProviderResponse::text_only(self.0.into()))
        })
    }
    fn name(&self) -> &str {
        self.0
    }
    fn color(&self) -> &str {
        "#000"
    }
}

fn request() -> SamplingRequest {
    SamplingRequest {
        messages: vec![SamplingMessage {
            role: PromptRole::User,
            content: SamplingContent::Text {
                text: "hello".into(),
            },
        }],
        model_preferences: None,
        system_prompt: None,
        include_context: None,
        max_tokens: None,
    }
}

fn main() {
    let phase = std::env::args().nth(1).unwrap();
    let a = Arc::new(Reply("A", AtomicUsize::new(0)));
    let b = Arc::new(Reply("B", AtomicUsize::new(0)));
    let registry = Arc::new(MultiProviderRegistry::new("alpha".into(), a.clone()));
    let held = registry.default_provider();
    #[cfg(live_resolver)]
    sampling_bridge::register_sampling_resolver(registry.clone());
    #[cfg(not(live_resolver))]
    sampling_bridge::register_sampling_llm(held.clone());
    if phase == "denied" {
        registry.register("alpha".into(), b.clone());
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut records = Vec::with_capacity(35);
        for index in 0..35 {
            let sample = request();
            let start = Instant::now();
            let mut published = start;
            let response = match phase.as_str() {
                "stable" | "rotate" => {
                    if phase == "rotate" {
                        let backend = if index % 2 == 0 { &b } else { &a };
                        registry.register("alpha".into(), backend.clone());
                        published = Instant::now();
                    }
                    sampling_bridge::serve_sampling(sample)
                        .await
                        .map(|reply| match reply.content {
                            SamplingContent::Text { text } => text,
                            _ => panic!("unexpected sampling content"),
                        })
                }
                "denied" | "bound" => held
                    .process(RequestPayload::new(&[]))
                    .await
                    .map(|r| r.text_content()),
                "resolve" => registry
                    .default_provider()
                    .process(RequestPayload::new(&[]))
                    .await
                    .map(|r| r.text_content()),
                _ => panic!("unknown phase"),
            };
            let end = Instant::now();
            let elapsed = end.duration_since(published).as_nanos();
            let publish_ns = published.duration_since(start).as_nanos();
            let outcome = match response {
                Ok(text) => text,
                Err(alephcore::error::AlephError::PermissionDenied { .. }) => "denied".to_owned(),
                Err(other) => panic!("unexpected response: {other:?}"),
            };
            records.push((
                elapsed,
                publish_ns,
                outcome,
                a.1.swap(0, SeqCst),
                b.1.swap(0, SeqCst),
            ));
        }
        for (ns, publish_ns, outcome, ca, cb) in records {
            println!("{ns} {publish_ns} {outcome} {ca} {cb}");
        }
    });
}

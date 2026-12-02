//! Media generation registries, providers and probes.

use std::{future::Future, pin::Pin};

pub mod error;
pub mod probe;
pub mod providers;
pub mod registry;
pub mod voice_catalog;

pub use aleph_generation_api::{
    types, GenerationData, GenerationMetadata, GenerationOutput, GenerationParams,
    GenerationParamsBuilder, GenerationProgress, GenerationProvider, GenerationRequest,
    GenerationType, VoiceInfo,
};
pub use error::{GenerationError, GenerationResult};
pub use probe::{probe_generation_provider, GenerationProbeOutcome};
pub use registry::GenerationProviderRegistry;
pub use voice_catalog::static_voices_for_provider_type;

/// Mock generation provider for testing
///
/// This provider returns predictable mock responses and can be configured
/// for different scenarios including success, errors, and delays.
///
/// Gated behind `#[cfg(test)]` so a production binary cannot accidentally
/// ship a mock provider as if it were real. Every call site that previously
/// imported `MockGenerationProvider` from this module lives in a
/// `#[cfg(test)] mod tests` block (`src/gateway/voice/outbound.rs`,
/// `src/tools/probes/generation.rs`); the doctest below uses `rust,ignore`
/// so the example compiles under both configurations.
///
/// # Example
///
/// ```rust,ignore
/// use alephcore::generation::{MockGenerationProvider, GenerationRequest, GenerationProvider};
///
/// # tokio_test::block_on(async {
/// let provider = MockGenerationProvider::new("mock-dalle");
///
/// let request = GenerationRequest::image("A test image");
/// let output = provider.generate(request).await.unwrap();
///
/// assert!(output.data.is_url());
/// # });
/// ```
#[doc(hidden)]
pub struct MockGenerationProvider {
    name: String,
    color: String,
    supported_types: Vec<GenerationType>,
    should_fail: bool,
    error_message: Option<String>,
}

impl MockGenerationProvider {
    /// Create a new mock provider with the given name
    ///
    /// By default, supports Image and Speech generation.
    pub fn new<S: Into<String>>(name: S) -> Self {
        Self {
            name: name.into(),
            color: "#808080".to_string(),
            supported_types: vec![GenerationType::Image, GenerationType::Speech],
            should_fail: false,
            error_message: None,
        }
    }

    /// Set the color for this mock provider
    pub fn with_color<S: Into<String>>(mut self, color: S) -> Self {
        self.color = color.into();
        self
    }

    /// Set the supported generation types
    #[must_use]
    pub fn with_types(mut self, types: Vec<GenerationType>) -> Self {
        self.supported_types = types;
        self
    }

    /// Configure the provider to fail with an error
    pub fn with_failure<S: Into<String>>(mut self, message: S) -> Self {
        self.should_fail = true;
        self.error_message = Some(message.into());
        self
    }

    /// Create a mock provider that supports all generation types
    pub fn all_types<S: Into<String>>(name: S) -> Self {
        Self {
            name: name.into(),
            color: "#808080".to_string(),
            supported_types: vec![
                GenerationType::Image,
                GenerationType::Video,
                GenerationType::Audio,
                GenerationType::Speech,
                GenerationType::Transcription,
            ],
            should_fail: false,
            error_message: None,
        }
    }

    /// Create a mock provider for image generation only
    pub fn image_only<S: Into<String>>(name: S) -> Self {
        Self {
            name: name.into(),
            color: "#808080".to_string(),
            supported_types: vec![GenerationType::Image],
            should_fail: false,
            error_message: None,
        }
    }
}

#[doc(hidden)]
impl GenerationProvider for MockGenerationProvider {
    fn generate(
        &self,
        request: GenerationRequest,
    ) -> Pin<Box<dyn Future<Output = GenerationResult<GenerationOutput>> + Send + '_>> {
        let name = self.name.clone();
        let should_fail = self.should_fail;
        let error_message = self.error_message.clone();

        Box::pin(async move {
            if should_fail {
                return Err(GenerationError::provider(
                    error_message.unwrap_or_else(|| "Mock error".to_string()),
                    Some(500),
                    name,
                ));
            }

            // Generate a mock URL based on the generation type
            let url = match request.generation_type {
                GenerationType::Image => {
                    format!("https://mock.example.com/{name}/image.png")
                }
                GenerationType::Video => {
                    format!("https://mock.example.com/{name}/video.mp4")
                }
                GenerationType::Audio => {
                    format!("https://mock.example.com/{name}/audio.mp3")
                }
                GenerationType::Speech => {
                    format!("https://mock.example.com/{name}/speech.mp3")
                }
                GenerationType::Transcription => {
                    format!("https://mock.example.com/{name}/transcription.json")
                }
            };

            let data = GenerationData::url(url);
            let metadata = GenerationMetadata::new()
                .with_provider(name.clone())
                .with_model("mock-model")
                .with_revised_prompt(format!("Mock processed: {}", request.prompt));

            let mut output =
                GenerationOutput::new(request.generation_type, data).with_metadata(metadata);

            if let Some(id) = request.request_id {
                output = output.with_request_id(id);
            }

            Ok(output)
        })
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn supported_types(&self) -> Vec<GenerationType> {
        self.supported_types.clone()
    }

    fn color(&self) -> &str {
        &self.color
    }

    fn default_model(&self) -> Option<&str> {
        Some("mock-model")
    }
}

/// Create a mock generation provider for testing
///
/// Returns an `Arc<dyn GenerationProvider>` wrapping a `MockGenerationProvider`.
/// This is useful for testing services that require a `GenerationProvider`.
///
/// # Example
///
/// ```rust
/// use alephcore::generation::create_mock_generation_provider;
///
/// let provider = create_mock_generation_provider();
/// assert_eq!(provider.name(), "mock");
/// ```
#[must_use]
pub fn create_mock_generation_provider() -> crate::sync_primitives::Arc<dyn GenerationProvider> {
    crate::sync_primitives::Arc::new(MockGenerationProvider::new("mock"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_primitives::Arc;

    // === Trait object tests ===

    #[tokio::test]
    async fn test_provider_trait_object() {
        let provider: Arc<dyn GenerationProvider> = Arc::new(MockGenerationProvider::new("test"));

        // Test generate method
        let request = GenerationRequest::image("A test image");
        let output = provider.generate(request).await.unwrap();

        assert!(output.data.is_url());
        assert_eq!(output.generation_type, GenerationType::Image);

        // Test metadata methods
        assert_eq!(provider.name(), "test");
        assert_eq!(provider.color(), "#808080");
    }

    #[tokio::test]
    async fn test_provider_generate_different_types() {
        let provider = MockGenerationProvider::all_types("multi");

        // Image
        let image_request = GenerationRequest::image("An image");
        let image_output = provider.generate(image_request).await.unwrap();
        assert_eq!(image_output.generation_type, GenerationType::Image);
        assert!(image_output.data.as_url().unwrap().contains("image.png"));

        // Video
        let video_request = GenerationRequest::video("A video");
        let video_output = provider.generate(video_request).await.unwrap();
        assert_eq!(video_output.generation_type, GenerationType::Video);
        assert!(video_output.data.as_url().unwrap().contains("video.mp4"));

        // Audio
        let audio_request = GenerationRequest::audio("Some music");
        let audio_output = provider.generate(audio_request).await.unwrap();
        assert_eq!(audio_output.generation_type, GenerationType::Audio);
        assert!(audio_output.data.as_url().unwrap().contains("audio.mp3"));

        // Speech
        let speech_request = GenerationRequest::speech("Hello world");
        let speech_output = provider.generate(speech_request).await.unwrap();
        assert_eq!(speech_output.generation_type, GenerationType::Speech);
        assert!(speech_output.data.as_url().unwrap().contains("speech.mp3"));
    }

    #[test]
    fn test_provider_supports() {
        let image_only = MockGenerationProvider::image_only("dalle");

        assert!(image_only.supports(GenerationType::Image));
        assert!(!image_only.supports(GenerationType::Video));
        assert!(!image_only.supports(GenerationType::Audio));
        assert!(!image_only.supports(GenerationType::Speech));

        let all_types = MockGenerationProvider::all_types("all");

        assert!(all_types.supports(GenerationType::Image));
        assert!(all_types.supports(GenerationType::Video));
        assert!(all_types.supports(GenerationType::Audio));
        assert!(all_types.supports(GenerationType::Speech));
    }

    #[test]
    fn test_provider_supported_types() {
        let provider = MockGenerationProvider::new("test");

        let types = provider.supported_types();
        assert_eq!(types.len(), 2);
        assert!(types.contains(&GenerationType::Image));
        assert!(types.contains(&GenerationType::Speech));
    }

    #[test]
    fn test_provider_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Arc<dyn GenerationProvider>>();
    }

    // === MockGenerationProvider tests ===

    #[test]
    fn test_mock_provider_new() {
        let provider = MockGenerationProvider::new("dalle");

        assert_eq!(provider.name(), "dalle");
        assert_eq!(provider.color(), "#808080");
        assert_eq!(provider.default_model(), Some("mock-model"));
    }

    #[test]
    fn test_mock_provider_with_color() {
        let provider = MockGenerationProvider::new("dalle").with_color("#FF0000");

        assert_eq!(provider.color(), "#FF0000");
    }

    #[test]
    fn test_mock_provider_with_types() {
        let provider = MockGenerationProvider::new("test")
            .with_types(vec![GenerationType::Video, GenerationType::Audio]);

        assert!(provider.supports(GenerationType::Video));
        assert!(provider.supports(GenerationType::Audio));
        assert!(!provider.supports(GenerationType::Image));
    }

    #[tokio::test]
    async fn test_mock_provider_failure() {
        let provider = MockGenerationProvider::new("failing").with_failure("Test error message");

        let request = GenerationRequest::image("test");
        let result = provider.generate(request).await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(err.to_string().contains("Test error message"));
    }

    #[tokio::test]
    async fn test_mock_provider_with_request_id() {
        let provider = MockGenerationProvider::new("test");

        let request = GenerationRequest::image("test").with_request_id("req-123");

        let output = provider.generate(request).await.unwrap();

        assert_eq!(output.request_id, Some("req-123".to_string()));
    }

    #[tokio::test]
    async fn test_mock_provider_metadata() {
        let provider = MockGenerationProvider::new("dalle");

        let request = GenerationRequest::image("A beautiful sunset");
        let output = provider.generate(request).await.unwrap();

        assert_eq!(output.metadata.provider, Some("dalle".to_string()));
        assert_eq!(output.metadata.model, Some("mock-model".to_string()));
        assert!(output.metadata.revised_prompt.is_some());
        assert!(output
            .metadata
            .revised_prompt
            .unwrap()
            .contains("A beautiful sunset"));
    }

    // === Default method tests ===

    #[tokio::test]
    async fn test_check_progress_not_supported() {
        let provider = MockGenerationProvider::new("test");

        let result = provider.check_progress("job-123").await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(
            err,
            GenerationError::UnsupportedFeatureError { .. }
        ));
    }

    #[tokio::test]
    async fn test_cancel_not_supported() {
        let provider = MockGenerationProvider::new("test");

        let result = provider.cancel("job-123").await;

        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(matches!(
            err,
            GenerationError::UnsupportedFeatureError { .. }
        ));
    }

    // === Factory function tests ===

    #[test]
    fn test_create_mock_generation_provider() {
        let provider = create_mock_generation_provider();

        assert_eq!(provider.name(), "mock");
        assert!(provider.supports(GenerationType::Image));
    }

    #[tokio::test]
    async fn test_create_mock_generation_provider_works() {
        let provider = create_mock_generation_provider();

        let request = GenerationRequest::image("test");
        let output = provider.generate(request).await.unwrap();

        assert!(output.data.is_url());
    }

    // === Integration tests ===

    #[tokio::test]
    async fn test_full_generation_flow() {
        // Create provider
        let provider: Arc<dyn GenerationProvider> =
            Arc::new(MockGenerationProvider::new("dalle").with_color("#10a37f"));

        // Build request with params
        let params = GenerationParams::builder()
            .width(1024)
            .height(1024)
            .quality("hd")
            .style("vivid")
            .n(1)
            .build();

        let request = GenerationRequest::image("A majestic mountain landscape")
            .with_params(params)
            .with_request_id("req-001")
            .with_user_id("user-123");

        // Generate
        let output = provider.generate(request).await.unwrap();

        // Verify output
        assert_eq!(output.generation_type, GenerationType::Image);
        assert!(output.data.is_url());
        assert_eq!(output.request_id, Some("req-001".to_string()));
        assert_eq!(output.metadata.provider, Some("dalle".to_string()));

        // Verify provider info
        assert_eq!(provider.name(), "dalle");
        assert_eq!(provider.color(), "#10a37f");
        assert!(provider.supports(GenerationType::Image));
    }
}

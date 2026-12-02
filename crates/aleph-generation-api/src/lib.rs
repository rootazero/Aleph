//! Shared media generation types and provider contract.

use serde::{Deserialize, Serialize};
use std::{future::Future, pin::Pin};

pub mod error;
pub mod types;
pub use error::{GenerationError, GenerationResult};

/// Information about a voice supported by a generation provider
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceInfo {
    /// Unique identifier for the voice (used in API calls)
    pub id: String,
    /// Human-readable display name
    pub name: String,
    /// Gender descriptor (e.g. "male", "female", "neutral")
    pub gender: String,
    /// Short description of the voice character
    pub description: String,
}

pub use types::{
    GenerationData, GenerationMetadata, GenerationOutput, GenerationParams,
    GenerationParamsBuilder, GenerationProgress, GenerationRequest, GenerationType,
};

/// Unified interface for media generation providers
///
/// All media generation backends (DALL-E, Stable Diffusion, Runway, `ElevenLabs`, etc.)
/// implement this trait to provide a consistent API for generating media content.
///
/// # Thread Safety
///
/// The trait extends `Send + Sync` to ensure providers can be safely shared
/// across async tasks and stored in `Arc<dyn GenerationProvider>`.
///
/// # Async Design
///
/// All generation operations are async to avoid blocking the runtime during
/// API calls or long-running generation jobs.
///
/// # Example Implementation
///
/// ```rust,ignore
/// use aleph_generation_api::{
///     GenerationProvider, GenerationRequest, GenerationOutput, GenerationResult,
///     GenerationType, GenerationData,
/// };
/// use std::future::Future;
/// use std::pin::Pin;
///
/// struct MyProvider {
///     name: String,
/// }
///
/// impl GenerationProvider for MyProvider {
///     fn generate(
///         &self,
///         request: GenerationRequest,
///     ) -> Pin<Box<dyn Future<Output = GenerationResult<GenerationOutput>> + Send + '_>> {
///         Box::pin(async move {
///             // Perform generation...
///             Ok(GenerationOutput::new(
///                 request.generation_type,
///                 GenerationData::url("https://example.com/image.png"),
///             ))
///         })
///     }
///
///     fn name(&self) -> &str {
///         &self.name
///     }
///
///     fn supported_types(&self) -> Vec<GenerationType> {
///         vec![GenerationType::Image]
///     }
/// }
/// ```
pub trait GenerationProvider: Send + Sync {
    /// Generate media from a request
    ///
    /// # Arguments
    ///
    /// * `request` - The generation request containing prompt, type, and parameters
    ///
    /// # Returns
    ///
    /// * `Ok(GenerationOutput)` - The generated media with metadata
    /// * `Err(GenerationError)` - Various errors:
    ///   - `AuthenticationError`: Invalid API key
    ///   - `RateLimitError`: Too many requests
    ///   - `ContentFilteredError`: Content blocked by safety filters
    ///   - `TimeoutError`: Generation took too long
    ///   - `ProviderError`: Provider returned an error
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use aleph_generation_api::{GenerationProvider, GenerationRequest};
    ///
    /// async fn generate_image(provider: &dyn GenerationProvider) {
    ///     let request = GenerationRequest::image("A cat wearing a hat");
    ///     let output = provider.generate(request).await.unwrap();
    ///     println!("Generated: {:?}", output.data);
    /// }
    /// ```
    fn generate(
        &self,
        request: GenerationRequest,
    ) -> Pin<Box<dyn Future<Output = GenerationResult<GenerationOutput>> + Send + '_>>;

    /// Get provider name for logging and routing
    ///
    /// # Returns
    ///
    /// Provider identifier (e.g., "dalle", "stable-diffusion", "elevenlabs")
    fn name(&self) -> &str;

    /// Get the list of generation types this provider supports
    ///
    /// # Returns
    ///
    /// Vector of supported generation types
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use aleph_generation_api::{GenerationProvider, GenerationType};
    ///
    /// fn check_support(provider: &dyn GenerationProvider) {
    ///     let types = provider.supported_types();
    ///     if types.contains(&GenerationType::Image) {
    ///         println!("{} supports image generation", provider.name());
    ///     }
    /// }
    /// ```
    fn supported_types(&self) -> Vec<GenerationType>;

    /// Check if this provider supports a specific generation type
    ///
    /// # Arguments
    ///
    /// * `gen_type` - The generation type to check
    ///
    /// # Returns
    ///
    /// `true` if the provider supports this type, `false` otherwise
    ///
    /// # Default Implementation
    ///
    /// Checks if `gen_type` is in `supported_types()`.
    fn supports(&self, gen_type: GenerationType) -> bool {
        self.supported_types().contains(&gen_type)
    }

    /// Get provider brand color for UI theming (optional)
    ///
    /// # Returns
    ///
    /// Hex color string (e.g., "#10a37f" for `OpenAI` green)
    ///
    /// # Default Implementation
    ///
    /// Returns a default gray color "#808080".
    fn color(&self) -> &str {
        "#808080"
    }

    /// Get the default model for this provider (optional)
    ///
    /// # Returns
    ///
    /// The default model name, or `None` if not applicable
    ///
    /// # Default Implementation
    ///
    /// Returns `None`.
    fn default_model(&self) -> Option<&str> {
        None
    }

    /// Check generation progress for long-running operations (optional)
    ///
    /// Some providers (especially video/audio) use async job polling.
    /// This method allows checking the progress of such operations.
    ///
    /// # Arguments
    ///
    /// * `job_id` - The job ID returned from an initial generate call
    ///
    /// # Returns
    ///
    /// * `Ok(GenerationProgress)` - Current progress information
    /// * `Err(GenerationError)` - Error checking progress
    ///
    /// # Default Implementation
    ///
    /// Returns an error indicating the feature is not supported.
    fn check_progress(
        &self,
        _job_id: &str,
    ) -> Pin<Box<dyn Future<Output = GenerationResult<GenerationProgress>> + Send + '_>> {
        Box::pin(async {
            Err(GenerationError::unsupported_feature(
                "Progress checking is not supported by this provider",
                "check_progress",
                self.name(),
            ))
        })
    }

    /// Cancel a generation job (optional)
    ///
    /// # Arguments
    ///
    /// * `job_id` - The job ID to cancel
    ///
    /// # Returns
    ///
    /// * `Ok(())` - Job cancelled successfully
    /// * `Err(GenerationError)` - Error cancelling job
    ///
    /// # Default Implementation
    ///
    /// Returns an error indicating the feature is not supported.
    fn cancel(
        &self,
        _job_id: &str,
    ) -> Pin<Box<dyn Future<Output = GenerationResult<()>> + Send + '_>> {
        Box::pin(async {
            Err(GenerationError::unsupported_feature(
                "Cancellation is not supported by this provider",
                "cancel",
                self.name(),
            ))
        })
    }

    /// Edit an existing image using a prompt (optional)
    ///
    /// This method supports image-to-image generation where an input image
    /// is modified based on a text prompt. Some providers call this "inpainting"
    /// or "image editing".
    ///
    /// # Arguments
    ///
    /// * `request` - The edit request containing the prompt and parameters
    ///   - `params.reference_image`: Required - base64-encoded input image or URL
    ///   - `prompt`: The edit instructions
    ///   - `params.mask`: Optional - base64-encoded mask image (transparent areas = edit regions)
    ///
    /// # Returns
    ///
    /// * `Ok(GenerationOutput)` - The edited image
    /// * `Err(GenerationError)` - Various errors including `UnsupportedFeatureError`
    ///
    /// # Default Implementation
    ///
    /// Returns an error indicating the feature is not supported.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use aleph_generation_api::{GenerationProvider, GenerationRequest, GenerationParams};
    ///
    /// async fn edit_image(provider: &dyn GenerationProvider) {
    ///     let request = GenerationRequest::image("Add a hat to the person")
    ///         .with_params(
    ///             GenerationParams::builder()
    ///                 .reference_image("base64_encoded_image_data")
    ///                 .build()
    ///         );
    ///     let output = provider.edit_image(request).await.unwrap();
    ///     println!("Edited: {:?}", output.data);
    /// }
    /// ```
    fn edit_image(
        &self,
        _request: GenerationRequest,
    ) -> Pin<Box<dyn Future<Output = GenerationResult<GenerationOutput>> + Send + '_>> {
        Box::pin(async {
            Err(GenerationError::unsupported_feature(
                "Image editing is not supported by this provider",
                "edit_image",
                self.name(),
            ))
        })
    }

    /// Check if this provider supports image editing
    ///
    /// # Returns
    ///
    /// `true` if the provider supports the `edit_image` method
    ///
    /// # Default Implementation
    ///
    /// Returns `false`.
    fn supports_image_editing(&self) -> bool {
        false
    }

    /// List available voices for speech synthesis (optional)
    ///
    /// Returns a list of voices supported by this provider.
    /// Non-speech providers should leave this as the default empty list.
    ///
    /// # Default Implementation
    ///
    /// Returns an empty `Vec`.
    fn list_voices(&self) -> Vec<VoiceInfo> {
        vec![]
    }
}

pub mod voices;

pub mod http;
pub mod url_normalize;

pub mod fal;
pub mod replicate;

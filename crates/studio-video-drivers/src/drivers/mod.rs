use crate::{http::HttpClient, types::*};
use async_trait::async_trait;

pub mod ark;
pub mod custom;
pub mod dashscope;
pub mod fal;
pub mod minimax;
pub mod openai_compat;
pub mod openrouter;
pub mod replicate;

mod media;
mod metadata;
use media::*;

#[async_trait]
pub trait MediaDriver: Send + Sync {
    fn descriptor(&self) -> &'static DriverDescriptor;
    fn default_base_url(&self, operation: Operation) -> &'static str;

    /// Performs at most one generation submission. Queued results can be persisted.
    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError>;

    /// Reads the status and any output of an already accepted job.
    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError>;

    async fn wait(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        http.bounded_poll(&job.id, || self.poll(http, job)).await
    }

    async fn execute(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        let submitted = self.submit(http, request).await?;
        if submitted.state.terminal() {
            return Ok(submitted);
        }
        let job = submitted.remote_job(request.operation).ok_or_else(|| {
            DriverError::ambiguous(
                "accepted job lacks a polling handle",
                submitted.remote_job_id.as_deref(),
            )
        })?;
        let mut result = self.wait(http, &job).await?;
        result.warnings.splice(0..0, submitted.warnings);
        Ok(result)
    }
}

/// The registered default driver instances. Each driver owns its descriptor.
static BUILTIN_DRIVERS: [&'static dyn MediaDriver; 8] = [
    &custom::GATEWAY,
    &openai_compat::OpenAiCompatible,
    &openrouter::OpenRouter,
    &fal::Fal,
    &replicate::Replicate,
    &dashscope::DashScope,
    &ark::Ark,
    &minimax::MiniMax,
];

/// Read-only registry over the built-in drivers.
pub struct MediaDriverRegistry {
    drivers: &'static [&'static dyn MediaDriver; 8],
}

impl MediaDriverRegistry {
    pub const fn new(drivers: &'static [&'static dyn MediaDriver; 8]) -> Self {
        Self { drivers }
    }

    pub fn drivers(&self) -> &'static [&'static dyn MediaDriver] {
        self.drivers
    }

    pub fn get(&self, id: &str) -> Option<&'static dyn MediaDriver> {
        self.drivers
            .iter()
            .copied()
            .find(|driver| driver.descriptor().id == id)
    }

    pub fn descriptors(&self) -> Vec<DriverDescriptor> {
        self.drivers
            .iter()
            .map(|driver| driver.descriptor().clone())
            .collect()
    }
}

static REGISTRY: MediaDriverRegistry = MediaDriverRegistry::new(&BUILTIN_DRIVERS);

/// The process-wide registry of built-in media protocol drivers.
pub fn registry() -> &'static MediaDriverRegistry {
    &REGISTRY
}

/// The registered default drivers.
pub fn builtin_drivers() -> [&'static dyn MediaDriver; 8] {
    BUILTIN_DRIVERS
}

pub fn driver_by_id(id: &str) -> Option<&'static dyn MediaDriver> {
    registry().get(id)
}

pub fn list_driver_descriptors() -> Vec<DriverDescriptor> {
    registry().descriptors()
}

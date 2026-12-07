use crate::{http::HttpClient, types::*};
use async_trait::async_trait;
use std::sync::{Arc, OnceLock};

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
    fn descriptor(&self) -> &DriverDescriptor;
    fn default_base_url(&self, operation: Operation) -> &str;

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

struct BuiltinDriverRef(&'static dyn MediaDriver);

#[async_trait]
impl MediaDriver for BuiltinDriverRef {
    fn descriptor(&self) -> &DriverDescriptor {
        self.0.descriptor()
    }

    fn default_base_url(&self, operation: Operation) -> &str {
        self.0.default_base_url(operation)
    }

    async fn submit(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        self.0.submit(http, request).await
    }

    async fn poll(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        self.0.poll(http, job).await
    }

    async fn wait(
        &self,
        http: &HttpClient,
        job: &RemoteJob,
    ) -> Result<MediaDriverResult, DriverError> {
        self.0.wait(http, job).await
    }

    async fn execute(
        &self,
        http: &HttpClient,
        request: &MediaDriverRequest,
    ) -> Result<MediaDriverResult, DriverError> {
        self.0.execute(http, request).await
    }
}

/// Extensible registry of media protocol drivers.
#[derive(Clone, Default)]
pub struct MediaDriverRegistry {
    drivers: Vec<Arc<dyn MediaDriver>>,
}

impl MediaDriverRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        for driver in BUILTIN_DRIVERS {
            registry.register(Arc::new(BuiltinDriverRef(driver)));
        }
        registry
    }

    pub fn from_drivers(drivers: impl IntoIterator<Item = Arc<dyn MediaDriver>>) -> Self {
        let mut registry = Self::new();
        for driver in drivers {
            registry.register(driver);
        }
        registry
    }

    pub fn register(&mut self, driver: Arc<dyn MediaDriver>) {
        let id = driver.descriptor().id.clone();
        if let Some(existing) = self.drivers.iter_mut().find(|d| d.descriptor().id == id) {
            *existing = driver;
        } else {
            self.drivers.push(driver);
        }
    }

    pub fn drivers(&self) -> &[Arc<dyn MediaDriver>] {
        &self.drivers
    }

    pub fn get(&self, id: &str) -> Option<&dyn MediaDriver> {
        self.drivers
            .iter()
            .find(|driver| driver.descriptor().id == id)
            .map(Arc::as_ref)
    }

    pub fn get_arc(&self, id: &str) -> Option<Arc<dyn MediaDriver>> {
        self.drivers
            .iter()
            .find(|driver| driver.descriptor().id == id)
            .cloned()
    }

    pub fn descriptors(&self) -> Vec<DriverDescriptor> {
        self.drivers
            .iter()
            .map(|driver| driver.descriptor().clone())
            .collect()
    }
}

static REGISTRY: OnceLock<MediaDriverRegistry> = OnceLock::new();

/// The process-wide registry of built-in media protocol drivers.
pub fn registry() -> &'static MediaDriverRegistry {
    REGISTRY.get_or_init(MediaDriverRegistry::with_builtins)
}

/// The registered default drivers.
pub fn builtin_drivers() -> [&'static dyn MediaDriver; 8] {
    BUILTIN_DRIVERS
}

pub fn driver_by_id(id: &str) -> Option<&'static dyn MediaDriver> {
    BUILTIN_DRIVERS
        .iter()
        .copied()
        .find(|driver| driver.descriptor().id == id)
}

pub fn list_driver_descriptors() -> Vec<DriverDescriptor> {
    registry().descriptors()
}

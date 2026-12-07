use crate::{http::HttpClient, types::*};
use async_trait::async_trait;
use std::collections::BTreeMap;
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
pub(crate) mod metadata;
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
    versions: BTreeMap<String, u64>,
}

impl MediaDriverRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_builtins() -> Self {
        let mut registry = Self::new();
        for driver in BUILTIN_DRIVERS {
            registry
                .try_register(Arc::new(BuiltinDriverRef(driver)))
                .expect("built-in media driver IDs are unique");
        }
        registry
    }

    /// Builds a registry from an iterator of drivers, rejecting duplicate `driver_id`s.
    ///
    /// # Errors
    /// Returns [`DriverError::Permanent`] if any driver has an empty or duplicate `driver_id`.
    pub fn try_from_drivers(
        drivers: impl IntoIterator<Item = Arc<dyn MediaDriver>>,
    ) -> Result<Self, DriverError> {
        let mut registry = Self::new();
        for driver in drivers {
            registry.try_register(driver)?;
        }
        Ok(registry)
    }

    /// Builds a registry from unique drivers.
    ///
    /// # Panics
    /// Panics if `drivers` contains duplicate or empty `driver_id` values.
    pub fn from_drivers(drivers: impl IntoIterator<Item = Arc<dyn MediaDriver>>) -> Self {
        Self::try_from_drivers(drivers).expect("duplicate or invalid driver_id in from_drivers")
    }

    /// Registers a new driver, rejecting empty or duplicate `driver_id`s.
    ///
    /// # Errors
    /// Returns [`DriverError::Permanent`] if `driver_id` is empty or already registered.
    pub fn try_register(&mut self, driver: Arc<dyn MediaDriver>) -> Result<(), DriverError> {
        let id = driver.descriptor().id.trim().to_owned();
        if id.is_empty() {
            return Err(DriverError::permanent("media driver id must not be empty"));
        }
        if self.drivers.iter().any(|d| d.descriptor().id == id) {
            return Err(DriverError::permanent(format!(
                "duplicate media driver id `{id}`; explicit version bump required to replace"
            )));
        }
        self.versions.insert(id, 1);
        self.drivers.push(driver);
        Ok(())
    }

    /// Registers a new driver, panicking on duplicate `driver_id`.
    ///
    /// Prefer [`Self::try_register`] for fallible registration or [`Self::replace_driver`]
    /// when replacing an existing driver with an explicit version bump.
    ///
    /// # Panics
    /// Panics if `driver` has an empty or duplicate `driver_id`.
    pub fn register(&mut self, driver: Arc<dyn MediaDriver>) {
        self.try_register(driver)
            .expect("duplicate or invalid media driver id");
    }

    /// Replaces an existing driver only when `new_version` strictly exceeds the current version.
    ///
    /// # Errors
    /// Returns [`DriverError::Permanent`] if the driver is not registered or `new_version`
    /// does not strictly bump the current version.
    pub fn replace_driver(
        &mut self,
        driver: Arc<dyn MediaDriver>,
        new_version: u64,
    ) -> Result<u64, DriverError> {
        let id = driver.descriptor().id.trim().to_owned();
        if id.is_empty() {
            return Err(DriverError::permanent("media driver id must not be empty"));
        }
        let Some(pos) = self.drivers.iter().position(|d| d.descriptor().id == id) else {
            return Err(DriverError::permanent(format!(
                "cannot replace unregistered media driver `{id}`"
            )));
        };
        let current_version = self.versions.get(&id).copied().unwrap_or(1);
        if new_version <= current_version {
            return Err(DriverError::permanent(format!(
                "replacing media driver `{id}` requires version > {current_version} (got {new_version})"
            )));
        }
        self.drivers[pos] = driver;
        self.versions.insert(id, new_version);
        Ok(new_version)
    }

    /// Returns the registration version of `id`, if registered.
    #[must_use]
    pub fn driver_version(&self, id: &str) -> Option<u64> {
        self.versions.get(id).copied()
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

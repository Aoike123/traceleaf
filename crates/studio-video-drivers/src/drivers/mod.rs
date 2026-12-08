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

/// Per-request routing identity and the opaque polling context reconstructed from the request.
pub struct PollBinding {
    pub version: String,
    pub handle: String,
}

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

    /// Returns a version identifier for the driver's active protocol/transform mapping, if pinned.
    fn protocol_transform_version(&self) -> Option<String> {
        None
    }

    fn poll_binding(
        &self,
        _http: &HttpClient,
        _options: Option<&serde_json::Value>,
    ) -> Result<Option<PollBinding>, DriverError> {
        Ok(None)
    }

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

    fn protocol_transform_version(&self) -> Option<String> {
        self.0.protocol_transform_version()
    }

    fn poll_binding(
        &self,
        http: &HttpClient,
        options: Option<&serde_json::Value>,
    ) -> Result<Option<PollBinding>, DriverError> {
        self.0.poll_binding(http, options)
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

/// Resolves the effective TTS output audio format for a speech request.
///
/// Considers explicit request `format`, driver-specific `providerOptions`/`options`
/// overrides (`response_format`, `audio_setting.format`, `audio_params.format`, `format`),
/// and each driver's default speech format. Returns `None` for non-speech operations.
#[must_use]
pub fn resolve_effective_audio_format(
    request: &MediaDriverRequest,
    driver: &dyn MediaDriver,
) -> Option<String> {
    if request.operation != Operation::Speech {
        return None;
    }
    let driver_id = driver.descriptor().id.as_str();
    let args = &request.args;
    let explicit_arg = args
        .get("format")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let opts = request.options(driver_id).ok();
    let opt_str = |pointer: &str| -> Option<&str> {
        opts.as_ref()?
            .pointer(pointer)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };

    let resolved = match driver_id {
        "openai-compatible" | "openrouter" => explicit_arg
            .or_else(|| opt_str("/response_format"))
            .or_else(|| opt_str("/format"))
            .unwrap_or("mp3"),
        "minimax" => opt_str("/audio_setting/format")
            .or(explicit_arg)
            .or_else(|| opt_str("/format"))
            .unwrap_or("mp3"),
        "ark" => {
            let raw = explicit_arg
                .or_else(|| opt_str("/format"))
                .or_else(|| opt_str("/audio_params/format"))
                .unwrap_or("mp3");
            if raw.eq_ignore_ascii_case("wav")
                && args
                    .get("strictParameters")
                    .and_then(serde_json::Value::as_bool)
                    != Some(true)
            {
                "mp3"
            } else {
                raw
            }
        }
        "dashscope" => explicit_arg.or_else(|| opt_str("/format")).unwrap_or("mp3"),
        _ => explicit_arg
            .or_else(|| opt_str("/response_format"))
            .or_else(|| opt_str("/audio_setting/format"))
            .or_else(|| opt_str("/audio_params/format"))
            .or_else(|| opt_str("/format"))
            .unwrap_or_else(|| {
                driver
                    .descriptor()
                    .supported_audio_formats()
                    .first()
                    .copied()
                    .unwrap_or("mp3")
            }),
    };
    Some(resolved.to_ascii_lowercase())
}

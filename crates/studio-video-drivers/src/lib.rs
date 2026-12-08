//! Native Rust media protocol drivers for Video Studio.
//!
//! A submitted job can be persisted and polled with the same provider account.
//! `execute` combines submission and bounded polling when a caller needs the final assets.
//!
//! ```no_run
//! use studio_video_drivers::{Credentials, DriverError, HttpClient, MediaDriverRequest, Operation, driver_by_id};
//! use serde_json::json;
//!
//! # async fn generate(credentials: Credentials) -> Result<(), DriverError> {
//! let driver = driver_by_id("replicate")
//!     .ok_or_else(|| DriverError::Permanent { message: "missing replicate driver".into() })?;
//! let http = HttpClient::new(driver.default_base_url(Operation::Image), credentials, Default::default())?;
//! let request = MediaDriverRequest::new(Operation::Image, json!({"prompt": "A blue heron"}));
//! let result = driver.submit(&http, &request).await?;
//! if !result.state.terminal()
//!     && let Some(job) = result.remote_job(request.operation)
//! {
//!     let completed = driver.wait(&http, &job).await?;
//!     assert!(completed.state.terminal());
//! }
//! # Ok(())
//! # }
//! ```

pub mod base64_util;
pub mod drivers;
pub mod http;
pub mod profiles;
pub mod transform;
pub mod types;

pub use drivers::{
    MediaDriver, MediaDriverRegistry, builtin_drivers, driver_by_id, list_driver_descriptors,
    registry, resolve_effective_audio_format,
};
pub use http::{Credentials, HttpClient, HttpConfig};
pub use profiles::{ModelProfile, model_profile, model_profiles};
pub use types::*;

#[cfg(test)]
mod tests;

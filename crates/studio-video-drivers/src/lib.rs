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

/// Computes a media artifact's SHA-256 without buffering the entire file.
pub fn media_sha256(mut reader: impl std::io::Read) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => digest.update(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in digest.finalize() {
        write!(&mut hex, "{byte:02x}").expect("writing to a String cannot fail");
    }
    Ok(hex)
}

#[cfg(test)]
mod tests;

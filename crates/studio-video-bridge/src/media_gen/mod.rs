//! Native media generation tool execution (`vw_generate_image`, `vw_generate_video`, `vw_synthesize_voice`)
//! backed by `os-pool` leases, `studio-video-drivers` HTTP execution, and `os-telemetry` persistence.

mod dispatch;
mod driver;
mod request;
mod voice;

pub(crate) use dispatch::execute_media_tool;
#[cfg(test)]
pub(crate) use driver::AssetDownloader;
pub(crate) use driver::{MediaGenContext, probe_media_endpoint};
pub use voice::{VoiceAssetResolver, VoiceAssetSample};

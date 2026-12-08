//! Payloads for the one-shot render protocol.

mod payloads;
pub use payloads::{
    RENDER_PROTOCOL_VERSION, RenderJobRecord, RenderJobSpec, RenderJobStatus, RenderQueueStats,
    RenderStatusEnvelope, WorkerHealth, WorkspaceScanSummary,
};

#[cfg(test)]
mod tests;

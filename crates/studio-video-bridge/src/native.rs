//! Adapts the synchronous Rust video tools to the async studio SDK.

use std::path::Path;

use os_studio_sdk::{StudioContextBlock, StudioError, StudioSessionCtx, ToolCall, ToolResult};
use serde_json::{Value, json};
use studio_video::tools::path_guard::RegisteredProjectRoots;
use studio_video::tools::{self, ToolError, VideoSessionCtx};

pub(super) fn error(e: ToolError) -> StudioError {
    match e {
        ToolError::Io(_) => StudioError::Message(e.to_string()),
        _ => StudioError::Validation(e.to_string()),
    }
}

fn session(ctx: &StudioSessionCtx) -> VideoSessionCtx {
    VideoSessionCtx {
        studio_id: ctx.studio_id.clone(),
        workspace_id: ctx.workspace_id.clone(),
        root_path: ctx.root_path.clone(),
        role_id: ctx.role_id.clone(),
        thread_id: ctx.thread_id.clone(),
        focus_json: ctx.focus_json.clone(),
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> tools::Result<T> + Send + 'static,
) -> Result<T, StudioError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| StudioError::Message(e.to_string()))?
        .map_err(error)
}

pub(super) fn drivers(driver_registry: &studio_video_drivers::MediaDriverRegistry) -> Value {
    json!(driver_registry.descriptors())
}

pub(super) async fn context(ctx: &StudioSessionCtx) -> Result<StudioContextBlock, StudioError> {
    let ctx = session(ctx);
    let block = blocking(move || tools::render_context(&ctx)).await?;
    Ok(StudioContextBlock {
        guide: block.guide,
        state: block.state,
        state_hash: block.state_hash,
    })
}

pub(super) async fn verify(
    ctx: &StudioSessionCtx,
    targets: &[String],
) -> Result<Vec<String>, StudioError> {
    let ctx = session(ctx);
    let targets = targets.to_vec();
    blocking(move || Ok(tools::verify_edits(&ctx, &targets))).await
}

pub(super) async fn local(
    data: &Path,
    roots: &RegisteredProjectRoots,
    kind: crate::tools::ToolKind,
    ctx: &StudioSessionCtx,
    call: &ToolCall,
) -> Result<ToolResult, StudioError> {
    let roots = roots.clone();
    let data = data.to_owned();
    let ctx = session(ctx);
    let call = call.clone();
    let output = blocking(move || {
        if matches!(
            kind,
            crate::tools::ToolKind::Import | crate::tools::ToolKind::FileOps
        ) {
            let protected = roots.read();
            let registered = protected.iter().cloned().collect::<Vec<_>>();
            return tools::dispatch_local_tool(
                &data,
                &registered,
                &ctx,
                &call.name,
                &call.arguments,
            );
        }
        tools::dispatch_local_tool(&data, &[], &ctx, &call.name, &call.arguments)
    })
    .await?;
    Ok(ToolResult {
        ok: output.ok,
        content: output.content,
        wrote_targets: output.wrote_targets,
        workspace_released: false,
    })
}

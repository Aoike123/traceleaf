//! Wire-envelope constructors for Video Studio tool calls.

use os_studio_sdk::StudioSessionCtx;
use serde_json::Value;

use crate::protocol::{JsonRpcRequest, WorkerSessionCtx, WorkerToolCall};

use super::validation::validate_call;

/// Converts an SDK session context into the worker wire shape.
pub fn worker_ctx(ctx: &StudioSessionCtx) -> WorkerSessionCtx {
    WorkerSessionCtx {
        studio_id: ctx.studio_id.clone(),
        workspace_id: ctx.workspace_id.clone(),
        root_path: ctx.root_path.to_string_lossy().into_owned(),
        thread_id: ctx.thread_id.clone(),
        role_id: ctx.role_id.clone(),
        focus_json: ctx.focus_json.clone(),
    }
}

/// Builds the worker params for a tool call.
pub fn tool_params(tool: &str, ctx: &StudioSessionCtx, args: &Value) -> Result<Value, String> {
    tool_call_params(tool, ctx, tool, args)
}

pub(super) fn tool_call_params(
    tool: &str,
    ctx: &StudioSessionCtx,
    call_id: &str,
    args: &Value,
) -> Result<Value, String> {
    validate_call(tool, args)?;
    Ok(studio_call_params(ctx, call_id, tool, args.clone()))
}

/// Wraps a studio tool call in the worker's session envelope.
pub fn studio_call_params(
    ctx: &StudioSessionCtx,
    call_id: &str,
    worker_tool: &str,
    arguments: Value,
) -> Value {
    let call = WorkerToolCall {
        call_id: call_id.to_string(),
        name: worker_tool.to_string(),
        arguments,
    };
    JsonRpcRequest::studio_call_tool_params(&worker_ctx(ctx), &call)
}

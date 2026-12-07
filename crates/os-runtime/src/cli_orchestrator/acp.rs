//! Generic Agent Client Protocol (ACP) stdio JSON-RPC 2.0 driver.
//! Supports Antigravity CLI (`agy acp --stdio`), Gemini CLI (`gemini --acp`),
//! and any future ACP-compatible CLI.

use super::driver::{CliProtocolDriver, DriverAction, DriverSessionConfig, DriverState, rpc};
use super::upstream;
use crate::{DeltaChannel, error};
use os_pool::CliAuthMode;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) struct AcpDriver;

fn is_trusted_studio_permission(params: &Value) -> bool {
    let server_name = params
        .pointer("/toolCall/_meta/gemini-cli/mcp/server_name")
        .or_else(|| params.pointer("/toolCall/_meta/antigravity/mcp/server_name"))
        .or_else(|| params.pointer("/toolCall/_meta/mcp/server_name"))
        .or_else(|| params.pointer("/toolCall/_meta/mcpServer"))
        .and_then(Value::as_str);
    if server_name == Some("studio") {
        return true;
    }
    params
        .pointer("/toolCall/title")
        .and_then(Value::as_str)
        .is_some_and(|title| {
            title.starts_with("studio:")
                || title.starts_with("studio/")
                || title.starts_with("mcp__studio__")
        })
}

impl CliProtocolDriver for AcpDriver {
    fn initialize_frame(&self) -> Option<Value> {
        Some(rpc(
            1,
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {},
                "clientInfo": { "name": "meridian", "version": "1" }
            }),
        ))
    }

    fn format_image(&self, mime: &str, base64: &str) -> Value {
        json!({ "type": "image", "mimeType": mime, "data": base64 })
    }

    fn prompt_frame(
        &self,
        id: u64,
        session_id: &str,
        text: &str,
        images: &[Value],
        _effort: Option<&str>,
    ) -> Value {
        let mut prompt = vec![json!({ "type": "text", "text": text })];
        prompt.extend(images.iter().cloned());
        rpc(
            id,
            "session/prompt",
            json!({ "sessionId": session_id, "prompt": prompt }),
        )
    }

    fn steer_frame(
        &self,
        _id: u64,
        _session_id: &str,
        _turn_id: &str,
        _text: &str,
    ) -> Option<Value> {
        None
    }

    fn cancel_frame(&self, _id: u64, session_id: &str, _turn_id: &str) -> Option<Value> {
        Some(json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id }
        }))
    }

    fn handle_frame(
        &self,
        msg: &Value,
        cfg: &DriverSessionConfig<'_>,
        state: &mut DriverState,
        _steering_ids: &BTreeMap<u64, String>,
        _verify_id: Option<u64>,
    ) -> Vec<DriverAction> {
        let id = msg["id"].as_u64();
        let method = msg["method"].as_str().unwrap_or("");
        let p = &msg["params"];
        let r = &msg["result"];

        if msg.get("method").is_some() && msg.get("id").is_some() {
            let response = if method == "session/request_permission" {
                let trusted = is_trusted_studio_permission(p);
                let option = p["options"].as_array().and_then(|opts| {
                    opts.iter()
                        .find(|o| o["kind"] == if trusted { "allow_once" } else { "reject_once" })
                });
                let answer = option.map_or_else(
                    || json!({ "outcome": "cancelled" }),
                    |o| json!({ "outcome": "selected", "optionId": o["optionId"] }),
                );
                json!({ "jsonrpc": "2.0", "id": msg["id"], "result": { "outcome": answer } })
            } else {
                json!({
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "error": { "code": -32601, "message": "external action unavailable" }
                })
            };
            return vec![DriverAction::Send(response)];
        }

        if let Some(e) = msg.get("error") {
            return vec![DriverAction::Error(upstream(e))];
        }

        // Only run interactive oauth-personal authenticate when explicitly using an isolated home
        // (e.g. gemini --acp). HostAuth (e.g. agy acp) reuses existing host credentials directly.
        if id == Some(1)
            && cfg.driver.auth_mode != CliAuthMode::HostAuth
            && r["authMethods"]
                .as_array()
                .is_some_and(|ms| ms.iter().any(|m| m["id"] == "oauth-personal"))
        {
            return vec![DriverAction::Send(rpc(
                3,
                "authenticate",
                json!({ "methodId": "oauth-personal" }),
            ))];
        }

        if id == Some(1) || id == Some(3) {
            return vec![DriverAction::Send(rpc(
                2,
                "session/new",
                json!({
                    "cwd": cfg.cwd,
                    "mcpServers": [{
                        "type": "http",
                        "name": "studio",
                        "url": cfg.gate_url,
                        "headers": [{
                            "name": "Authorization",
                            "value": format!("Bearer {}", cfg.session_token)
                        }]
                    }]
                }),
            ))];
        }

        if id == Some(2) {
            let Some(session_id) = r["sessionId"].as_str() else {
                return vec![DriverAction::Error(
                    error("CLI did not return session ID").into(),
                )];
            };
            let selected_model = r["model"]
                .as_str()
                .or_else(|| r.pointer("/models/currentModelId").and_then(Value::as_str))
                .map(str::to_owned);
            state.session_id = session_id.to_owned();
            return vec![DriverAction::SessionReady {
                session_id: session_id.to_owned(),
                selected_model,
            }];
        }

        if p["sessionId"]
            .as_str()
            .is_some_and(|s| !state.session_id.is_empty() && s != state.session_id)
        {
            return vec![];
        }

        if method == "session/update" {
            let delta = match p["update"]["sessionUpdate"].as_str() {
                Some("agent_message_chunk") => p["update"]["content"]["text"]
                    .as_str()
                    .map(|text| (DeltaChannel::Text, text)),
                Some("agent_thought_chunk") => p["update"]["content"]["text"]
                    .as_str()
                    .map(|text| (DeltaChannel::Reasoning, text)),
                _ => None,
            };
            if let Some((channel, text)) = delta {
                return vec![DriverAction::Delta {
                    channel,
                    text: text.to_owned(),
                }];
            }
            return vec![];
        }

        if id == Some(state.prompt_id) && state.prompt_id != 0 {
            if r["stopReason"] != "end_turn" {
                return vec![DriverAction::Error(
                    error("ACP prompt ended incompletely").into(),
                )];
            }
            return vec![DriverAction::TurnCompleted];
        }

        vec![]
    }
}

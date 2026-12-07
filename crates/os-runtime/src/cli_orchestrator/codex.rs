//! OpenAI Codex `codex app-server` stdio JSON-RPC driver.

use super::driver::{CliProtocolDriver, DriverAction, DriverSessionConfig, DriverState, rpc};
use super::upstream;
use crate::{DeltaChannel, error, wire};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) struct CodexAppServerDriver;

impl CliProtocolDriver for CodexAppServerDriver {
    fn initialize_frame(&self) -> Option<Value> {
        Some(rpc(
            1,
            "initialize",
            json!({
                "clientInfo": { "name": "meridian", "title": "Meridian", "version": "1" },
                "capabilities": {}
            }),
        ))
    }

    fn format_image(&self, mime: &str, base64: &str) -> Value {
        json!({ "type": "image", "url": format!("data:{mime};base64,{base64}") })
    }

    fn prompt_frame(
        &self,
        id: u64,
        session_id: &str,
        text: &str,
        images: &[Value],
        effort: Option<&str>,
    ) -> Value {
        let mut input = vec![json!({ "type": "text", "text": text })];
        input.extend(images.iter().cloned());
        let mut p = json!({ "threadId": session_id, "input": input });
        if let Some(e) = effort {
            p["effort"] = json!(e);
        }
        rpc(id, "turn/start", p)
    }

    fn steer_frame(&self, id: u64, session_id: &str, turn_id: &str, text: &str) -> Option<Value> {
        Some(rpc(
            id,
            "turn/steer",
            json!({
                "threadId": session_id,
                "expectedTurnId": turn_id,
                "input": [{ "type": "text", "text": text }]
            }),
        ))
    }

    fn cancel_frame(&self, id: u64, session_id: &str, turn_id: &str) -> Option<Value> {
        Some(rpc(
            id,
            "turn/interrupt",
            json!({ "threadId": session_id, "turnId": turn_id }),
        ))
    }

    fn handle_frame(
        &self,
        msg: &Value,
        cfg: &DriverSessionConfig<'_>,
        state: &mut DriverState,
        steering_ids: &BTreeMap<u64, String>,
        verify_id: Option<u64>,
    ) -> Vec<DriverAction> {
        let id = msg["id"].as_u64();
        let method = msg["method"].as_str().unwrap_or("");
        let p = &msg["params"];
        let r = &msg["result"];

        if msg.get("method").is_some() && msg.get("id").is_some() {
            return vec![DriverAction::Send(json!({
                "jsonrpc": "2.0",
                "id": msg["id"],
                "error": { "code": -32601, "message": "external action unavailable" }
            }))];
        }

        if let Some(req_id) = id.filter(|i| steering_ids.contains_key(i)) {
            return vec![DriverAction::SteerReply {
                request_id: req_id,
                ok: msg.get("error").is_none(),
            }];
        }

        if let Some(_req) = verify_id.filter(|req| id == Some(*req)) {
            return vec![DriverAction::VerifyReply {
                ok: msg.get("error").is_none(),
            }];
        }

        if let Some(e) = msg.get("error") {
            return vec![DriverAction::Error(upstream(e))];
        }

        if id == Some(1) {
            return vec![
                DriverAction::Send(json!({ "jsonrpc": "2.0", "method": "initialized" })),
                DriverAction::Send(rpc(
                    2,
                    "thread/start",
                    json!({
                        "cwd": cfg.cwd,
                        "sandbox": "read-only",
                        "approvalPolicy": "never",
                        "model": cfg.model
                    }),
                )),
            ];
        }

        if id == Some(2) {
            let Some(session_id) = r.pointer("/thread/id").and_then(Value::as_str) else {
                return vec![DriverAction::Error(
                    error("CLI did not return session ID").into(),
                )];
            };
            state.session_id = session_id.to_owned();
            return vec![DriverAction::SessionReady {
                session_id: session_id.to_owned(),
                selected_model: r["model"].as_str().map(str::to_owned),
            }];
        }

        if p["threadId"]
            .as_str()
            .is_some_and(|s| !state.session_id.is_empty() && s != state.session_id)
        {
            return vec![];
        }

        let mut actions = Vec::new();
        if id == Some(state.prompt_id) || method == "turn/started" {
            if let Some(turn_id) = r
                .pointer("/turn/id")
                .or_else(|| p.pointer("/turn/id"))
                .and_then(Value::as_str)
            {
                state.turn_id = turn_id.to_owned();
                actions.push(DriverAction::TurnStarted);
            }
        }

        if method == "thread/tokenUsage/updated" {
            let Some(remote_turn) = p["turnId"].as_str() else {
                return vec![DriverAction::Error(
                    error("missing usage turn ID").into(),
                )];
            };
            if p["threadId"].as_str() != Some(state.session_id.as_str())
                || (!state.turn_id.is_empty() && remote_turn != state.turn_id)
            {
                return vec![];
            }
            let last = &p["tokenUsage"]["last"];
            let total = &p["tokenUsage"]["total"];
            if !last.is_object() {
                return vec![DriverAction::Error(
                    error("missing last call token usage").into(),
                )];
            }
            let n = |field: &str| last[field].as_u64().unwrap_or_default();
            let reasoning = n("reasoningOutputTokens");
            let usage = wire::Usage {
                input: n("inputTokens"),
                cache_read: n("cachedInputTokens"),
                cache_write: n("cacheWriteInputTokens"),
                output: n("outputTokens").saturating_sub(reasoning),
                reasoning,
            };
            let Some(cumulative) = total["totalTokens"].as_u64() else {
                return vec![DriverAction::Error(
                    error("missing cumulative token count").into(),
                )];
            };
            let key = json!([
                "codex",
                cfg.endpoint,
                state.session_id,
                remote_turn,
                cumulative
            ])
            .to_string();
            return vec![DriverAction::Usage { key, usage }];
        }

        let delta = match method {
            "item/agentMessage/delta" => Some((DeltaChannel::Text, &p["delta"])),
            "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
                Some((DeltaChannel::Reasoning, &p["delta"]))
            }
            _ => None,
        };
        if let Some((channel, Some(text))) = delta.map(|(ch, v)| (ch, v.as_str())) {
            actions.push(DriverAction::Delta {
                channel,
                text: text.to_owned(),
            });
        }

        if method == "error" && p["willRetry"] != true {
            actions.push(DriverAction::Error(upstream(&p["error"])));
            return actions;
        }

        if method == "turn/completed" || method == "turn.completed" {
            if p.pointer("/turn/id")
                .and_then(Value::as_str)
                .is_some_and(|s| !state.turn_id.is_empty() && state.turn_id != s)
            {
                return actions;
            }
            if let Some(s) = p
                .pointer("/turn/status")
                .or_else(|| p.get("status"))
                .and_then(Value::as_str)
                && s != "completed"
            {
                actions.push(DriverAction::Error(upstream(
                    p.pointer("/turn/error").unwrap_or(&p["error"]),
                )));
                return actions;
            }
            actions.push(DriverAction::TurnCompleted);
        }

        actions
    }
}

//! DeepSeek Harness (`dsh`) drivers:
//! - `DshHeadlessDriver`: real `@deepseek-ai/dsh --profile headless --patch <yml> --json` NDJSON protocol.
//! - `DshRpcDriver`: legacy `dsh --stdio` JSON-RPC protocol preserved for existing tests.

use super::driver::{CliProtocolDriver, DriverAction, DriverSessionConfig, DriverState, rpc};
use super::upstream;
use crate::{DeltaChannel, error};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) struct DshRpcDriver;

impl CliProtocolDriver for DshRpcDriver {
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
                        "model": cfg.model,
                        "mcpServer": {
                            "url": cfg.gate_url,
                            "bearerTokenEnv": "MERIDIAN_STUDIO_TOKEN"
                        }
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

pub(super) struct DshHeadlessDriver;

impl CliProtocolDriver for DshHeadlessDriver {
    fn initialize_frame(&self) -> Option<Value> {
        None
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
        json!({
            "type": "dsh_prompt",
            "id": id,
            "session_id": (!session_id.is_empty()).then_some(session_id),
            "prompt": text,
            "images": images,
            "effort": effort,
        })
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

    fn cancel_frame(&self, _id: u64, _session_id: &str, _turn_id: &str) -> Option<Value> {
        None
    }

    fn single_shot(&self) -> bool {
        true
    }

    fn handle_frame(
        &self,
        msg: &Value,
        _cfg: &DriverSessionConfig<'_>,
        state: &mut DriverState,
        _steering_ids: &BTreeMap<u64, String>,
        _verify_id: Option<u64>,
    ) -> Vec<DriverAction> {
        if let Some(sid) = msg["session_id"]
            .as_str()
            .or_else(|| msg["sessionId"].as_str())
            .filter(|s| !s.is_empty())
        {
            state.session_id = sid.to_owned();
        }
        if let Some(e) = msg.get("error").filter(|v| !v.is_null()) {
            return vec![DriverAction::Error(upstream(e))];
        }
        let kind = msg["type"]
            .as_str()
            .or_else(|| msg["event"].as_str())
            .or_else(|| msg["method"].as_str())
            .unwrap_or("");
        match kind {
            "session" | "session.started" => {
                if let Some(sid) = msg["session_id"]
                    .as_str()
                    .or_else(|| msg["sessionId"].as_str())
                {
                    state.session_id = sid.to_owned();
                }
                vec![]
            }
            "reasoning_delta" | "thinking_delta" | "reasoning" => {
                let text = msg["delta"]
                    .as_str()
                    .or_else(|| msg["text"].as_str())
                    .unwrap_or("");
                if text.is_empty() {
                    vec![]
                } else {
                    vec![DriverAction::Delta {
                        channel: DeltaChannel::Reasoning,
                        text: text.to_owned(),
                    }]
                }
            }
            "text_delta" | "assistant_delta" | "message_delta" | "assistant" | "message" => {
                let text = msg["delta"]
                    .as_str()
                    .or_else(|| msg["text"].as_str())
                    .or_else(|| msg["content"].as_str())
                    .unwrap_or("");
                if text.is_empty() {
                    vec![]
                } else {
                    vec![DriverAction::Delta {
                        channel: DeltaChannel::Text,
                        text: text.to_owned(),
                    }]
                }
            }
            "done" | "turn.completed" | "turn/completed" | "result" => {
                if let Some(text) = msg["text"]
                    .as_str()
                    .or_else(|| msg["final_output"].as_str())
                    .filter(|s| !s.is_empty())
                    && msg["type"] == "result"
                {
                    return vec![
                        DriverAction::Delta {
                            channel: DeltaChannel::Text,
                            text: text.to_owned(),
                        },
                        DriverAction::TurnCompleted,
                    ];
                }
                if msg["ok"] == false {
                    return vec![DriverAction::Error(upstream(msg))];
                }
                vec![DriverAction::TurnCompleted]
            }
            "error" => vec![DriverAction::Error(upstream(msg))],
            _ => vec![],
        }
    }
}

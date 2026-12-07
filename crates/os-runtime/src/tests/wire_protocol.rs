use super::*;

#[test]
fn sse_rejects_oversized_lines_and_multiline_data_across_pushes() {
    const LIMIT: usize = 4 * 1024 * 1024;
    let mut line = SseParser::new(LlmProtocol::OpenaiCompletions);
    line.push(&vec![b'x'; LIMIT], |_, _| {}).unwrap();
    assert!(matches!(
        line.push(b"x", |_, _| {}),
        Err(WireError::Protocol(_))
    ));

    let mut data = SseParser::new(LlmProtocol::OpenaiCompletions);
    for _ in 0..2 {
        data.push(b"data:", |_, _| {}).unwrap();
        data.push(&vec![b'x'; LIMIT / 2 - 1], |_, _| {}).unwrap();
        data.push(b"\n", |_, _| {}).unwrap();
    }
    assert!(matches!(
        data.push(b"data:\n", |_, _| {}),
        Err(WireError::Protocol(_))
    ));
}

#[test]
fn arbitrary_byte_boundaries_all_protocols() {
    use LlmProtocol::*;
    let responses = ev(json!({"type":"response.output_text.delta","delta":"魚"}))
        + &ev(json!({"type":"response.reasoning_summary_text.delta","delta":"思"}))
        + &ev(
            json!({"type":"response.output_item.added","output_index":1,"item":{"type":"function_call","name":"write","call_id":"c"}}),
        )
        + &ev(
            json!({"type":"response.function_call_arguments.delta","output_index":1,"delta":"{\"file\":\"a\"}"}),
        )
        + &ev(
            json!({"type":"response.completed","response":{"usage":{"input_tokens":8,"output_tokens":7,"output_tokens_details":{"reasoning_tokens":2}}}}),
        );
    let anthropic = ev(json!({"type":"message_start","message":{"usage":{"input_tokens":8}}}))
        + &ev(
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        )
        + &ev(
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"魚"}}),
        )
        + &ev(
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"c","name":"write","input":{}}}),
        )
        + &ev(
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"file\":"}}),
        )
        + &ev(
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"a\"}"}}),
        )
        + &ev(json!({"type":"message_delta","usage":{"output_tokens":5}}))
        + &ev(json!({"type":"message_stop"}));
    let gemini = ev(
        json!({"candidates":[{"content":{"parts":[{"thought":true,"text":"思"},{"text":"魚"},{"functionCall":{"id":"c","name":"write","args":{"file":"a"}},"thoughtSignature":"opaque"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":5,"thoughtsTokenCount":2}}),
    );
    let completions=ev(json!({"choices":[{"delta":{"content":"魚","reasoning_content":"思"}}]}))
        +&tool_stream().replace("data: [DONE]",&format!("{}data: [DONE]",ev(json!({"choices":[],"usage":{"prompt_tokens":8,"completion_tokens":7,"completion_tokens_details":{"reasoning_tokens":2}}}))));
    for (p, s) in [
        (OpenaiCompletions, completions),
        (OpenaiResponses, responses),
        (AnthropicMessages, anthropic),
        (GoogleGenerativeAi, gemini),
    ] {
        for size in [1, 2, 7, s.len()] {
            let mut parser = SseParser::new(p.clone());
            let mut text = String::new();
            let mut thought = String::new();
            let mut emit = |ch, d: &str| {
                if ch == DeltaChannel::Text {
                    text.push_str(d)
                } else {
                    thought.push_str(d)
                }
            };
            for b in s.as_bytes().chunks(size) {
                parser.push(b, &mut emit).unwrap();
            }
            let out = parser.finish(&mut emit).unwrap();
            assert_eq!(text, "魚");
            assert_eq!(out.text, text);
            assert_eq!(out.calls.len(), 1);
            assert_eq!(out.calls[0].arguments, call().arguments);
            assert_eq!(out.calls[0].call_id, "c");
            assert_eq!((out.usage.input, out.usage.output), (8, 5));
            if p != AnthropicMessages {
                assert_eq!(thought, "思");
                assert_eq!(out.usage.reasoning, 2);
            }
            if p == GoogleGenerativeAi {
                assert_eq!(out.native.unwrap().1[2]["thoughtSignature"], "opaque");
            }
        }
    }
}

#[test]
fn sse_multiline_eof_and_provider_failure() {
    let mut p = SseParser::new(LlmProtocol::OpenaiResponses);
    p.push(b": keepalive\r\r event: ignored\r\revent: response.output_text.delta\rdata: {\rdata: \"delta\":\"a\"}\r\r",|_,s|assert_eq!(s,"a")).unwrap();
    assert!(p.finish(|_, _| {}).is_err());
    let mut p = SseParser::new(LlmProtocol::OpenaiResponses);
    assert!(matches!(p.push(ev(json!({"type":"response.failed","response":{"error":{"code":"rate_limit_exceeded"}}})).as_bytes(),|_,_|{}),Err(WireError::Http{status:429,..})));
}

#[test]
fn converts_tool_history_and_images_across_all_protocols() {
    use LlmProtocol::*;
    let h = CanonicalTranscript {
        messages: vec![
            CanonicalMessage::User {
                text: "看".into(),
                images: vec![wire::ImageInput {
                    mime: "image/png".into(),
                    base64: "AQ==".into(),
                }],
            },
            CanonicalMessage::Assistant {
                text: "editing".into(),
                calls: vec![call()],
                native: None,
            },
            CanonicalMessage::Tool {
                call: call(),
                result: result(),
            },
        ],
    };
    let h: CanonicalTranscript = serde_json::from_str(&h.pack().unwrap()).unwrap();
    for (p, path, tool_ptr, image_ptr) in [
        (
            OpenaiCompletions,
            "/v1/chat/completions",
            "/3/tool_call_id",
            "/1/content/1/image_url/url",
        ),
        (
            OpenaiResponses,
            "/v1/responses",
            "/3/call_id",
            "/0/content/1/image_url",
        ),
        (
            AnthropicMessages,
            "/v1/messages",
            "/2/content/0/tool_use_id",
            "/0/content/1/source/data",
        ),
        (
            GoogleGenerativeAi,
            "/v1beta/models/m:streamGenerateContent?alt=sse",
            "/2/parts/0/functionResponse/name",
            "/0/parts/1/inlineData/data",
        ),
    ] {
        let req = build_request(
            &p,
            "https://example.test",
            Some("secret"),
            "m",
            None,
            "sys",
            &h,
            &[tool("write")],
        )
        .unwrap();
        assert_eq!(req.url, format!("https://example.test{path}"));
        assert!(!req.body.to_string().contains("secret"));
        let msgs = match p {
            OpenaiResponses => &req.body["input"],
            GoogleGenerativeAi => &req.body["contents"],
            _ => &req.body["messages"],
        };
        assert_eq!(
            msgs.pointer(tool_ptr).unwrap(),
            if p == GoogleGenerativeAi {
                "write"
            } else {
                "c"
            }
        );
        assert!(
            msgs.pointer(image_ptr)
                .unwrap()
                .as_str()
                .unwrap()
                .ends_with("AQ==")
        );
        assert!(req.body["tools"][0].is_object());
        assert!(!convert_messages(&p, &h).is_empty());
    }
}

#[test]
fn model_context_counts_the_final_body_and_attributes_every_section_once() {
    use native_loop::{ContextEstimator, ContextSections, ModelContextEstimator, RequestContext};
    let sections = ContextSections {
        system_prompt: "system",
        studio_guide: "guide",
        studio_state: "state",
        skills_sop: "skills",
        subagents: "agents",
    };
    let history = CanonicalTranscript {
        messages: vec![
            CanonicalMessage::User {
                text: "question".into(),
                images: vec![],
            },
            CanonicalMessage::Assistant {
                text: String::new(),
                calls: vec![call()],
                native: None,
            },
            CanonicalMessage::Tool {
                call: call(),
                result: result(),
            },
        ],
    };
    for protocol in [
        LlmProtocol::OpenaiCompletions,
        LlmProtocol::OpenaiResponses,
        LlmProtocol::AnthropicMessages,
        LlmProtocol::GoogleGenerativeAi,
    ] {
        let req = build_request(
            &protocol,
            "https://provider.example",
            None,
            "m",
            None,
            &sections.transform_context(),
            &history,
            &[tool("write")],
        )
        .unwrap();
        // Deterministic test tokenizer: each serialized byte is one token.
        let counter = ModelContextEstimator {
            context_window: 10000,
            count_input: |_: &LlmProtocol, _: &str, v: &Value| v.to_string().len() as u64,
        };
        let (b, exact) = counter.estimate(&RequestContext {
            protocol: &protocol,
            model: "m",
            request: &req.body,
            sections: &sections,
        });
        assert!(exact);
        let parts = [
            b.system_prompt,
            b.studio_guide,
            b.studio_state,
            b.tools_schema,
            b.skills_sop,
            b.subagents,
            b.chat_history,
            b.tool_results,
        ];
        assert!(parts.iter().all(|v| *v > 0));
        assert_eq!(parts.into_iter().sum::<u64>(), b.total_tokens);
        assert_eq!(b.total_tokens, req.body.to_string().len() as u64);
    }
}

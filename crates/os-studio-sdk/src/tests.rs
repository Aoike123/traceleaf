use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::lifecycle::run_with_timeout;
use crate::{
    CompiledToolSchema, ConcurrencyMode, PrepareWorkspaceReq, StudioContextBlock, StudioError,
    StudioManifest, StudioPlugin, StudioRegistry, StudioSessionCtx, ToolCall, ToolDef, ToolResult,
    WorkspaceHandle, validate_tool_arguments, validate_tool_schema,
};

fn sample_tool() -> ToolDef {
    ToolDef {
        name: "render".into(),
        description: "Render sample".into(),
        parameters_schema: json!({
            "type": "object",
            "required": ["mode", "frames"],
            "additionalProperties": false,
            "properties": {
                "mode": { "type": "string", "enum": ["draft", "final"] },
                "frames": { "type": "integer" },
                "flag": { "type": "boolean" }
            }
        }),
        is_write: true,
        is_concurrency_safe: false,
    }
}

#[test]
fn validate_tool_arguments_enforces_schema_rules() {
    let def = sample_tool();
    let compiled = CompiledToolSchema::compile(&def.parameters_schema).unwrap();
    let args = json!({"mode": "draft", "frames": 30});
    assert!(validate_tool_arguments(&def, &args).is_ok());
    assert!(compiled.validate_arguments(&args).is_ok());
    for bad in [
        json!("not-an-object"),
        json!({"mode": "draft"}),
        json!({"mode": "draft", "frames": "30"}),
        json!({"mode": "other", "frames": 30}),
        json!({"mode": "draft", "frames": 30, "extra": 1}),
    ] {
        assert!(validate_tool_arguments(&def, &bad).is_err());
        assert!(compiled.validate_arguments(&bad).is_err());
    }
}

fn tool_with_input(rule: Value) -> ToolDef {
    ToolDef {
        parameters_schema: json!({"required": ["input"], "properties": {"input": rule}}),
        ..sample_tool()
    }
}

#[test]
fn validates_nested_array_items_properties_and_enums() {
    let tool = tool_with_input(json!({
        "type": "array", "items": {
            "type": "object", "required": ["mode"], "additionalProperties": false,
            "properties": {
                "mode": {"type": ["string", "null"], "enum": ["draft", null]},
                "labels": {"type": "object", "additionalProperties": {"enum": [["score", 1]]}}
            }
        }
    }));
    let validate = |items: Value| validate_tool_arguments(&tool, &json!({"input": items}));
    assert!(
        validate(json!([{"mode":"draft"}, {"mode":null, "labels":{"a":["score", 1.0]}}])).is_ok()
    );
    for (items, path) in [
        (json!([{"mode":null}, {}]), "input[1].mode"),
        (json!([{"mode":"final"}]), "input[0].mode"),
        (json!([{"mode":false}]), "input[0].mode"),
        (json!([{"mode":null, "extra":1}]), "input[0].extra"),
        (
            json!([{"mode":null, "labels":{"a":["score", 2]}}]),
            "input[0].labels.a",
        ),
        (json!([null]), "input[0]"),
    ] {
        assert!(validate(items).unwrap_err().to_string().contains(path));
    }
}

#[test]
fn numeric_bounds_are_inclusive_and_preserve_integer_precision() {
    for (min, max, valid, invalid) in [
        (json!(-3), json!(0), json!(-3), json!(-4)),
        (json!(-1.25), json!(2.5), json!(2.5), json!(2.51)),
        (json!(-1.25), json!(2.5), json!(-1.25), json!(-1.5)),
        (
            json!(u64::MAX - 1),
            json!(u64::MAX),
            json!(u64::MAX),
            json!(u64::MAX - 2),
        ),
        (
            json!(i64::MIN + 1),
            json!(0.0),
            json!(i64::MIN + 1),
            json!(i64::MIN),
        ),
        (
            json!(0),
            json!(9007199254740992.0),
            json!(9007199254740992_u64),
            json!(9007199254740993_u64),
        ),
        (
            json!(9007199254740993_u64),
            json!(u64::MAX),
            json!(9007199254740994.0),
            json!(9007199254740992.0),
        ),
        (
            json!(0),
            json!(u64::MAX),
            json!(u64::MAX),
            json!(18446744073709551616.0),
        ),
    ] {
        let tool = tool_with_input(json!({"type":"number", "minimum":min, "maximum":max}));
        assert!(
            validate_tool_arguments(&tool, &json!({"input": valid})).is_ok(),
            "{valid}"
        );
        assert!(
            validate_tool_arguments(&tool, &json!({"input": invalid})).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn one_of_requires_exactly_one_branch_and_applies_sibling_rules() {
    let tool = tool_with_input(json!({
        "additionalProperties": false,
        "properties": {"text": {}, "patch": {}},
        "oneOf": [
            {"type":"object", "required":["text"], "properties":{"text":{"type":"string"}}},
            {"type":"object", "required":["patch"], "properties":{"patch":{"type":"array", "items":{"type":"string"}}}}
        ]
    }));
    for input in [json!({"text":"a"}), json!({"patch":["a"]})] {
        assert!(validate_tool_arguments(&tool, &json!({"input":input})).is_ok());
    }
    for input in [
        json!({}),
        json!(null),
        json!({"text":"a", "patch":[]}),
        json!({"patch":[1]}),
        json!({"text":"a", "extra":0}),
    ] {
        assert!(validate_tool_arguments(&tool, &json!({"input":input})).is_err());
    }
}

#[test]
fn schema_validation_enforces_constraints_and_rejects_unsupported_keywords_and_escapes() {
    let valid_tool = ToolDef {
        name: "create_clip".into(),
        description: "Create clip".into(),
        parameters_schema: json!({
            "type": "object",
            "title": "CreateClipArgs",
            "description": "Validated parameters",
            "required": ["slug", "tags"],
            "additionalProperties": false,
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "Clip slug",
                    "default": "clip-1",
                    "minLength": 3,
                    "maxLength": 12,
                    "pattern": "^[a-z0-9\\-]+$"
                },
                "tags": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 3,
                    "items": { "type": "string", "pattern": "^(intro|outro|\\w+)$" }
                }
            }
        }),
        is_write: true,
        is_concurrency_safe: false,
    };
    let compiled = CompiledToolSchema::compile(&valid_tool.parameters_schema).unwrap();
    assert!(validate_tool_schema(&valid_tool.parameters_schema).is_ok());
    assert!(
        compiled
            .validate_arguments(&json!({"slug": "clip-01", "tags": ["intro", "scene_2"]}))
            .is_ok()
    );

    for bad in [
        json!({"slug": "ab", "tags": ["intro"]}),
        json!({"slug": "too-long-slug-name", "tags": ["intro"]}),
        json!({"slug": "Bad_Slug", "tags": ["intro"]}),
        json!({"slug": "clip-01", "tags": []}),
        json!({"slug": "clip-01", "tags": ["a", "b", "c", "d"]}),
        json!({"slug": "clip-01", "tags": ["bad-tag!"]}),
    ] {
        assert!(
            compiled.validate_arguments(&bad).is_err(),
            "expected rejection for {bad}"
        );
    }

    for unsupported in [
        json!({"type": "object", "properties": {"fps": {"type": "number", "exclusiveMinimum": 0}}}),
        json!({"type": "object", "properties": {"items": {"type": "array", "uniqueItems": true}}}),
        json!({"allOf": [{"type": "object"}]}),
        json!({"type": "object", "properties": {"name": {"type": "string", "pattern": "[unclosed"}}}),
        json!({"type": "object", "properties": {"word": {"type": "string", "pattern": "\\bword\\b"}}}),
        json!({"type": "object", "properties": {"cls": {"type": "string", "pattern": "[\\b]"}}}),
        json!({"type": "object", "properties": {"backref": {"type": "string", "pattern": "(a)\\1"}}}),
        json!({"type": "object", "properties": {"hex": {"type": "string", "pattern": "\\x41"}}}),
    ] {
        let err = CompiledToolSchema::compile(&unsupported)
            .expect_err("unsupported or invalid schema/regex escape must fail compilation");
        assert!(matches!(err, StudioError::Validation(_)));
    }
}

#[test]
fn zero_timeout_never_polls_inner_future() {
    let polled = Arc::new(AtomicBool::new(false));
    let polled_flag = Arc::clone(&polled);
    let fut = std::future::poll_fn(move |_| {
        polled_flag.store(true, Ordering::SeqCst);
        std::task::Poll::Ready(())
    });
    let guarded = run_with_timeout(Duration::ZERO, fut);
    let mut pinned = std::pin::pin!(guarded);
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    match pinned.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(Err(())) => {}
        other => panic!("expected immediate timeout Err(()), got {other:?}"),
    }
    assert!(
        !polled.load(Ordering::SeqCst),
        "zero-budget timeout must return before polling inner future"
    );
}

#[test]
fn shutdown_all_with_timeout_bounds_hung_plugins_without_blocking_siblings() {
    struct MockPlugin {
        id: &'static str,
        hang: bool,
        fail: bool,
        shut_down: Arc<AtomicBool>,
    }

    #[async_trait]
    impl StudioPlugin for MockPlugin {
        fn manifest(&self) -> StudioManifest {
            StudioManifest {
                id: self.id.into(),
                label: self.id.into(),
                icon: "box".into(),
                concurrency_mode: ConcurrencyMode::ResourceLease,
                cost_unit_label: None,
            }
        }
        async fn list_tools(&self, _: &StudioSessionCtx) -> Result<Vec<ToolDef>, StudioError> {
            Ok(vec![])
        }
        async fn call_tool(
            &self,
            _: &StudioSessionCtx,
            _: ToolCall,
        ) -> Result<ToolResult, StudioError> {
            Ok(ToolResult::default())
        }
        async fn render_context(
            &self,
            _: &StudioSessionCtx,
        ) -> Result<StudioContextBlock, StudioError> {
            Ok(StudioContextBlock {
                guide: String::new(),
                state: String::new(),
                state_hash: String::new(),
            })
        }
        fn resolve_lease_keys(&self, _: &str, _: &Value) -> Vec<String> {
            vec![]
        }
        async fn verify_edits(
            &self,
            _: &StudioSessionCtx,
            _: &[String],
        ) -> Result<Vec<String>, StudioError> {
            Ok(vec![])
        }
        async fn prepare_workspace(
            &self,
            _: PrepareWorkspaceReq,
        ) -> Result<WorkspaceHandle, StudioError> {
            unreachable!()
        }
        async fn release_workspace(&self, _: &str) -> Result<(), StudioError> {
            Ok(())
        }
        async fn shutdown(&self) -> Result<(), StudioError> {
            if self.hang {
                std::future::pending::<()>().await;
            }
            self.shut_down.store(true, Ordering::SeqCst);
            if self.fail {
                Err(StudioError::Message("boom".into()))
            } else {
                Ok(())
            }
        }
    }

    let hung_flag = Arc::new(AtomicBool::new(false));
    let ok_flag = Arc::new(AtomicBool::new(false));
    let err_flag = Arc::new(AtomicBool::new(false));

    let mut registry = StudioRegistry::new();
    registry.register(Arc::new(MockPlugin {
        id: "hung-studio",
        hang: true,
        fail: false,
        shut_down: Arc::clone(&hung_flag),
    }));
    registry.register(Arc::new(MockPlugin {
        id: "healthy-studio",
        hang: false,
        fail: false,
        shut_down: Arc::clone(&ok_flag),
    }));
    registry.register(Arc::new(MockPlugin {
        id: "failing-studio",
        hang: false,
        fail: true,
        shut_down: Arc::clone(&err_flag),
    }));

    // Run against a minimal inline poll loop without requiring tokio in os-studio-sdk.
    let fut = registry.shutdown_all_with_timeout(Duration::from_millis(40));
    let mut pinned = std::pin::pin!(fut);
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let start = Instant::now();
    let report = loop {
        match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(report) => break report,
            std::task::Poll::Pending => {
                assert!(
                    start.elapsed() < Duration::from_secs(2),
                    "shutdown_all_with_timeout blocked too long"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    };

    assert_eq!(report.timed_out_plugins, vec!["hung-studio"]);
    assert_eq!(report.completed_plugins, vec!["healthy-studio"]);
    assert_eq!(report.errors.len(), 2);
    assert!(!hung_flag.load(Ordering::SeqCst));
    assert!(ok_flag.load(Ordering::SeqCst));
    assert!(err_flag.load(Ordering::SeqCst));
}

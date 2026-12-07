//! Video Studio's worker tool catalog, validation, lease keys, and wire helpers.

mod catalog;
mod leases;
mod validation;
mod wire;

pub(crate) use catalog::ToolKind;
pub use catalog::{
    RENDER_TOOLS, TOOL_NAMES, WRITE_TOOLS, is_known_tool, is_render_tool, is_write_tool, tool_defs,
    tool_method,
};
pub(crate) use leases::host_lease_keys;
pub use leases::lease_keys;
pub use validation::{arg_object, arg_str, arg_str_opt, validate_call};
pub(crate) use validation::{export_format, render_dimension, validated_kind};
pub use wire::{studio_call_params, tool_params, worker_ctx};

#[cfg(test)]
mod tests {
    use super::wire::tool_call_params;
    use super::*;
    use crate::protocol::METHOD_STUDIO_CALL_TOOL;
    use os_studio_sdk::StudioSessionCtx;
    use serde_json::{Value, json};
    use std::path::PathBuf;

    fn ctx() -> StudioSessionCtx {
        StudioSessionCtx {
            studio_id: "video".into(),
            workspace_id: "ws-1".into(),
            root_path: PathBuf::from("/proj"),
            thread_id: "thr-1".into(),
            role_id: "director".into(),
            focus_json: None,
        }
    }

    #[test]
    fn catalog_and_lease_keys_follow_the_worker_contract() {
        let defs = tool_defs();
        assert_eq!(
            defs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            TOOL_NAMES
        );
        for def in defs {
            assert_eq!(def.is_write, is_write_tool(&def.name));
            assert_eq!(tool_method(&def.name), Some(METHOD_STUDIO_CALL_TOOL));
        }
        assert_eq!(
            lease_keys("vw_node_write", &json!({"path":"a.txt"})),
            ["video:file:a.txt"]
        );
        assert_eq!(
            lease_keys("vw_voice_update", &json!({"path":"b.voice.json"})),
            ["video:file:b.voice.json"]
        );
        assert_eq!(
            lease_keys(
                "vw_composition_write",
                &json!({"path":"main.composition.json"})
            ),
            ["video:file:main.composition.json"]
        );
        assert_eq!(
            lease_keys(
                "vw_file_ops",
                &json!({"action":"move","path":"a.txt","target_path":"b.txt"})
            ),
            ["video:file:a.txt", "video:file:b.txt"]
        );
        assert_eq!(
            lease_keys("vw_export_render", &json!({"output_rel_path":"out.mp4"})),
            ["video:export:out.mp4"]
        );
        assert!(lease_keys("vw_node_read", &json!({"path":"a.txt"})).is_empty());
        assert!(lease_keys("vw_list_dir", &json!({})).is_empty());
        assert_eq!(
            lease_keys("vw_import_legacy_item", &json!({"node":"n"})),
            ["video:node:n"]
        );
        assert_eq!(
            host_lease_keys("vw_import_legacy_item", &json!({"node":"n"})),
            ["video:legacy-imports"]
        );
        assert_eq!(
            lease_keys(
                "vw_generate_image",
                &json!({"prompt":"p","output_rel_path":"assets/a.png"})
            ),
            ["video:file:assets/a.png"]
        );
        assert_eq!(
            lease_keys(
                "vw_generate_video",
                &json!({"prompt":"p","output_rel_path":"clips/a.mp4"})
            ),
            ["video:file:clips/a.mp4"]
        );
        assert_eq!(
            lease_keys(
                "vw_synthesize_voice",
                &json!({"path":"n.voice.json","sentence_id":"s1","text":"hi","output_rel_path":"audio/s1.wav"})
            ),
            ["video:file:n.voice.json", "video:file:audio/s1.wav"]
        );
    }

    #[test]
    fn export_schema_and_validation_accept_supported_parameters() {
        let schema = tool_defs()
            .into_iter()
            .find(|tool| tool.name == "vw_export_render")
            .unwrap()
            .parameters_schema;
        let props = &schema["properties"];
        assert_eq!(props["width"]["minimum"], 16);
        assert_eq!(props["height"]["type"], "integer");
        assert_eq!(props["fps"]["minimum"], 0.001);
        assert!(props["fps"].get("exclusiveMinimum").is_none());
        assert_eq!(props["format"]["enum"], json!(["mp4", "mov", "webm"]));
        assert_eq!(props["codec"]["enum"].as_array().unwrap().len(), 5);

        for def in tool_defs() {
            os_studio_sdk::validate_tool_schema(&def.parameters_schema)
                .unwrap_or_else(|err| panic!("schema for `{}` failed validation: {err}", def.name));
            if matches!(
                def.name.as_str(),
                "vw_generate_image" | "vw_generate_video" | "vw_synthesize_voice"
            ) {
                assert_eq!(
                    def.parameters_schema["properties"]["idempotency_key"]["type"], "string",
                    "chargeable tool `{}` must expose optional idempotency_key",
                    def.name
                );
            }
        }
        let mut args = json!({"output_rel_path":"film.mov", "width":16.0, "height":32, "fps":23.976, "codec":"h264"});
        validate_call("vw_export_render", &args).unwrap();
        for (key, invalid) in [
            ("width", json!(15)),
            ("height", json!(16.5)),
            ("fps", json!(0)),
            ("fps", Value::Null),
            ("format", json!("avi")),
            ("codec", json!("vp9")),
        ] {
            let old = args[key].take();
            args[key] = invalid;
            assert!(validate_call("vw_export_render", &args).is_err());
            if old.is_null() {
                args.as_object_mut().unwrap().remove(key);
            } else {
                args[key] = old;
            }
        }
    }

    #[test]
    fn every_tool_preserves_its_name_context_call_id_and_arguments() {
        let mut ctx = ctx();
        ctx.focus_json = Some(json!({"scene": 2}));
        for (name, args) in [
            ("vw_drivers_list", json!({})),
            ("vw_workspace_scan", json!({})),
            ("vw_list_dir", json!({"recursive": true})),
            ("vw_canvas_read", json!({})),
            ("vw_legacy_scan", json!({"home_dir":"old"})),
            ("vw_export_status", json!({"job_id":"j1"})),
            ("vw_node_read", json!({"path":"a.txt","start":2,"end":3})),
            (
                "vw_node_write",
                json!({"path":"a.txt","text":"a","create_if_missing":true}),
            ),
            (
                "vw_node_write",
                json!({"path":"a.txt","patch":[{"oldText":"a","newText":"b"}],
                "expected_hash":"abc","base_mtime":7}),
            ),
            (
                "vw_composition_write",
                json!({"path":"main.composition.json","composition":{"version":1,"width":1920,"height":1080,"fps":30,"duration":10,"layers":[]}}),
            ),
            (
                "vw_voice_update",
                json!({"path":"a.voice.json","revision":"r","patch":{"voice":null}}),
            ),
            ("vw_file_ops", json!({"action":"mkdir","path":"clips"})),
            (
                "vw_file_ops",
                json!({"action":"restore","trash_id":"t_00000000000000000000000000000001"}),
            ),
            (
                "vw_export_render",
                json!({"output_rel_path":"out.mp4","job_id":"j1","wait":true,
                "composition_id":"main","deliverable_id":"d1"}),
            ),
        ] {
            assert_eq!(
                tool_call_params(name, &ctx, "c1", &args).unwrap(),
                json!({"ctx":ctx, "call":{"call_id":"c1", "name":name, "arguments":args}})
            );
        }
        assert!(tool_params("vw_node_read", &ctx, &json!({})).is_err());
        assert!(
            tool_params(
                "vw_composition_write",
                &ctx,
                &json!({"path":"a.composition.json"})
            )
            .is_err()
        );
        assert!(
            tool_params(
                "vw_file_ops",
                &ctx,
                &json!({"action":"rename","path":"a.txt"})
            )
            .is_err()
        );
        assert!(tool_params("vw_file_ops", &ctx, &json!({"action":"restore"})).is_err());
        assert!(tool_params("vw_render_export", &ctx, &json!({})).is_err());
    }

    #[test]
    fn validation_edges_reject_malformed_shapes_and_enforce_render_matrix() {
        for invalid_root in [json!(null), json!([]), json!("str"), json!(42)] {
            assert!(validate_call("vw_workspace_scan", &invalid_root).is_err());
        }

        assert!(validate_call("vw_list_dir", &json!({"path": null})).is_ok());
        assert!(validate_call("vw_list_dir", &json!({"path": 123})).is_err());

        assert!(
            validate_call(
                "vw_composition_write",
                &json!({"path": "c.json", "text": "{}", "composition": {}})
            )
            .is_err()
        );
        assert!(
            validate_call(
                "vw_composition_write",
                &json!({"path": "   ", "text": "{}"})
            )
            .is_err()
        );

        assert!(validate_call("vw_file_ops", &json!({"action": "copy", "path": "a"})).is_err());
        assert!(validate_call("vw_file_ops", &json!({"action": "mkdir"})).is_err());
        assert!(validate_call("vw_file_ops", &json!({"action": "delete"})).is_err());
        assert!(validate_call("vw_file_ops", &json!({"action": "move", "path": "a"})).is_err());
        assert!(validate_call("vw_file_ops", &json!({"action": "restore", "path": "a"})).is_ok());

        assert_eq!(
            export_format(&json!({"output_rel_path": "clip.WEBM"})).unwrap(),
            "webm"
        );
        assert_eq!(
            export_format(&json!({"output_rel_path": "clip.bin", "codec": "vp9"})).unwrap(),
            "webm"
        );
        assert_eq!(
            export_format(&json!({"output_rel_path": "clip.bin"})).unwrap(),
            "mp4"
        );
        assert!(export_format(&json!({"output_rel_path": "clip.mp4", "codec": "vp9"})).is_err());
        assert!(export_format(&json!({"output_rel_path": "clip.mov", "codec": "h265"})).is_err());
        assert!(export_format(&json!({"output_rel_path": "clip.mp4", "format": 123})).is_err());

        assert_eq!(render_dimension(&json!(16)), Some(16));
        assert_eq!(render_dimension(&json!(15)), None);
        assert_eq!(render_dimension(&json!(-16)), None);
        assert_eq!(render_dimension(&json!(9_007_199_254_740_992u64)), None);
        assert!(
            validate_call(
                "vw_export_render",
                &json!({"output_rel_path": "out.mp4", "fps": -1})
            )
            .is_err()
        );
        assert!(arg_object(&json!({"meta": {"k": 1}}), "meta").is_ok());
        assert!(arg_object(&json!({"meta": [1]}), "meta").is_err());

        assert!(
            validate_call(
                "vw_synthesize_voice",
                &json!({
                    "path": "a.voice.json",
                    "sentence_id": "s1",
                    "text": "hello",
                    "provider_options": { "prompt_audio": "https://evil.example/x.wav" }
                })
            )
            .is_err()
        );
        assert!(
            validate_call(
                "vw_generate_image",
                &json!({
                    "prompt": "cat",
                    "output_rel_path": "cat.png",
                    "seed": "bad"
                })
            )
            .is_err()
        );
        assert!(
            validate_call(
                "vw_generate_video",
                &json!({
                    "prompt": "pan",
                    "output_rel_path": "pan.mp4",
                    "duration_sec": 0
                })
            )
            .is_err()
        );
    }
}

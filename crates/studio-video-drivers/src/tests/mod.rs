use super::*;
use serde_json::{Value, json};
mod mock;
mod protocols;
mod transport;
use mock::{Mock, Reply, config};

fn req(op: Operation, model: Option<&str>, args: Value) -> MediaDriverRequest {
    MediaDriverRequest {
        operation: op,
        model: model.map(str::to_owned),
        args,
    }
}

fn driver(id: &str) -> &'static dyn MediaDriver {
    driver_by_id(id).unwrap()
}

#[test]
fn all_eight_descriptors_match_worker_wire_snapshot() {
    // Captured from BUILTIN_DRIVERS using the worker's summarizeDriver projection.
    let expected: Value = serde_json::from_str(include_str!("driver_descriptors.json")).unwrap();
    let all = list_driver_descriptors();
    assert_eq!(
        all.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        [
            "custom",
            "openai-compatible",
            "openrouter",
            "fal",
            "replicate",
            "dashscope",
            "ark",
            "minimax"
        ]
    );
    assert_eq!(serde_json::to_value(&all).unwrap(), expected);
    for (instance, descriptor) in builtin_drivers().iter().zip(&all) {
        assert_eq!(instance.descriptor(), descriptor);
        assert_eq!(driver(&descriptor.id).descriptor(), descriptor);
    }
    assert!(driver_by_id("host-service").is_none());
}

#[test]
fn commercial_catalog_and_parameter_rules() {
    use profiles::Durations;
    assert_eq!(model_profiles("ark").count(), 16);
    assert_eq!(model_profiles("dashscope").count(), 28);
    assert_eq!(model_profiles("minimax").count(), 23);
    let ark = model_profile("ark", "doubao-seedance-2-5-260628").unwrap();
    assert_eq!(ark.rule("reference_asset_ids").unwrap().max_items, Some(30));
    assert_eq!(ark.durations, Some(Durations::Range { min: 4, max: 30 }));
    assert!(ark.aspect_ratios.iter().any(|s| s == "adaptive"));
    assert_eq!(
        model_profile("ark", "doubao-seedance-2-0-fast-260128")
            .unwrap()
            .resolutions,
        ["480p", "720p"]
    );
    let wan = model_profile("dashscope", "wan2.2-i2v-plus").unwrap();
    assert_eq!(wan.durations, Some(Durations::Choices(vec![5])));
    assert_eq!(wan.resolutions, ["480p", "1080p"]);
    assert_eq!(
        model_profile("dashscope", "wan2.7-image").unwrap().defaults["n"],
        1
    );
    let h3 = model_profile("minimax", "MiniMax-H3-Max").unwrap();
    assert_eq!(h3.durations, Some(Durations::Range { min: 5, max: 15 }));
    assert_eq!(h3.resolutions, ["480P", "768P"]);
    assert_eq!(
        h3.defaults,
        json!({"resolution":"768P","duration_seconds":6,"aspect_ratio":"16:9"})
    );
    assert!(
        model_profile("minimax", "speech-2.8-hd")
            .unwrap()
            .supports_managed_voice
    );
    assert!(model_profile("ark", "wan2.7-image").is_none());
}

#[test]
fn model_specific_dimensions_and_duration_tiers() {
    assert_eq!(
        profiles::ark_image_size("doubao-seedream-5-0-pro-260628", "1.5k").unwrap(),
        "1.5K"
    );
    assert!(profiles::ark_image_size("doubao-seedream-5-0-pro-260628", "4K").is_err());
    assert!(profiles::ark_image_size("doubao-seedream-5-0-pro-260628", "256x256").is_err());
    assert_eq!(
        profiles::dash_image_size("wan2.6-t2i", None, Some("16:9"))
            .unwrap()
            .as_deref(),
        Some("1696*960")
    );
    assert_eq!(
        profiles::dash_video_size("wan2.5-t2v-preview", "4:3", "480p").unwrap(),
        ("1088*832", "720p")
    );
    assert!(profiles::dash_video_size("wan2.2-t2v-plus", "4:3", "1080p").is_err());
    assert_eq!(profiles::Durations::Choices(vec![6, 10]).nearest(8.0), 6);
}

#[test]
fn request_and_result_serialization() {
    let request: MediaDriverRequest =
        serde_json::from_value(json!({"tool":"generate_video","args":{"prompt":"a"}})).unwrap();
    assert_eq!(request.operation, Operation::Video);
    assert!(
        serde_json::to_value(request)
            .unwrap()
            .get("model")
            .is_none()
    );
    let result = MediaDriverResult::state(JobState::Queued).with_job("r", "v2:r");
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        json!({"state":"queued","id":"r","handle":"v2:r"})
    );
    let remote = result.remote_job(Operation::Video).unwrap();
    assert_eq!(
        serde_json::from_value::<RemoteJob>(serde_json::to_value(&remote).unwrap()).unwrap(),
        remote
    );
}

#[test]
fn extensible_media_driver_registry_supports_ninth_custom_driver() {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    struct CustomNinthDriver {
        descriptor: DriverDescriptor,
        base_url: String,
    }

    #[async_trait::async_trait]
    impl MediaDriver for CustomNinthDriver {
        fn descriptor(&self) -> &DriverDescriptor {
            &self.descriptor
        }

        fn default_base_url(&self, _operation: Operation) -> &str {
            &self.base_url
        }

        async fn submit(
            &self,
            _http: &HttpClient,
            _request: &MediaDriverRequest,
        ) -> Result<MediaDriverResult, DriverError> {
            Ok(MediaDriverResult::state(JobState::Succeeded))
        }

        async fn poll(
            &self,
            _http: &HttpClient,
            _job: &RemoteJob,
        ) -> Result<MediaDriverResult, DriverError> {
            Ok(MediaDriverResult::state(JobState::Succeeded))
        }
    }

    let mut reg = MediaDriverRegistry::with_builtins();
    assert_eq!(reg.descriptors().len(), 8);

    reg.register(Arc::new(CustomNinthDriver {
        descriptor: DriverDescriptor {
            id: "luma-custom".into(),
            label: "Luma Custom".into(),
            description: Some("Host-registered 9th driver".into()),
            categories: vec!["video".into()],
            supports: BTreeMap::new(),
            fields: vec![],
            default_models: BTreeMap::new(),
            supports_managed_voice: false,
            inline_assets: false,
        },
        base_url: "https://api.luma.invalid/v1".into(),
    }));

    assert_eq!(reg.descriptors().len(), 9);
    let ninth = reg
        .get("luma-custom")
        .expect("9th driver must be registered");
    assert_eq!(ninth.descriptor().label, "Luma Custom");
    assert_eq!(
        ninth.default_base_url(Operation::Video),
        "https://api.luma.invalid/v1"
    );
    assert_eq!(
        ninth.descriptor().voice_timbre_capability(),
        VoiceTimbreCapability::Unsupported
    );
    assert_eq!(
        driver("openrouter").descriptor().voice_timbre_capability(),
        VoiceTimbreCapability::PresetVoice {
            default_preset: "alloy"
        }
    );
    assert_eq!(
        driver("openai-compatible")
            .descriptor()
            .voice_timbre_capability(),
        VoiceTimbreCapability::ManagedVoice
    );
}

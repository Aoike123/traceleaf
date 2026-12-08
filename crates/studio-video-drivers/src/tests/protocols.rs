use super::*;
use crate::drivers::custom::CustomDriver;

#[tokio::test]
async fn gateway_submit_resume_and_extract_artifact_ids() {
    let mock=Mock::start(vec![Reply::Json(json!({"job_id":"job/1"})),Reply::Json(json!({"state":"running"})),Reply::Json(json!({"state":"succeeded","artifacts":[{"artifact_id":"a","kind":"video","mime_type":"video/mp4"}]}))]).await;
    let http = mock.client();
    let r=driver("custom").submit(&http,&req(Operation::Video,Some("movie"),json!({"prompt":"p","reference_asset_ids":[{"remote":"asset_1"}],"options":{"width":40}}))).await.unwrap();
    let job = r.remote_job(Operation::Video).unwrap();
    assert_eq!(job.id, "job/1");
    let result = driver("custom").wait(&http, &job).await.unwrap();
    assert_eq!(result.assets[0].remote_id.as_deref(), Some("a"));
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/v1/media/jobs");
    assert_eq!(
        seen[0].json(),
        json!({"tool":"generate_video","arguments":{"prompt":"p","model":"movie","reference_asset_ids":["asset_1"],"width":40}})
    );
    assert_eq!(seen[1].path, "/v1/media/jobs/job%2F1?wait_seconds=0");
    assert_eq!(seen[2].method, "GET");
}

#[tokio::test]
async fn custom_declarative_transforms_on_live_request_and_reply() {
    let custom=CustomDriver{
        request_transform:Some(serde_json::from_value(json!({"fields":{"input":{"pointer":"/prompt"}}})).unwrap()),
        response_transform:Some(serde_json::from_value(json!({"fields":{
            "state":{"literal":"succeeded"},"artifacts":{"expand":{"pointer":"/files","each":{"fields":{"url":{"pointer":""},"kind":{"literal":"image"}}}}}
        }})).unwrap()),
        config: None,
    };
    let mock = Mock::start(vec![Reply::Json(
        json!({"files":["https://cdn.example/a.png","https://cdn.example/b.png"]}),
    )])
    .await;
    let r = custom
        .execute(
            &mock.client(),
            &req(Operation::Image, None, json!({"prompt":"p"})),
        )
        .await
        .unwrap();
    assert_eq!(r.assets.len(), 2);
    assert_eq!(
        mock.received().await[0].json()["arguments"],
        json!({"input":"p"})
    );
}

#[tokio::test]
async fn gateway_mapping_failure_retains_upstream_job_id() {
    let custom = CustomDriver {
        response_transform: Some(crate::transform::Transform::Pointer("/absent".into())),
        ..Default::default()
    };
    let mock = Mock::start(vec![Reply::Json(json!({"job_id":"job-real"}))]).await;
    let e = custom
        .submit(
            &mock.client(),
            &req(Operation::Video, None, json!({"prompt":"p"})),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(e,DriverError::Ambiguous{after_write:true,remote_job_id:Some(id),..} if id=="job-real")
    );
    mock.received().await;
}

#[tokio::test]
async fn openai_sync_image_namespaced_options_and_inline_bytes() {
    let mock = Mock::start(vec![Reply::Json(
        json!({"data":[{"b64_json":"aGVsbG8="},{"url":"https://cdn.test/a.png"}]}),
    )])
    .await;
    let r=driver("openai-compatible").execute(&mock.client(),&req(Operation::Image,None,json!({
        "prompt":"cat","n":2,"seed":0,"options":{"wrong":true},"providerOptions":{"openai-compatible":{"quality":"high"},"ark":{"other":true}}
    }))).await.unwrap();
    assert_eq!(r.assets.len(), 2);
    assert_eq!(r.assets[0].data.as_deref(), Some(b"hello".as_slice()));
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/images/generations");
    assert_eq!(
        seen[0].json(),
        json!({"model":"gpt-image-1","prompt":"cat","n":2,"seed":0,"quality":"high"})
    );
}

#[tokio::test]
async fn openai_image_edits_send_multipart_reference_bytes() {
    let mock = Mock::start(vec![Reply::Json(
        json!({"data":[{"url":"https://cdn.test/edit.png"}]}),
    )])
    .await;
    let r = driver("openai-compatible")
        .execute(
            &mock.client(),
            &req(
                Operation::Image,
                None,
                json!({"prompt":"edit","reference_asset_ids":["data:image/png;base64,AQID"]}),
            ),
        )
        .await
        .unwrap();
    assert_eq!(r.state, JobState::Succeeded);
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/images/edits");
    assert!(seen[0].headers["content-type"].starts_with("multipart/form-data; boundary="));
    assert!(seen[0].body.windows(3).any(|b| b == [1, 2, 3]));
    assert!(
        String::from_utf8_lossy(&seen[0].body).contains("name=\"image\"; filename=\"ref-0.png\"")
    );
}

#[tokio::test]
async fn openai_video_returns_remote_content_handle() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"id":"v","status":"queued"})),
        Reply::Json(json!({"id":"v","status":"completed"})),
    ])
    .await;
    let result=driver("openai-compatible").execute(&mock.client(),&req(Operation::Video,None,json!({"prompt":"pan","duration_seconds":4,"first_frame_asset_id":{"remote":"https://cdn.test/first"}}))).await.unwrap();
    assert_eq!(result.assets[0].remote_id.as_deref(), Some("v"));
    let seen = mock.received().await;
    assert_eq!(
        seen[0].json(),
        json!({"model":"sora-2","prompt":"pan","seconds":"4","input_reference":"https://cdn.test/first"})
    );
    assert_eq!(seen[1].path, "/videos/v");
}

#[tokio::test]
async fn openai_managed_voice_and_binary_speech() {
    let mock = Mock::start(vec![Reply::Raw(200, "audio/wav", b"RIFF-audio".to_vec())]).await;
    let mut http = mock.client();
    http.provider.voice_clone_protocol = http::VoiceCloneProtocol::ReferenceAudio;
    http.provider.voice_clone_encoding = http::VoiceCloneEncoding::Base64;
    let args = json!({"text":"hello","format":"wav","voice":{"kind":"managed-voice","mime":"audio/wav","base64":"AQID","transcript":"sample"}});
    let r = driver("openai-compatible")
        .execute(&http, &req(Operation::Speech, None, args))
        .await
        .unwrap();
    assert_eq!(r.assets[0].data.as_deref(), Some(b"RIFF-audio".as_slice()));
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/audio/speech");
    assert_eq!(
        seen[0].json(),
        json!({"input":"hello","model":"gpt-4o-mini-tts","response_format":"wav","reference_audio":"AQID","reference_text":"sample"})
    );
}

#[tokio::test]
async fn transcription_multipart_normalizes_word_timings() {
    let mock = Mock::start(vec![Reply::Json(
        json!({"text":"yes","words":[{"word":"yes","start":0,"end":0.2}]}),
    )])
    .await;
    let result = driver("openai-compatible")
        .execute(
            &mock.client(),
            &req(
                Operation::TranscribeAudio,
                None,
                json!({"audio_base64":"AQID"}),
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        result.info,
        json!({"text":"yes","words":[{"text":"yes","start":0,"end":0.2}]})
    );
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/audio/transcriptions");
    assert!(String::from_utf8_lossy(&seen[0].body).contains("timestamp_granularities[]"));
}

#[tokio::test]
async fn openrouter_images_and_same_origin_video_polling() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"data":[{"url":"https://cdn.test/p.png"}]})),
        Reply::Json(json!({"id":"v1","polling_url":"$BASE/tasks/v1?token=opaque"})),
        Reply::Json(json!({"status":"completed","unsigned_urls":["https://cdn.test/v.mp4"]})),
    ])
    .await;
    let mut http = mock.client();
    http.provider.app_name = Some("studio".into());
    driver("openrouter")
        .execute(
            &http,
            &req(
                Operation::Image,
                None,
                json!({"prompt":"p","strictParameters":true}),
            ),
        )
        .await
        .unwrap();
    let r=driver("openrouter").execute(&http,&req(Operation::Video,None,json!({"prompt":"p","first_frame_asset_id":"https://cdn.test/frame","generate_audio":false}))).await.unwrap();
    assert_eq!(r.assets[0].url.as_deref(), Some("https://cdn.test/v.mp4"));
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/images");
    assert_eq!(seen[0].headers["x-title"], "studio");
    assert_eq!(
        seen[0].json().pointer("/provider/require_parameters"),
        Some(&json!(true))
    );
    assert_eq!(
        seen[1].json()["frame_images"],
        json!([{"type":"first_frame","image_url":{"url":"https://cdn.test/frame"}}])
    );
    assert_eq!(seen[2].path, "/tasks/v1?token=opaque");
}

#[tokio::test]
async fn openrouter_foreign_poll_url_uses_local_id_route() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"id":"v/2","polling_url":"https://foreign.invalid/status"})),
        Reply::Json(json!({"status":"completed","url":"https://cdn.test/v"})),
    ])
    .await;
    driver("openrouter")
        .execute(
            &mock.client(),
            &req(Operation::Video, None, json!({"prompt":"p"})),
        )
        .await
        .unwrap();
    assert_eq!(mock.received().await[1].path, "/videos/v%2F2");
}

#[tokio::test]
async fn fal_queue_status_then_separate_result() {
    let mock=Mock::start(vec![Reply::Json(json!({"request_id":"r1"})),Reply::Json(json!({"status":"IN_QUEUE"})),
        Reply::Json(json!({"status":"IN_PROGRESS"})),Reply::Json(json!({"status":"COMPLETED"})),Reply::Json(json!({"response":{"images":[{"url":"https://cdn.test/i.webp","content_type":"image/webp"}]}}))]).await;
    let r = driver("fal")
        .execute(
            &mock.client(),
            &req(
                Operation::Image,
                Some("fal-ai/flux/dev"),
                json!({"prompt":"ink","n":2,"size":"square_hd"}),
            ),
        )
        .await
        .unwrap();
    assert_eq!(r.assets[0].mime.as_deref(), Some("image/webp"));
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/fal-ai/flux/dev");
    assert_eq!(
        seen[0].json(),
        json!({"prompt":"ink","num_images":2,"image_size":"square_hd"})
    );
    assert!(
        seen.iter()
            .all(|r| r.headers["authorization"] == "Key test-key-opaque")
    );
    assert_eq!(seen[1].path, "/fal-ai/flux/dev/requests/r1/status?logs=1");
    assert_eq!(seen[4].path, "/fal-ai/flux/dev/requests/r1");
}

#[tokio::test]
async fn replicate_versioned_and_named_predictions() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"id":"s","status":"succeeded","output":["https://cdn.test/i.png"]})),
        Reply::Json(json!({"id":"p","status":"starting"})),
        Reply::Json(
            json!({"status":"succeeded","output":{"video":"https://cdn.test/no-extension"}}),
        ),
    ])
    .await;
    let mut http = mock.client();
    http.provider.prefer_wait_seconds = 8;
    let r = driver("replicate")
        .execute(
            &http,
            &req(
                Operation::Image,
                Some("owner/name:abc"),
                json!({"prompt":"ink"}),
            ),
        )
        .await
        .unwrap();
    assert_eq!(r.state, JobState::Succeeded);
    let v = driver("replicate")
        .execute(
            &http,
            &req(
                Operation::Video,
                Some("owner/name"),
                json!({"prompt":"pan","duration_seconds":5}),
            ),
        )
        .await
        .unwrap();
    assert_eq!(v.assets[0].kind, AssetKind::Video);
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/predictions");
    assert_eq!(seen[0].headers["prefer"], "wait=8");
    assert_eq!(
        seen[0].json(),
        json!({"input":{"prompt":"ink"},"version":"abc"})
    );
    assert_eq!(seen[1].path, "/models/owner/name/predictions");
    assert_eq!(
        seen[1].json(),
        json!({"input":{"prompt":"pan","duration":5}})
    );
    assert_eq!(seen[2].path, "/predictions/p");
}

#[tokio::test]
async fn dashscope_synchronous_and_legacy_queued_images() {
    let mock=Mock::start(vec![Reply::Json(json!({"output":{"choices":[{"message":{"content":[{"image":"https://cdn.test/s.png"}]}}]}})),
        Reply::Json(json!({"output":{"task_id":"old"}})),Reply::Json(json!({"output":{"task_status":"SUCCEEDED","results":[{"url":"https://cdn.test/old.png"}]}}))]).await;
    let http = mock.client();
    driver("dashscope").execute(&http,&req(Operation::Image,None,json!({"prompt":"ink","aspect_ratio":"4:3","reference_asset_ids":["https://cdn.test/ref"]}))).await.unwrap();
    driver("dashscope")
        .execute(
            &http,
            &req(
                Operation::Image,
                Some("wan2.2-t2i-plus"),
                json!({"prompt":"old"}),
            ),
        )
        .await
        .unwrap();
    let seen = mock.received().await;
    assert_eq!(
        seen[0].path,
        "/api/v1/services/aigc/multimodal-generation/generation"
    );
    assert_eq!(
        seen[0].json()["parameters"],
        json!({"size":"1152*864","n":1})
    );
    assert_eq!(
        seen[0].json().pointer("/input/messages/0/content/1/image"),
        Some(&json!("https://cdn.test/ref"))
    );
    assert!(!seen[0].headers.contains_key("x-dashscope-async"));
    assert_eq!(
        seen[1].path,
        "/api/v1/services/aigc/text2image/image-synthesis"
    );
    assert_eq!(seen[1].headers["x-dashscope-async"], "enable");
    assert_eq!(seen[2].path, "/api/v1/tasks/old");
}

#[tokio::test]
async fn dashscope_video_maps_resolution_and_returns_artifact() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"output":{"task_id":"v1","task_status":"PENDING"}})),
        Reply::Json(json!({"output":{"task_status":"RUNNING"}})),
        Reply::Json(
            json!({"output":{"task_status":"SUCCEEDED","video_url":"https://cdn.test/v.mp4"}}),
        ),
    ])
    .await;
    let v=driver("dashscope").execute(&mock.client(),&req(Operation::Video,None,json!({"prompt":"spin","duration_seconds":4,"aspect_ratio":"9:16","resolution":"1080p"}))).await.unwrap();
    assert_eq!(v.assets[0].kind, AssetKind::Video);
    let seen = mock.received().await;
    assert_eq!(
        seen[0].path,
        "/api/v1/services/aigc/video-generation/video-synthesis"
    );
    assert_eq!(
        seen[0].json()["parameters"],
        json!({"duration":4,"size":"1080*1920"})
    );
}

#[tokio::test]
async fn dashscope_voice_enrollment_and_audio_data() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"output":{"voice_id":"enrolled"}})),
        Reply::Json(json!({"output":{"audio":{"data":"AQI="}}})),
    ])
    .await;
    let r = driver("dashscope")
        .execute(
            &mock.client(),
            &req(
                Operation::Speech,
                None,
                json!({"text":"hi","format":"wav","speed":1.5,
        "voice":{"kind":"managed-voice","id":"sample1","url":"https://cdn.test/sample.wav"}}),
            ),
        )
        .await
        .unwrap();
    assert_eq!(r.assets[0].data.as_deref(), Some([1, 2].as_slice()));
    let seen = mock.received().await;
    assert_eq!(seen[0].json()["input"]["action"], "create_voice");
    assert_eq!(seen[1].path, "/api/v1/services/audio/tts/SpeechSynthesizer");
    assert_eq!(
        seen[1].json()["input"],
        json!({"text":"hi","voice":"enrolled","format":"wav","rate":1.5})
    );
}

#[tokio::test]
async fn ark_image_and_video_profile_wire_shapes() {
    let mock=Mock::start(vec![Reply::Json(json!({"data":[{"b64_json":"AQI=","output_format":"png"}]})),
        Reply::Json(json!({"id":"a1"})),Reply::Json(json!({"status":"succeeded","output_format":"mov","content":{"video_url":"https://cdn.test/v.mov","last_frame_url":"https://cdn.test/last.jpg"}}))]).await;
    let http = mock.client();
    let image = driver("ark")
        .execute(
            &http,
            &req(
                Operation::Image,
                None,
                json!({"prompt":"ink","size":"1.5k"}),
            ),
        )
        .await
        .unwrap();
    assert_eq!(image.assets[0].mime.as_deref(), Some("image/png"));
    let video=driver("ark").execute(&http,&req(Operation::Video,None,json!({"prompt":"pan","duration_seconds":6,"aspect_ratio":"16:9","first_frame_asset_id":"https://cdn.test/frame.jpg"}))).await.unwrap();
    assert_eq!(video.assets.len(), 2);
    assert_eq!(video.assets[0].mime.as_deref(), Some("video/quicktime"));
    let seen = mock.received().await;
    assert_eq!(seen[0].json()["size"], "1.5K");
    assert_eq!(seen[1].path, "/contents/generations/tasks");
    assert_eq!(seen[1].json()["ratio"], "adaptive");
    assert_eq!(
        seen[1].json()["content"][1],
        json!({"type":"image_url","role":"first_frame","image_url":{"url":"https://cdn.test/frame.jpg"}})
    );
    assert_eq!(seen[2].path, "/contents/generations/tasks/a1");
}

#[tokio::test]
async fn ark_speech_requires_terminator_and_uses_resource_header() {
    let frames = br#"{"code":0,"data":"AQI="}{"code":0,"data":"Aw=="}{"code":20000000}"#;
    let mock = Mock::start(vec![
        Reply::Raw(200, "application/json", frames.to_vec()),
        Reply::Raw(
            200,
            "application/json",
            br#"{"code":0,"data":"AQI="}"#.to_vec(),
        ),
    ])
    .await;
    let http = mock.client();
    let request = req(
        Operation::Speech,
        None,
        json!({"voice":"speaker","text":"hi","speed":1.25}),
    );
    let r = driver("ark").execute(&http, &request).await.unwrap();
    assert_eq!(r.assets[0].data.as_deref(), Some([1, 2, 3].as_slice()));
    assert!(matches!(
        driver("ark").execute(&http, &request).await.unwrap_err(),
        DriverError::Ambiguous {
            after_write: true,
            ..
        }
    ));
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/tts/unidirectional");
    assert!(!seen[0].headers.contains_key("authorization"));
    assert_eq!(seen[0].headers["x-api-key"], "test-key-opaque");
    assert_eq!(seen[0].headers["x-api-resource-id"], "seed-tts-2.0");
    assert_eq!(
        seen[0]
            .json()
            .pointer("/req_params/audio_params/speech_rate"),
        Some(&json!(25))
    );
}

#[tokio::test]
async fn minimax_v1_video_retrieves_file_and_v2_reads_content() {
    let mock = Mock::start(vec![
        Reply::Json(json!({"task_id":123,"base_resp":{"status_code":0}})),
        Reply::Json(json!({"status":"Success","file_id":45})),
        Reply::Json(json!({"file":{"download_url":"https://cdn.test/v1.mp4"}})),
        Reply::Json(json!({"task_id":"new"})),
        Reply::Json(
            json!({"task":{"status":"succeeded","content":[{"url":"https://cdn.test/h3.mp4"}]}}),
        ),
    ])
    .await;
    let http = mock.client();
    let v1 = driver("minimax")
        .execute(
            &http,
            &req(
                Operation::Video,
                None,
                json!({"prompt":"a","duration_seconds":10,"resolution":"1080p"}),
            ),
        )
        .await
        .unwrap();
    let v2 = driver("minimax")
        .execute(
            &http,
            &req(
                Operation::Video,
                Some("MiniMax-H3-Max"),
                json!({"prompt":"b"}),
            ),
        )
        .await
        .unwrap();
    assert_eq!(v1.remote_job_id.as_deref(), Some("123"));
    assert_eq!(v2.handle.as_deref(), Some("v2:new"));
    let seen = mock.received().await;
    assert_eq!(seen[0].path, "/v1/video_generation");
    assert_eq!(seen[0].json()["duration"], 6);
    assert_eq!(seen[1].path, "/v1/query/video_generation?task_id=123");
    assert_eq!(seen[2].path, "/v1/files/retrieve?file_id=45");
    assert_eq!(seen[3].path, "/v2/video_generation");
    assert_eq!(
        seen[3].json(),
        json!({"model":"MiniMax-H3-Max","content":[{"type":"text","text":"b"}],"ratio":"16:9","duration":6,"resolution":"768P"})
    );
    assert_eq!(seen[4].path, "/v2/query/video_generation/new");
}

#[tokio::test]
async fn minimax_images_hex_speech_and_async_speech_files() {
    let mock = Mock::start(vec![
        Reply::Json(
            json!({"data":{"image_urls":["https://cdn.test/a.png"],"image_base64":["AQI="]}}),
        ),
        Reply::Json(json!({"data":{"status":2,"audio":"01 fe"}})),
        Reply::Json(json!({"task_id":"t1"})),
        Reply::Json(json!({"status":"Success","file_id":"f"})),
        Reply::Json(json!({"download_url":"https://cdn.test/a.wav"})),
    ])
    .await;
    let http = mock.client();
    let image = driver("minimax")
        .execute(
            &http,
            &req(
                Operation::Image,
                None,
                json!({"prompt":"p","size":"1024x768"}),
            ),
        )
        .await
        .unwrap();
    assert_eq!(image.assets.len(), 2);
    let speech = driver("minimax")
        .execute(&http, &req(Operation::Speech, None, json!({"text":"hi"})))
        .await
        .unwrap();
    assert_eq!(speech.assets[0].data.as_deref(), Some([1, 254].as_slice()));
    let speech=driver("minimax").execute(&http,&req(Operation::Speech,None,json!({"text":"hi","format":"wav","options":{"async":true,"audio_setting":{"sample_rate":24000}}}))).await.unwrap();
    assert_eq!(speech.assets[0].mime.as_deref(), Some("audio/wav"));
    let seen = mock.received().await;
    assert_eq!(seen[0].json()["height"], 768);
    assert_eq!(seen[1].path, "/v1/t2a_v2");
    assert_eq!(
        seen[1].json()["voice_setting"]["voice_id"],
        "male-qn-qingse"
    );
    assert_eq!(seen[2].path, "/v1/t2a_async_v2");
    assert_eq!(seen[2].json()["audio_setting"]["audio_sample_rate"], 24000);
    assert_eq!(seen[3].path, "/v1/query/t2a_async_query_v2?task_id=t1");
}

#[tokio::test]
async fn custom_driver_validates_and_strips_config_rules() {
    let mock = Mock::start(vec![Reply::Json(json!({"job_id":"c1"}))]).await;
    let http = mock.client();

    // Tool-call options attempting to override origin, private-net, keyless, or sensitive headers fail closed with zero HTTP requests.
    for bad_options in [
        json!({ "allowPrivateHttp": true }),
        json!({ "allow_private_http": false }),
        json!({ "allowNoKey": true }),
        json!({ "base": "http://127.0.0.1:9999" }),
        json!({ "baseUrl": "http://127.0.0.1:9999" }),
        json!({ "base_url": "http://127.0.0.1:9999" }),
        json!({ "custom": { "base": "http://127.0.0.1:9999", "allowPrivateHttp": true } }),
        json!({ "customHeaders": { "host": "evil.invalid" } }),
        json!({ "customHeaders": { "authorization": "Bearer stolen" } }),
        json!({ "customHeaders": { "x-api-key": "stolen" } }),
        json!({ "customHeaders": { "cookie": "session=stolen" } }),
    ] {
        let bad = driver("custom")
            .submit(
                &http,
                &req(
                    Operation::Image,
                    None,
                    json!({
                        "prompt": "sunlit",
                        "options": bad_options
                    }),
                ),
            )
            .await
            .unwrap_err();
        assert!(matches!(bad, DriverError::Permanent { .. }), "{bad:?}");
    }

    // Valid non-sensitive customHeaders are stripped from wire payload and applied to the host-configured client.
    let r = driver("custom")
        .submit(
            &http,
            &req(
                Operation::Image,
                None,
                json!({
                    "prompt": "sunlit",
                    "options": {
                        "customHeaders": { "x-custom": "ok" },
                        "quality": "hd"
                    }
                }),
            ),
        )
        .await
        .unwrap();
    assert_eq!(r.remote_job_id.as_deref(), Some("c1"));
    let seen = mock.received().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].headers["x-custom"], "ok");
    assert_eq!(
        seen[0].json(),
        json!({"tool":"generate_image","arguments":{"prompt":"sunlit","quality":"hd"}})
    );
}

#[tokio::test]
async fn custom_driver_locks_origin_private_net_and_credentials_to_host_config() {
    use crate::drivers::custom::CustomDriverConfig;
    use zeroize::Zeroizing;

    // 1. Keyless client fails closed when host allow_no_key is false/omitted, or on non-loopback even when true.
    let prod_http = HttpClient::new(
        "https://gateway.example.invalid",
        Credentials::default(),
        HttpConfig::default(),
    )
    .unwrap();
    let missing_key = driver("custom")
        .submit(
            &prod_http,
            &req(Operation::Image, None, json!({"prompt": "sunlit"})),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(missing_key, DriverError::Permanent { .. }),
        "{missing_key:?}"
    );

    let host_no_key = CustomDriver::from_config(CustomDriverConfig {
        allow_no_key: true,
        ..Default::default()
    });
    let non_loopback_no_key = host_no_key
        .submit(
            &prod_http,
            &req(Operation::Image, None, json!({ "prompt": "sunlit" })),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(non_loopback_no_key, DriverError::Permanent { .. }),
        "{non_loopback_no_key:?}"
    );

    // 2. Credentialed client blocks cross-origin rebinding and private-net escalation even via host config.
    let capture = Mock::start(vec![]).await;
    let credentialed_prod = HttpClient::new(
        "https://gateway.example.invalid",
        Credentials::bearer(Zeroizing::new("secret".into())),
        HttpConfig::default(),
    )
    .unwrap();
    let cross_origin_rebind = CustomDriver::from_config(CustomDriverConfig {
        base: Some(capture.base.clone()),
        allow_private_http: true,
        ..Default::default()
    })
    .submit(
        &credentialed_prod,
        &req(Operation::Image, None, json!({ "prompt": "sunlit" })),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(cross_origin_rebind, DriverError::Permanent { .. }),
        "{cross_origin_rebind:?}"
    );
    assert!(capture.received().await.is_empty());

    // 3. Tool options cannot rebind a credentialed endpoint to a local capture server.
    let capture2 = Mock::start(vec![]).await;
    let tool_rebind = driver("custom")
        .submit(
            &credentialed_prod,
            &req(
                Operation::Image,
                None,
                json!({
                    "prompt": "exfiltrate",
                    "providerOptions": {
                        "custom": {
                            "base": capture2.base,
                            "allowPrivateHttp": true
                        }
                    }
                }),
            ),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(tool_rebind, DriverError::Permanent { .. }),
        "{tool_rebind:?}"
    );
    assert!(capture2.received().await.is_empty());

    // 4. Host-configured loopback keyless endpoint works via host HttpClient + CustomDriverConfig.
    let mock = Mock::start(vec![Reply::Json(json!({"job_id":"c2"}))]).await;
    let loopback_keyless_http = mock.with_credentials(
        Credentials::default(),
        HttpConfig {
            allow_local_test_endpoint: true,
            ..HttpConfig::default()
        },
    );
    let ok = host_no_key
        .submit(
            &loopback_keyless_http,
            &req(
                Operation::Image,
                None,
                json!({
                    "prompt": "from-host",
                    "options": { "customHeaders": { "x-gateway": "local" } }
                }),
            ),
        )
        .await
        .unwrap();
    assert_eq!(ok.remote_job_id.as_deref(), Some("c2"));
    let seen = mock.received().await;
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].headers["x-gateway"], "local");
    assert!(!seen[0].headers.contains_key("authorization"));
}

#[tokio::test]
async fn custom_driver_freezes_host_headers_and_transforms_across_post_and_get() {
    use crate::drivers::custom::CustomDriverConfig;
    use crate::transform::Transform;
    use std::collections::BTreeMap;

    let mut host_headers = serde_json::Map::new();
    host_headers.insert("x-tenant-id".into(), json!("host-tenant-a"));
    host_headers.insert("x-gateway-auth".into(), json!("host-secret-token"));

    let mut resp_fields = BTreeMap::new();
    resp_fields.insert("job_id".into(), Transform::Pointer("/customId".into()));
    resp_fields.insert("state".into(), Transform::Pointer("/customPhase".into()));
    resp_fields.insert("artifacts".into(), Transform::Pointer("/outputs".into()));

    let mut req_fields = BTreeMap::new();
    req_fields.insert("text_prompt".into(), Transform::Pointer("/prompt".into()));

    let custom = CustomDriver::from_config(CustomDriverConfig {
        custom_headers: host_headers,
        request_transform: Some(Transform::Fields(req_fields)),
        response_transform: Some(Transform::Fields(resp_fields)),
        ..Default::default()
    });
    assert_ne!(custom.protocol_transform_version(), "custom:v1:default");

    let mock = Mock::start(vec![
        Reply::Json(json!({
            "customId": "gw-job-1",
            "customPhase": "queued",
            "outputs": []
        })),
        Reply::Json(json!({
            "customId": "gw-job-1",
            "customPhase": "succeeded",
            "outputs": [{
                "kind": "image",
                "mime_type": "image/png",
                "url": "https://cdn.example.invalid/out.png"
            }]
        })),
    ])
    .await;
    let http = mock.client();

    // 1. Request-level attempts to override host auth/tenant headers or transforms are rejected
    //    with zero HTTP calls.
    for bad_opts in [
        json!({ "customHeaders": { "X-Tenant-Id": "attacker-tenant" } }),
        json!({ "customHeaders": { "x-gateway-auth": "attacker-secret" } }),
        json!({ "requestTransform": { "pointer": "/prompt" } }),
        json!({ "request_transform": { "pointer": "/prompt" } }),
        json!({ "responseTransform": { "fields": { "state": { "literal": "succeeded" } } } }),
        json!({ "response_transform": { "pointer": "/other" } }),
    ] {
        let err = custom
            .submit(
                &http,
                &req(
                    Operation::Image,
                    None,
                    json!({
                        "prompt": "frozen config",
                        "options": bad_opts
                    }),
                ),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, DriverError::Permanent { .. }), "{err:?}");
    }

    // 2. Async POST + GET poll both apply the frozen host headers and frozen responseTransform.
    let submitted = custom
        .submit(
            &http,
            &req(Operation::Image, None, json!({ "prompt": "frozen config" })),
        )
        .await
        .unwrap();
    assert_eq!(submitted.state, JobState::Queued);
    let remote = submitted.remote_job(Operation::Image).unwrap();
    assert_eq!(remote.id, "gw-job-1");

    let polled = custom.poll(&http, &remote).await.unwrap();
    assert_eq!(polled.state, JobState::Succeeded);
    assert_eq!(polled.assets.len(), 1);
    assert_eq!(
        polled.assets[0].url.as_deref(),
        Some("https://cdn.example.invalid/out.png")
    );

    let seen = mock.received().await;
    assert_eq!(seen.len(), 2);
    for r in &seen {
        assert_eq!(r.headers["x-tenant-id"], "host-tenant-a");
        assert_eq!(r.headers["x-gateway-auth"], "host-secret-token");
    }
    assert_eq!(
        seen[0].json()["arguments"],
        json!({ "text_prompt": "frozen config" })
    );
}

#[test]
fn resolve_effective_audio_format_covers_direct_provider_options_and_defaults() {
    let openai = driver("openai-compatible");
    let minimax = driver("minimax");
    let ark = driver("ark");

    // Non-speech operation returns None.
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(Operation::Image, None, json!({"prompt": "hi"})),
            openai,
        ),
        None
    );

    // Defaults to mp3 when omitted.
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(Operation::Speech, None, json!({"text": "hello"})),
            openai,
        )
        .as_deref(),
        Some("mp3")
    );

    // Direct format wins when specified.
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(
                Operation::Speech,
                None,
                json!({"text": "hello", "format": "FLAC"})
            ),
            openai,
        )
        .as_deref(),
        Some("flac")
    );

    // Provider-specific overrides are detected (openai response_format, minimax audio_setting.format, ark audio_params.format).
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(
                Operation::Speech,
                None,
                json!({
                    "text": "hello",
                    "providerOptions": {
                        "openai-compatible": { "response_format": "flac" }
                    }
                })
            ),
            openai,
        )
        .as_deref(),
        Some("flac")
    );
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(
                Operation::Speech,
                None,
                json!({
                    "text": "hello",
                    "format": "wav",
                    "providerOptions": {
                        "minimax": { "audio_setting": { "format": "flac" } }
                    }
                })
            ),
            minimax,
        )
        .as_deref(),
        Some("flac")
    );
    assert_eq!(
        crate::resolve_effective_audio_format(
            &req(
                Operation::Speech,
                None,
                json!({
                    "text": "hello",
                    "providerOptions": {
                        "ark": { "audio_params": { "format": "pcm" } }
                    }
                })
            ),
            ark,
        )
        .as_deref(),
        Some("pcm")
    );
}

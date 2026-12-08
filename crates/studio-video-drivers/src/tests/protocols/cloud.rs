use super::*;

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

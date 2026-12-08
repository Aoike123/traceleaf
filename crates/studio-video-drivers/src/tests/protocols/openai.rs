use super::*;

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

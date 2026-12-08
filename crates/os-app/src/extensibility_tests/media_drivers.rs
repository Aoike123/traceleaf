use super::*;

#[tokio::test]
async fn synthetic_ninth_media_driver_registers_rejects_duplicate_and_executes_roundtrip() {
    let mut registry = MediaDriverRegistry::with_builtins();
    assert_eq!(registry.drivers().len(), 8);

    let hits = Arc::new(AtomicUsize::new(0));
    let custom = Arc::new(StubMediaDriver::new(
        "synthetic-ninth-media",
        "https://synthetic-media.example.invalid".into(),
        hits.clone(),
    ));
    let duplicate = Arc::new(StubMediaDriver::new(
        "synthetic-ninth-media",
        "https://synthetic-media.example.invalid".into(),
        hits.clone(),
    ));

    // Duplicate registration through try_register must fail without panicking.
    registry.try_register(custom.clone()).unwrap();
    assert!(registry.try_register(duplicate.clone()).is_err());

    let dup_app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            extra_media_drivers: vec![Arc::new(StubMediaDriver::new(
                "fal",
                "https://fal.example.invalid".into(),
                hits.clone(),
            ))],
            ..Default::default()
        },
    );
    assert!(matches!(dup_app, Err(AppError::InvalidArgument(_))));

    let app = MeridianApp::in_memory_with_options(
        VideoWorkerConfig::default(),
        AppOptions {
            extra_media_drivers: vec![custom],
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(app.media_drivers.drivers().len(), 9);
    let registered = app.media_drivers.get("synthetic-ninth-media").unwrap();
    let http = HttpClient::new(
        registered.default_base_url(Operation::Image),
        Credentials::bearer("k".to_owned().into()),
        HttpConfig {
            allow_local_test_endpoint: true,
            ..Default::default()
        },
    )
    .unwrap();
    let req = MediaDriverRequest::new(Operation::Image, json!({"prompt": "synth blue heron"}));
    let out = registered.execute(&http, &req).await.unwrap();
    assert_eq!(out.state, JobState::Succeeded);
    assert_eq!(out.assets.len(), 1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

use super::*;

#[test]
fn sop_masks_structured_credentials_before_preview_and_commit() {
    let db = test_db();
    let distiller = SopDistiller::new(db.clone());
    let mut draft = SopDraft::new(
        "oauth",
        "video",
        "OAuth",
        1,
        "The new access credential is plain-access",
    );
    draft.base_content = Some("The old refresh credential was plain-refresh".into());
    draft.method_json = json!({"oauth": [{"AcCeSs_ToKeN":"plain-access", "refresh_token":"plain-refresh",
        "id_token":"plain-id", "token_count":7}], "X-API-Key":"plain-api"});
    draft.gates_json = json!([{"Authorization":"plain-header","cookie":"plain-cookie",
        "Session_Token":"plain-session","password":98456321,"secret":{"nested":"plain-nested"}}]);
    let preview = distiller.prepare(draft, &[]).unwrap();
    let oauth = &preview.sanitized.method_json["oauth"][0];
    assert_eq!(oauth["AcCeSs_ToKeN"], "****");
    assert_eq!(oauth["token_count"], 7);
    assert_eq!(preview.sanitized.gates_json[0]["password"], "****");
    assert!(!preview.diff.is_empty());
    distiller.commit(&preview).unwrap();
    let stored: String = db
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT method_json || gates_json FROM sop_methods WHERE id='oauth'",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    for value in [serde_json::to_string(&preview).unwrap(), stored] {
        assert!(!value.contains("plain-"));
        assert!(!value.contains("98456321"));
    }
    let mut old_preview = preview;
    old_preview.sanitized.method_json["access_token"] = json!("plain-legacy");
    assert!(distiller.commit(&old_preview).is_err());
    assert!(
        !distiller
            .load_method("oauth")
            .unwrap()
            .unwrap()
            .method_json
            .to_string()
            .contains("plain-legacy")
    );
}

#[test]
fn sop_distillation_redacts_secrets_and_produces_line_diff() {
    let db = test_db();
    let distiller = SopDistiller::new(db.clone());
    let secret = "sk-live-ABCDEF123456";

    let draft = SopDraft {
        id: "sop-secret".to_string(),
        studio_id: "studio-code".to_string(),
        title: "Secret-free SOP".to_string(),
        version: 2,
        content: format!("# Plan\napi_key={secret}\nrender final"),
        method_json: json!({
            "summary": format!("use {secret} carefully"),
            "steps": ["open", "render"]
        }),
        gates_json: json!([
            {"phase": "final", "required_packs": ["render"], "human_confirm": true}
        ]),
        base_content: Some("# Plan\napi_key=OLD\nrender final".to_string()),
    };

    let preview = distiller
        .prepare(draft, &[secret.to_string()])
        .expect("prepare sop");
    assert_eq!(preview.redactions_count, 2);
    assert!(!preview.sanitized.content.contains(secret));
    assert!(!preview.sanitized.title.contains(secret));
    assert_eq!(preview.diff.modified, 1);
    assert!(preview.diff.changes.iter().all(|change| {
        change
            .before
            .as_deref()
            .map_or(true, |line| !line.contains(secret))
            && change
                .after
                .as_deref()
                .map_or(true, |line| !line.contains(secret))
    }));

    let committed = distiller.commit(&preview).expect("commit sop");
    assert_eq!(committed.id, "sop-secret");
    assert!(!committed.content().contains(secret));
    assert!(committed.content().contains("****"));
    assert_eq!(committed.redactions_count(), 2);

    let raw: (String, String, String) = db
        .with_conn(|conn| {
            let row = conn.query_row(
                "SELECT title, method_json, gates_json FROM sop_methods WHERE id = ?1",
                ("sop-secret",),
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            Ok(row)
        })
        .expect("read sop row");
    assert!(!raw.0.contains(secret));
    assert!(!raw.1.contains(secret));
    assert!(!raw.2.contains(secret));
    let stored: Value = serde_json::from_str(&raw.1).expect("stored method json");
    assert_eq!(stored["redactions_count"].as_u64(), Some(2));
    assert!(
        stored["content"]
            .as_str()
            .expect("content")
            .contains("****")
    );

    let loaded = distiller
        .load_method("sop-secret")
        .expect("load method")
        .expect("method exists");
    assert_eq!(loaded.version, 2);
    assert!(!loaded.content().contains(secret));

    let mut second = SopDraft::new(
        "sop-secret-2",
        "studio-code",
        "Second sanitized SOP",
        1,
        format!("token={secret}\nsecond line"),
    );
    second.method_json = json!({ "summary": "second" });
    let result = distiller
        .distill_and_commit(second, &[secret.to_string()])
        .expect("distill and commit");
    assert!(!result.method.content().contains(secret));
    assert!(!result.diff.is_empty());
}

#[test]
fn sop_line_diff_is_structured_and_short_secrets_are_masked() {
    let changes = SopDistiller::diff_lines("alpha\nbeta\ngamma", "alpha\nBETA\ngamma\ndelta");
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].change, SopLineChange::Modified);
    assert_eq!(changes[0].line_no, 2);
    assert_eq!(changes[0].before.as_deref(), Some("beta"));
    assert_eq!(changes[0].after.as_deref(), Some("BETA"));
    assert_eq!(changes[1].change, SopLineChange::Added);
    assert_eq!(changes[1].after.as_deref(), Some("delta"));

    let removed = SopDistiller::diff_lines("alpha\nbeta\ngamma", "alpha\ngamma");
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].change, SopLineChange::Removed);
    assert_eq!(removed[0].before.as_deref(), Some("beta"));

    let redacted = SopDistiller::redact_text("token=abc123", &["abc123".to_string()]);
    assert_eq!(redacted.text, "token=****");
    assert_eq!(redacted.redactions, 1);
}

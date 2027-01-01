use super::*;

#[cfg(unix)]
#[test]
fn codex_auto_compaction_applies_to_start_and_cold_resume() {
    let mut f = CommandFixture::new("hold");
    let initial = Some(AutoCompactionSetting::Codex {
        token_limit: 50_000,
    });
    f.session.set_auto_compaction(initial.clone());
    f.start();
    f.session.set_auto_compaction(initial);
    assert!(!f.session.restart_needed());

    f.session
        .set_auto_compaction(Some(AutoCompactionSetting::Codex {
            token_limit: 80_000,
        }));
    assert!(f.session.restart_needed());
    f.session.prepare_fork_turn().unwrap();
    f.session.set_auto_compaction(None);
    assert!(f.session.restart_needed());
    f.session.prepare_fork_turn().unwrap();
    assert!(!f.session.restart_needed());

    let wire = f.wire();
    let start = wire.iter().find(|r| r["method"] == "thread/start").unwrap();
    assert_eq!(
        start["params"]["config"]["model_auto_compact_token_limit"],
        50_000
    );
    let mut resumed = wire.iter().filter(|r| r["method"] == "thread/resume");
    let changed = &resumed.next().unwrap()["params"];
    assert_eq!(changed["threadId"], "thread");
    assert_eq!(changed["config"]["model_auto_compact_token_limit"], 80_000);
    let cleared = &resumed.next().unwrap()["params"];
    assert_eq!(cleared["threadId"], "thread");
    assert!(
        cleared["config"]
            .get("model_auto_compact_token_limit")
            .is_none()
    );
    assert!(resumed.next().is_none());
}

#[cfg(unix)]
#[test]
fn codex_auto_compaction_matches_a_configured_default_by_provider_and_model() {
    for (provider, expected) in [("openai", Some(50_000)), ("different", None)] {
        let mut f = CommandFixture::new("hold");
        f.session
            .set_default_model_auto_compactions(vec![ModelAutoCompaction {
                model: ModelSelection::Native {
                    provider_id: Some(provider.into()),
                    model_id: "synthetic".into(),
                },
                setting: AutoCompactionSetting::Codex {
                    token_limit: 50_000,
                },
            }]);
        f.start();
        let wire = f.wire();
        let start = wire.iter().find(|r| r["method"] == "thread/start").unwrap();
        assert!(start["params"]["model"].is_null());
        assert_eq!(
            start["params"]["config"]["model_auto_compact_token_limit"].as_u64(),
            expected,
        );
    }
}

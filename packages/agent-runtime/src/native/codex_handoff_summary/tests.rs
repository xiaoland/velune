use super::*;

#[test]
fn begun_summary_job_is_running_before_its_first_poll() {
    let request = HandoffSummaryRequest {
        work_id: "synthetic-work".into(),
        source_native_id: "synthetic-thread".into(),
        source_provider_id: "synthetic-provider".into(),
        source_model_id: "synthetic-model".into(),
        selected_model: None,
        effort: None,
    };
    let mut job = Job::new(
        request,
        "velune_handoff_summary:synthetic-work".into(),
        1,
        std::collections::BTreeSet::new(),
    );

    assert!(!job.is_terminal());
    job.update_status();
    assert!(matches!(
        job.status,
        HandoffSummaryStatus::Running {
            phase: HandoffSummaryPhase::ReadingSource,
            ..
        }
    ));
    assert!(job.artifact().is_none());
}

#[test]
fn terminal_artifact_receipt_distinguishes_not_created_archived_and_maybe_exists() {
    let request = || HandoffSummaryRequest {
        work_id: "synthetic-work".into(),
        source_native_id: "synthetic-thread".into(),
        source_provider_id: "synthetic-provider".into(),
        source_model_id: "synthetic-model".into(),
        selected_model: None,
        effort: None,
    };
    let mut not_created = Job::new(
        request(),
        "velune_handoff_summary:synthetic-work".into(),
        1,
        std::collections::BTreeSet::new(),
    );
    not_created.failure = Some(("synthetic".into(), "before fork".into()));
    not_created.finish();
    assert_eq!(
        not_created.artifact().unwrap().state,
        HandoffSummaryArtifactState::NotCreated
    );

    let mut maybe_exists = Job::new(
        request(),
        "velune_handoff_summary:synthetic-work".into(),
        1,
        std::collections::BTreeSet::new(),
    );
    maybe_exists.fork_requested = true;
    maybe_exists.cancelled = true;
    maybe_exists.finish();
    let receipt = maybe_exists.artifact().unwrap();
    assert_eq!(receipt.state, HandoffSummaryArtifactState::MayExist);
    assert_eq!(receipt.temporary_thread_id, None);

    let mut archived = Job::new(
        request(),
        "velune_handoff_summary:synthetic-work".into(),
        1,
        std::collections::BTreeSet::new(),
    );
    archived.fork_requested = true;
    archived.cleanup_state = HandoffSummaryCleanupState::Archived;
    archived.failure = Some((
        "synthetic".into(),
        "finished with an earlier failure".into(),
    ));
    archived.finish();
    assert_eq!(
        archived.artifact().unwrap().state,
        HandoffSummaryArtifactState::Archived
    );
}

#[test]
fn post_fork_dispatch_error_keeps_failed_job_and_maybe_exists_receipt() {
    let request = HandoffSummaryRequest {
        work_id: "synthetic-work".into(),
        source_native_id: "synthetic-source".into(),
        source_provider_id: "synthetic-provider".into(),
        source_model_id: "synthetic-model".into(),
        selected_model: None,
        effort: None,
    };
    let mut job = Job::new(
        request,
        "velune_handoff_summary:synthetic-work".into(),
        1,
        std::collections::BTreeSet::new(),
    );
    job.fork_requested = true;
    job.temporary_thread_id = Some("synthetic-fork".into());
    job.settle_error(&Error::with_code("synthetic dispatch failure", "transport"));

    assert!(matches!(
        job.status,
        HandoffSummaryStatus::Failed { ref code, .. } if code == "transport"
    ));
    let receipt = job.artifact().expect("terminal job keeps its receipt");
    assert_eq!(receipt.state, HandoffSummaryArtifactState::MayExist);
    assert_eq!(
        receipt.temporary_thread_id.as_deref(),
        Some("synthetic-fork")
    );
}

#[test]
#[ignore = "requires VELUNE_TEST_CODEX pointing to the installed Codex"]
fn compaction_overrides_start_the_installed_codex() {
    use std::io::{BufRead as _, BufReader, Write as _};
    let binary = std::env::var_os("VELUNE_TEST_CODEX").expect("VELUNE_TEST_CODEX");
    let home = std::env::temp_dir().join(format!("velune-codex-overrides-{}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("config.toml"),
        "[model_providers.custom]\nname = \"Custom\"\nbase_url = \"http://127.0.0.1:9/v1\"\nwire_api = \"responses\"\n",
    )
    .unwrap();
    let config = json!({"openai_base_url":"http://127.0.0.1:9/v1"});
    for source in ["openai", "custom"] {
        let (_, overrides) = compaction_provider(source, 1, &config);
        let mut child = std::process::Command::new(&binary)
            .arg("app-server")
            .args(overrides)
            .env("CODEX_HOME", &home)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let _ = writeln!(
            input,
            "{}",
            json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"velune","version":"0"}}})
        );
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            line.contains("\"result\""),
            "{source}: Codex rejected the compaction overrides: {line}"
        );
    }
    let _ = std::fs::remove_dir_all(home);
}

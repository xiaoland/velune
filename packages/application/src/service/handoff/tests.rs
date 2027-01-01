use super::{
    requirements::{HandoffRequirementEntry, latest_summary_requirement_id},
    *,
};
use crate::service::history_workers::HistoryResult;
use std::path::PathBuf;

fn ready_work() -> HandoffSummaryWork {
    let history = velune_agent_runtime::history::HistoryConfig {
        kind: crate::conversation::RuntimeKind::Codex166,
        execution: velune_agent_runtime::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: None,
        binary: PathBuf::from("/synthetic/codex"),
        node_binary: PathBuf::new(),
        resources_directory: PathBuf::from("/synthetic/resources"),
        root: PathBuf::from("/synthetic/codex/sessions"),
        home: PathBuf::from("/synthetic/codex"),
    };
    let native = velune_agent_runtime::native::NativeConfig {
        execution: velune_agent_runtime::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: None,
        kind: velune_agent_runtime::native::NativeKind::Codex166,
        binary: PathBuf::from("/synthetic/codex"),
        node_binary: None,
        agent_dir: PathBuf::from("/synthetic/codex"),
        resources_directory: PathBuf::from("/synthetic/resources"),
        projection_directory: PathBuf::from("/synthetic/projection"),
        gateway: None,
        auto_compaction: None,
        mcp_servers: Vec::new(),
        session_agents: Vec::new(),
        session_resources: Default::default(),
    };
    HandoffSummaryWork {
        started_at: Instant::now(),
        dispatch: tracing::dispatcher::get_default(Clone::clone),
        span: tracing::Span::none(),
        queued: None,
        source_anchor: Some(None),
        requirement_id: "requirement-1".into(),
        source_runtime_id: "codex".into(),
        conversation_id: "codex:thread-1".into(),
        target_runtime_id: "pi".into(),
        status: velune_application_api::HandoffSummaryStatus::Ready {
            prepared_token: "token-1".into(),
        },
        session: None,
        summary: Some(Arc::new(Retained::from_parts(
            PreparedHandoffSummary {
                text: "synthetic portable summary".into(),
                source_fingerprint: "source-fingerprint".into(),
                source_turn_id: "turn-1".into(),
            },
            DataRetention::default(),
        ))),
        prepared_token: Some("token-1".into()),
        bound_request_digest: None,
        delivery_accepted: false,
        send_pending: false,
        source: crate::local::handoff_summary::HandoffRequirementSource {
            physical_runtime_id: "codex".into(),
            history,
            native,
            native_id: "thread-1".into(),
        },
        facts: Arc::new(Retained::from_parts(
            HandoffRequirementFacts {
                required: true,
                source_provider_id: Some("openai".into()),
                source_model_id: Some("gpt-6-sol".into()),
                models: Vec::new(),
                default_model_issue: None,
            },
            DataRetention::default(),
        )),
        summary_model: None,
        effort: None,
        cancel_requested: false,
        expires: Some(Instant::now() + HANDOFF_RESULT_RETENTION),
    }
}

fn requirement(expires: Instant, model_id: &str) -> HandoffRequirementEntry {
    HandoffRequirementEntry {
        source_runtime_id: "codex".into(),
        conversation_id: "logical:conversation".into(),
        target_runtime_id: "pi".into(),
        status: velune_application_api::HandoffRequirements::PortableSummaryRequired {
            summary_basis: Box::new(velune_application_api::NextTurnInput {
                runtime_id: "codex".into(),
                runtime_type: None,
                providers: Vec::new(),
                catalog: Some(Vec::new()),
                known_efforts: None,
                permission_options: None,
                turn_settings: Vec::new(),
                conversation_runtime_id: None,
                same_account_model_keys: Vec::new(),
                model_record_key: None,
                kept: None,
                runtime_choices: None,
                agent_permission: None,
                new_conversation: Default::default(),
                routes: Vec::new(),
            }),
            default_model_issue: None,
        },
        expires,
        source: None,
        facts: Some(Arc::new(Retained::from_parts(
            HandoffRequirementFacts {
                required: true,
                source_provider_id: Some("openai".into()),
                source_model_id: Some(model_id.into()),
                models: Vec::new(),
                default_model_issue: None,
            },
            DataRetention::default(),
        ))),
    }
}

#[test]
fn active_summary_and_pending_delivery_outlive_the_result_retention_window() {
    let now = Instant::now();
    let later = now + HANDOFF_RESULT_RETENTION + Duration::from_secs(1);
    let mut work = ready_work();
    work.expires = Some(now);
    assert!(!work.is_retained(later));
    work.send_pending = true;
    assert!(work.is_retained(later));
    work.send_pending = false;
    work.status = velune_application_api::HandoffSummaryStatus::Running;
    work.expires = None;
    assert!(work.is_retained(later));
}

#[test]
fn cancelling_ready_summary_revokes_token_idempotently() {
    let now = Instant::now();
    let mut work = ready_work();
    assert!(revoke_prepared_handoff(&mut work, now));
    assert!(work.summary.is_none());
    assert!(work.prepared_token.is_none());
    assert!(matches!(
        work.status,
        velune_application_api::HandoffSummaryStatus::Cancelled
    ));
    assert!(!revoke_prepared_handoff(&mut work, now));
}

#[test]
fn cancelling_inflight_prepared_send_blocks_late_context_completion() {
    let mut work = ready_work();
    work.send_pending = true;
    work.cancel_requested = true;
    let now = Instant::now() - Duration::from_secs(3);
    assert!(cancel_late_handoff_result(&mut work, now));
    assert!(work.summary.is_none());
    assert!(work.prepared_token.is_none());
    assert!(!work.cancel_requested);
    assert!(matches!(
        work.status,
        velune_application_api::HandoffSummaryStatus::Cancelled
    ));
}

#[test]
fn accepted_handoff_cannot_be_revoked_by_summary_cancel() {
    let mut work = ready_work();
    work.delivery_accepted = true;
    assert!(!revoke_prepared_handoff(&mut work, Instant::now()));
    work.cancel_requested = true;
    assert!(!cancel_late_handoff_result(&mut work, Instant::now()));
    assert_eq!(work.prepared_token.as_deref(), Some("token-1"));
}

#[test]
fn recovery_excludes_running_and_send_pending_summary_work() {
    let mut running = ready_work();
    running.status = velune_application_api::HandoffSummaryStatus::Running;
    let mut sending = ready_work();
    sending.send_pending = true;
    let mut starts = BTreeMap::new();
    starts.insert(1, "start-pending".into());
    let works = BTreeMap::from([
        ("running-summary".to_owned(), running),
        ("send-pending".to_owned(), sending),
        ("ready-summary".to_owned(), ready_work()),
    ]);
    let active = active_handoff_summary_ids(&starts, &works);
    assert!(active.contains("start-pending"));
    assert!(active.contains("running-summary"));
    assert!(active.contains("send-pending"));
    assert!(!active.contains("ready-summary"));
}

#[test]
fn begin_uses_the_latest_source_model_and_catalog_facts() {
    let now = Instant::now();
    let entries = BTreeMap::from([
        (
            "old-check".into(),
            requirement(now + Duration::from_secs(30), "old-model"),
        ),
        (
            "fresh-check".into(),
            requirement(now + Duration::from_secs(180), "new-model"),
        ),
    ]);
    let selected =
        latest_summary_requirement_id(&entries, "codex", "logical:conversation", "pi", now)
            .expect("latest requirements");
    assert_eq!(selected, "fresh-check");
    assert_eq!(
        entries[&selected]
            .facts
            .as_ref()
            .and_then(|facts| facts.source_model_id.as_deref()),
        Some("new-model")
    );
}

fn handoff_intent_owner(root: &std::path::Path) -> (Owner, mpsc::Sender<Job>, mpsc::Receiver<Job>) {
    use crate::config::{RuntimeInstance, RuntimeKind};

    let mut app = Application::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    for (id, type_id) in [("codex", RuntimeKind::Codex166), ("pi", RuntimeKind::Pi)] {
        app.runtime
            .upsert_runtime(RuntimeInstance {
                id: id.into(),
                name: format!("Synthetic {id}"),
                enabled: true,
                type_id,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    ("binary".into(), "/usr/bin/false".into()),
                    ("nodeBinary".into(), "/usr/bin/false".into()),
                    ("agentDir".into(), root.to_string_lossy().into_owned()),
                ]),
            })
            .unwrap();
    }
    let (sender, jobs) = mpsc::channel();
    let owner = Owner::new(
        app,
        sender.clone(),
        Default::default(),
        crate::service::history_workers::HistoryWorkers::start().unwrap(),
        crate::service::runtime_catalog::CatalogWorker::start().unwrap(),
    );
    (owner, sender, jobs)
}

fn read_intent_requirements(
    owner: &mut Owner,
    sender: &mpsc::Sender<Job>,
    thread: usize,
    request_id: Option<String>,
) -> velune_application_api::HandoffRequirements {
    let view = ClientViewId("handoff".into());
    owner.ensure_view(&view, false);
    let (reply, result) = mpsc::channel();
    owner.read_handoff_requirements(HandoffRequirementsRequest {
        view,
        context: None,
        source_runtime_id: "codex".into(),
        conversation_id: format!("codex:thread-{thread}"),
        target_runtime_id: "pi".into(),
        request_id,
        reply,
        completion: sender.clone(),
    });
    match result
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap()
        .response
    {
        Response::ReadHandoffRequirements(status) => status,
        _ => panic!("unexpected preflight reply"),
    }
}

#[test]
fn handoff_requirements_intent_is_retained_while_other_preflights_are_pending() {
    use velune_application_api::HandoffRequirements as Requirements;
    use velune_test_support::TempRoot;

    let root = TempRoot::new("handoff-requirement-intents");
    let (mut owner, sender, _jobs) = handoff_intent_owner(root.path());
    let read = |owner: &mut Owner, thread, request_id| {
        read_intent_requirements(owner, &sender, thread, request_id)
    };
    // Keep preceding completions unapplied, as when the history workers are still occupied.
    for thread in 0..10 {
        assert!(matches!(
            read(&mut owner, thread, None),
            Requirements::Checking { .. }
        ));
    }
    let last = read(&mut owner, 10, None);
    let Requirements::Checking { request_id } = last else {
        panic!("the next preflight must be retained: {last:?}");
    };
    let job = owner.sequence;
    assert!(matches!(
        read(&mut owner, 10, None),
        Requirements::Checking { request_id: duplicate } if duplicate == request_id
    ));
    owner.finish_handoff_requirements(
        job,
        Ok(Retained::from_parts(
            HandoffRequirementFacts {
                required: false,
                source_provider_id: None,
                source_model_id: None,
                models: Vec::new(),
                default_model_issue: None,
            },
            DataRetention::default(),
        )),
    );
    assert!(matches!(
        read(&mut owner, 10, Some(request_id)),
        Requirements::Ready
    ));
}

#[test]
fn handoff_summary_intent_waits_for_a_fork_slot_and_can_be_cancelled_before_launch() {
    use velune_application_api::{HandoffRequirements as Requirements, HandoffSummaryStatus};
    use velune_test_support::TempRoot;

    let root = TempRoot::new("handoff-summary-intents");
    let (mut owner, sender, jobs) = handoff_intent_owner(root.path());
    for thread in 0..4 {
        assert!(matches!(
            read_intent_requirements(&mut owner, &sender, thread, None),
            Requirements::Checking { .. }
        ));
        owner.finish_handoff_requirements(
            owner.sequence,
            Ok(Retained::from_parts(
                HandoffRequirementFacts {
                    required: true,
                    source_provider_id: Some("synthetic-provider".into()),
                    source_model_id: Some("synthetic-model".into()),
                    models: Vec::new(),
                    default_model_issue: None,
                },
                DataRetention::default(),
            )),
        );
    }
    let start = |owner: &mut Owner, thread| {
        let (reply, result) = mpsc::channel();
        owner.begin_handoff_summary(BeginHandoffSummaryRequest {
            source_runtime_id: "codex".into(),
            conversation_id: format!("codex:thread-{thread}"),
            target_runtime_id: "pi".into(),
            summary_model: None,
            effort: None,
            remote: false,
            reply,
            completion: sender.clone(),
        });
        match result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
            .response
        {
            Response::BeginHandoffSummary(start) => start.work_id,
            _ => panic!("unexpected summary receipt"),
        }
    };
    let first = start(&mut owner, 0);
    let first_job = owner.sequence;
    let second = start(&mut owner, 1);
    let third = start(&mut owner, 2);
    let cancelled = start(&mut owner, 3);
    assert_eq!(start(&mut owner, 2), third);

    let registered = |owner: &Owner| {
        owner
            .application
            .runtime
            .handoff_forks
            .recovery_plans()
            .unwrap()
            .into_iter()
            .map(|plan| plan.work_id)
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(registered(&owner), [first.clone(), second.clone()].into());
    let (reply, result) = mpsc::channel();
    owner.cancel_handoff_summary(cancelled, false, reply);
    assert!(matches!(
        result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap()
            .response,
        Response::CancelHandoffSummary(HandoffSummaryStatus::Cancelled)
    ));
    loop {
        let Job::HistoryFinished(finished) = jobs.recv_timeout(Duration::from_secs(30)).unwrap()
        else {
            continue;
        };
        if finished.id == first_job {
            let HistoryResult::HandoffSummaryStarted { work_id, result } = finished.result else {
                panic!("expected the first fork's launch receipt");
            };
            assert_eq!(work_id, first);
            assert!(result.is_err(), "/usr/bin/false must fail to launch a fork");
            owner.finish_handoff_summary_start(first_job, work_id, *result);
            break;
        }
    }
    owner.advance_handoff_summaries();
    assert_eq!(registered(&owner), [second, third].into());
}

#[test]
fn prepared_handoff_intent_shares_the_original_source_validation_result() {
    use velune_test_support::TempRoot;

    let root = TempRoot::new("prepared-send-intents");
    let (mut owner, sender, _jobs) = handoff_intent_owner(root.path());
    let view = ClientViewId("handoff".into());
    owner.ensure_view(&view, false);
    owner
        .handoff
        .summary_works
        .insert("prepared-work".into(), ready_work());
    let send = |owner: &mut Owner, text: &str| {
        let (reply, result) = mpsc::channel();
        owner.send_prepared_handoff(
            view.clone(),
            None,
            Command::SendPreparedHandoff {
                source_runtime_id: "codex".into(),
                conversation_id: "codex:thread-1".into(),
                target_runtime_id: "pi".into(),
                selection: None,
                turn: crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: text.into(),
                    effort: None,
                    permission_mode: None,
                    attachments: Vec::new(),
                },
                prepared_token: "token-1".into(),
            },
            None,
            reply,
            sender.clone(),
        );
        result
    };
    let first = send(&mut owner, "same input");
    let job = owner.sequence;
    let duplicate = send(&mut owner, "same input");
    let changed = send(&mut owner, "different input");
    owner.finish_prepared_handoff_context(
        job,
        "prepared-work".into(),
        Err((
            "source_changed".into(),
            "合成来源已修改，请重新准备接续".into(),
        )),
    );
    for reply in [first, duplicate] {
        let Err(error) = reply.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!("source validation should reject the handoff");
        };
        assert_eq!(error.code, "source_changed");
    }
    let Err(error) = changed.recv_timeout(Duration::from_secs(2)).unwrap() else {
        panic!("different input cannot reuse a prepared handoff");
    };
    assert_eq!(error.code, "prepared_request_mismatch");
}

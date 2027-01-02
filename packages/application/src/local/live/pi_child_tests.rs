use super::*;
use crate::local::session::Session;
use serde_json::json;

fn drain_owners_until(core: &mut CoreRuntime, ready: impl Fn(&CoreRuntime) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        core.for_each_session(CoreRuntime::drain_runtime).unwrap();
        if ready(core) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "Pi owners did not reach the expected confirmed state"
        );
        std::thread::yield_now();
    }
}

#[test]
fn failed_source_refresh_backoff_survives_change_notifications() {
    let mut now = Instant::now();
    let mut watch = SourceWatch::new("synthetic".into(), now);
    for seconds in [2, 4, 8, 16, 32, 60, 60] {
        watch.defer_refresh(now);
        let due = now + Duration::from_secs(seconds);
        assert_eq!(watch.refresh_due, due);
        watch.request_refresh(now);
        assert_eq!(watch.refresh_due, due);
        now = due;
    }
    watch.reset_retry(now);
    watch.defer_refresh(now);
    assert_eq!(watch.refresh_due, now + Duration::from_secs(2));
}

#[test]
fn postponed_source_refresh_stays_short_even_with_new_notifications() {
    let mut now = Instant::now();
    let mut watch = SourceWatch::new("synthetic".into(), now);
    let interval = SOURCE_REFRESH_RETRY_INTERVAL;
    for _ in 0..6 {
        watch.postpone_refresh(now);
        watch.request_refresh(now);
        assert_eq!(watch.refresh_due, now + interval);
        now += interval;
    }
    // The first actual failure still uses the first backoff interval.
    watch.defer_refresh(now);
    assert_eq!(watch.refresh_due, now + interval);
    now += interval;
    watch.defer_refresh(now);
    assert_eq!(watch.refresh_due, now + interval * 2);

    // Successful explicit validation clears failure-only retry work. A new
    // source notification remains scheduled, free of the old deadline.
    let mut watch = SourceWatch::new("synthetic".into(), now);
    watch.defer_refresh(now);
    watch.reset_retry(now);
    assert!(!watch.refresh_requested);
    watch.defer_refresh(now);
    watch.request_refresh(now);
    watch.reset_retry(now);
    assert!(watch.refresh_requested);
    assert_eq!(watch.refresh_due, now);
}

#[test]
fn failed_source_refresh_retries_same_generation_after_backoff() {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-source-refresh-retry-{:x}",
        u64::from_le_bytes(nonce)
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let summary = crate::conversation::ConversationSummary {
        initiator: None,
        native_read_state: None,
        id: "pi:synthetic".into(),
        runtime_id: "pi".into(),
        title: crate::conversation::ConversationTitle::Untitled,
        cwd: None,
        created_at_unix_ms: None,
        updated_at_unix_ms: None,
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        parent_conversation_id: None,
        fork_parent_id: None,
    };
    let snapshot = PiProjection::new(summary).snapshot.unwrap();
    let core = &mut application.runtime;
    core.session.active_state = ActiveState::History(Box::new(snapshot.into()));
    core.session.source = Some(SourceWatch {
        refresh_generation: 7,
        refresh_pending: Some(7),
        ..SourceWatch::new("pi:synthetic".into(), Instant::now())
    });

    core.fail_source_refresh(7);
    let watch = core.session.source.as_ref().unwrap();
    assert!(watch.refresh_requested);
    assert!(watch.refresh_pending.is_none());
    assert!(watch.refresh_due > Instant::now());
    assert!(core.take_source_refresh().is_none());

    core.session.source.as_mut().unwrap().refresh_due = Instant::now() - Duration::from_secs(1);
    let (id, runtime, generation) = core.take_source_refresh().unwrap();
    assert_eq!(
        (id.as_str(), runtime.as_str(), generation),
        ("pi:synthetic", "pi", 7)
    );
    assert_eq!(
        core.session.source.as_ref().unwrap().refresh_pending,
        Some(7)
    );
    application.close().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn pi_notification_handoff_retains_connection_without_claiming_activity() {
    for (delivered, running, turn_running) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!(
            "velune-pi-notification-activity-{:x}",
            u64::from_le_bytes(nonce)
        ));
        std::fs::create_dir_all(&root).unwrap();
        if delivered {
            std::fs::write(root.join("delivered"), "").unwrap();
        }
        if running {
            std::fs::write(root.join("running"), "").unwrap();
        }
        if turn_running {
            std::fs::write(root.join("turn-active"), "").unwrap();
        }
        let helper = root.join("rpc.py");
        std::fs::write(&helper, r#"
import json,pathlib,sys
root=pathlib.Path(__file__).parent
for line in sys.stdin:
 r=json.loads(line); kind=r['type']; data={}
 if kind=='get_commands': data={'commands':[{'name':'velune-background-work'}]}
 elif kind=='prompt':
  frame={'version':1,'kind':'snapshot','tasks':[{'id':'before-compaction','status':'completed','notifyOnCompletion':True,'notified':True}],
         'persistedNotificationIds':['before-compaction'] if (root/'delivered').exists() else []}
  if (root/'running').exists(): frame['tasks'].append({'id':'still-alive','status':'running'})
  if (root/'turn-active').exists(): print(json.dumps({'type':'agent_start'}),flush=True)
  print(json.dumps({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.background-work-v1','statusText':json.dumps(frame)}),flush=True)
  data={'disposition':'handled'}
 print(json.dumps({'type':'response','id':r['id'],'command':kind,'success':True,'data':data}),flush=True)
"#).unwrap();
        let mut application = crate::Application::open(crate::Options {
            home_directory: root.clone(),
            resources_directory: root.clone(),
        })
        .unwrap();
        let config: PiConfig = serde_json::from_value(json!({
            "execution":{"kind":"local"},"os_home":root,
            "binary":"/usr/bin/python3","node_binary":"/usr/bin/python3","rpc_entry":helper,
        }))
        .unwrap();
        let mut pi = pi::PiSession::new(config.clone());
        pi.start(
            pi::Client::spawn(config).unwrap(),
            PiProjection::new(crate::conversation::ConversationSummary {
                initiator: None,
                native_read_state: None,
                id: "pi:synthetic".into(),
                runtime_id: "pi".into(),
                title: crate::conversation::ConversationTitle::Untitled,
                cwd: None,
                created_at_unix_ms: None,
                updated_at_unix_ms: None,
                native_activity: None,
                content_version: None,
                can_rename: false,
                can_delete: false,
                parent_conversation_id: None,
                fork_parent_id: None,
            }),
        );
        let core = &mut application.runtime;
        core.runtime_instances = vec![RuntimeInstance {
            enabled: true,
            id: "pi".into(),
            name: "Synthetic Pi".into(),
            type_id: RuntimeKind::Pi,
            gateway_id: String::new(),
            settings: Default::default(),
        }];
        core.session.install_execution(
            ActiveState::Pi(Box::new(pi)),
            execution::SessionExecution::native(
                core.resolve_runtime_address("pi")
                    .configured_instance()
                    .unwrap()
                    .clone(),
            ),
        );
        core.elsewhere = ElsewhereScan {
            at: Some(Instant::now()),
            found: Vec::new(),
            ..ElsewhereScan::default()
        };
        assert!(
            core.session.executing(),
            "startup discovery is still pending"
        );
        drain_owners_until(core, |core| {
            let live = core.session.active_state.live().unwrap();
            let Ok(tasks) = live.background_tasks() else {
                return false;
            };
            tasks.live
                && tasks
                    .tasks
                    .iter()
                    .any(|task| task.id == "before-compaction")
                && live.turn_running() == turn_running
                && (!delivered || !live.has_pending_metadata())
        });
        assert_eq!(
            core.session.executing(),
            turn_running || running || !delivered
        );
        let view = core.current_snapshot().unwrap();
        assert_eq!(
            view.run_state,
            if turn_running {
                RunState::Running
            } else {
                RunState::Idle
            }
        );
        assert_eq!(view.actions.can_send, !turn_running);
        assert_eq!(
            view.follow_up.can_queue, turn_running,
            "only an active parent turn offers queue instead of normal send"
        );
        let activity = core.active_conversations();
        let active = activity
            .iter()
            .find(|item| item.conversation_id == "pi:synthetic");
        assert_eq!(active.is_some(), turn_running || running);
        assert_eq!(
            active.is_some_and(|item| item.blocks_idle_submission),
            turn_running,
            "only native turn activity revokes stale idle admission; background and notification handoff do not"
        );
        core.shutdown_active().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn public_cancel_routes_to_owned_pi_child_without_starting_or_aborting_sessions() {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-pi-child-control-{:x}",
        u64::from_le_bytes(nonce)
    ));
    std::fs::create_dir_all(&root).unwrap();
    let helper = root.join("rpc.py");
    std::fs::write(&helper, r#"
import base64,json,pathlib,sys
root=pathlib.Path(__file__).parent
stopped=False
for line in sys.stdin:
 r=json.loads(line); kind=r['type']; data={}
 with (root/'calls').open('a') as f:f.write(kind+'\n')
 if kind=='get_commands':data={'commands':[{'name':'velune-background-work'}]}
 elif kind=='prompt':
  assert r['message'].startswith('/velune-background-work ')
  encoded=r['message'].split(' ')[1]; command=json.loads(base64.urlsafe_b64decode(encoded+'='*((-len(encoded))%4)))
  with (root/'calls').open('a') as f:f.write('operation:'+command['operation']+'\n')
  if command['operation']=='stop_child':
   assert command['sessionFile']==str(root/'child.jsonl')
   stopped=True
   (root/'stopped').write_text(command['sessionFile'])
  children=[{'sessionFile':str(root/'child.jsonl'),'state':'stopping' if stopped else 'running','canStop':not stopped}, {'sessionFile':str(root/'sibling.jsonl'),'state':'running','canStop':True}]
  frame={'version':1,'kind':'snapshot','tasks':[{'id':'shell','status':'running'}],'children':children}
  if (root/'unknown').exists():frame.update(children=[],childrenUnknown=True)
  print(json.dumps({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.background-work-v1','statusText':json.dumps(frame)}),flush=True)
  data={'disposition':'handled'}
 elif kind=='get_messages':data={'messages':[]}
 print(json.dumps({'type':'response','id':r['id'],'command':kind,'success':True,'data':data}),flush=True)
"#).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let summary = |id: String, parent| crate::conversation::ConversationSummary {
        id,
        runtime_id: "pi".into(),
        title: crate::conversation::ConversationTitle::Untitled,
        cwd: Some(root.to_string_lossy().into_owned()),
        created_at_unix_ms: None,
        updated_at_unix_ms: None,
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
        parent_conversation_id: parent,
        fork_parent_id: None,
        initiator: None,
        native_read_state: None,
    };
    let parent_id = "pi:parent".to_string();
    let child_id = format!("pi:{}", root.join("child.jsonl").display());
    let sibling_id = format!("pi:{}", root.join("sibling.jsonl").display());
    let config: PiConfig =
        serde_json::from_value(json!({"execution":{"kind":"local"},"os_home":root,
            "binary":"/usr/bin/python3","node_binary":"/usr/bin/python3","rpc_entry":helper}))
        .unwrap();
    let client = pi::Client::spawn(config.clone()).unwrap();
    let mut pi = pi::PiSession::new(config);
    pi.start(client, PiProjection::new(summary(parent_id.clone(), None)));
    let mut child = PiProjection::new(summary(child_id.clone(), Some(parent_id)))
        .snapshot
        .unwrap();
    child.actions.can_send = false;
    child.run_state = RunState::Elsewhere;
    let core = &mut application.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "pi".into(),
        name: "Synthetic Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: String::new(),
        settings: Default::default(),
    }];
    let mut parent = Session::default();
    parent.install_execution(
        ActiveState::Pi(Box::new(pi)),
        execution::SessionExecution::native(
            core.resolve_runtime_address("pi")
                .configured_instance()
                .unwrap()
                .clone(),
        ),
    );
    core.parked.push(parent);
    core.session.set_history(child);
    let later = Instant::now() + Duration::from_secs(60);
    core.session.source = Some(SourceWatch {
        ..SourceWatch::new(child_id.clone(), later)
    });
    drain_owners_until(core, |core| {
        let parent = core
            .parked
            .iter()
            .find(|s| s.conversation_id() == Some("pi:parent"))
            .unwrap();
        parent.active_state.live().is_some_and(|live| {
            live.background_tasks().is_ok_and(|tasks| tasks.live)
                && !live.has_pending_metadata()
                && live.can_stop_child(&child_id)
                && live.can_stop_child(&sibling_id)
        })
    });
    core.try_follow_source().unwrap();
    let view = core.current_snapshot().unwrap();
    assert_eq!(view.run_state, RunState::Running);
    assert!(view.actions.can_cancel);
    assert!(!view.actions.can_send);
    assert_eq!(
        view.actions.input_access,
        crate::conversation::InputAccess::ReadOnly
    );
    let response = application
        .execute_command(
            crate::Command::Cancel {
                runtime_id: "pi".into(),
                conversation_id: child_id.clone(),
            },
            false,
            &crate::ClientViewId("synthetic".into()),
        )
        .unwrap();
    let crate::Response::Cancel(result) = response else {
        panic!("wrong response")
    };
    assert!(result.snapshot.is_some());
    drain_owners_until(&mut application.runtime, |core| {
        let parent = core
            .parked
            .iter()
            .find(|s| s.conversation_id() == Some("pi:parent"))
            .unwrap();
        parent.active_state.live().is_some_and(|live| {
            !live.has_pending_metadata()
                && !live.can_stop_child(&child_id)
                && live.work().is_ok_and(|work| {
                    work.iter().any(|work| {
                        work.conversation_id.as_deref() == Some(child_id.as_str())
                            && work.state == velune_agent_runtime::work::BackgroundState::Stopping
                    })
                })
        })
    });
    let view = application.runtime.current_snapshot().unwrap();
    assert_eq!(view.run_state, RunState::Stopping);
    assert!(!view.actions.can_cancel);
    assert_eq!(
        std::fs::read_to_string(root.join("stopped")).unwrap(),
        root.join("child.jsonl").to_string_lossy()
    );
    let parent = application
        .runtime
        .parked
        .iter()
        .find(|s| s.conversation_id() == Some("pi:parent"))
        .unwrap();
    assert!(!parent.cancel_requested);
    assert!(
        parent
            .work()
            .unwrap()
            .iter()
            .any(|work| work.conversation_id.as_deref() == Some(&sibling_id))
    );
    assert!(
        parent
            .work()
            .unwrap()
            .iter()
            .any(|work| work.conversation_id.is_none())
    );
    let error = application.execute_command(
        crate::Command::Cancel {
            runtime_id: "pi".into(),
            conversation_id: child_id,
        },
        false,
        &crate::ClientViewId("synthetic".into()),
    );
    assert!(
        error.is_err(),
        "already stopping child cannot be stopped twice"
    );
    let calls = std::fs::read_to_string(root.join("calls")).unwrap();
    assert_eq!(
        calls
            .lines()
            .filter(|line| *line == "operation:stop_child")
            .count(),
        1
    );
    assert!(
        !calls
            .lines()
            .any(|line| matches!(line, "abort" | "switch_session" | "new_session"))
    );
    std::fs::write(root.join("unknown"), "unknown").unwrap();
    let parent = &mut application.runtime.parked[0];
    let ActiveState::Pi(pi) = &mut parent.active_state else {
        unreachable!()
    };
    let config = pi.config().clone();
    let parent_summary = pi.snapshot().unwrap().conversation.clone();
    pi.shutdown().unwrap();
    pi.start(
        pi::Client::spawn(config).unwrap(),
        PiProjection::new(parent_summary),
    );
    if let ActiveState::History(view) = &mut application.runtime.session.active_state {
        view.run_state = RunState::Elsewhere;
    }
    drain_owners_until(&mut application.runtime, |core| {
        let parent = &core.parked[0];
        parent.active_state.live().is_some_and(|live| {
            let Ok(tasks) = live.background_tasks() else {
                return false;
            };
            !tasks.live
                && tasks.issue.is_none()
                && tasks.tasks.iter().any(|task| task.id == "shell")
                && live
                    .work()
                    .is_ok_and(|work| work.iter().all(|work| work.conversation_id.is_none()))
                && !live.can_stop_child(&view.conversation.id)
        })
    });
    application.runtime.try_follow_source().unwrap();
    let view = application.runtime.current_snapshot().unwrap();
    assert_eq!(view.run_state, RunState::Elsewhere);
    assert!(!view.actions.can_cancel);
    let external_parent = application.runtime.parked.remove(0);
    let child_id = view.conversation.id;
    assert!(
        application
            .execute_command(
                crate::Command::Cancel {
                    runtime_id: "pi".into(),
                    conversation_id: child_id
                },
                false,
                &crate::ClientViewId("synthetic".into())
            )
            .is_err()
    );
    application.runtime.parked.push(external_parent);
    application.runtime.parked[0]
        .active_state
        .live_mut()
        .unwrap()
        .shutdown()
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cohub_history_missing_details_is_read_again_until_complete() {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-cohub-details-test-{:x}",
        u64::from_le_bytes(nonce)
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "cohub-1".into(),
        name: "Cohub".into(),
        type_id: RuntimeKind::Cohub,
        gateway_id: String::new(),
        settings: serde_json::from_value(json!({
            "binary": "/synthetic/cohub",
            "nodeBinary": "/synthetic/node",
        }))
        .unwrap(),
    }];
    let summary = crate::conversation::ConversationSummary {
        initiator: None,
        native_read_state: None,
        id: "cohub-1:sp-1/sess".into(),
        runtime_id: "cohub-1".into(),
        title: crate::conversation::ConversationTitle::Native("Long".into()),
        cwd: None,
        created_at_unix_ms: None,
        updated_at_unix_ms: None,
        native_activity: None,
        content_version: None,
        can_rename: true,
        can_delete: false,
        parent_conversation_id: None,
        fork_parent_id: None,
    };
    let snapshot = PiProjection::new(summary).snapshot.unwrap();
    let read = |details_pending| crate::local::browsing::HistorySnapshot {
        snapshot: Box::new(snapshot.clone()),
        retention: Default::default(),
        read_state_receipt: None,
        details_pending,
        legacy_codex: false,
        cohub_resume: None,
        source_revision: None,
    };
    let overdue = |core: &mut CoreRuntime| {
        let watch = core.session.source.as_mut().unwrap();
        watch.next_check = Instant::now() - Duration::from_secs(1);
        watch.refresh_due = Instant::now() - Duration::from_secs(1);
    };

    core.present_history(read(true), None);
    core.follow_source();
    assert!(core.take_source_refresh().is_none());
    assert!(core.session.source.as_ref().unwrap().refresh_requested);
    overdue(core);
    let (id, _, generation) = core.take_source_refresh().expect("reread is due");
    assert_eq!(id, "cohub-1:sp-1/sess");

    core.fail_source_refresh(generation);
    core.session.source.as_mut().unwrap().refresh_requested = false;
    let watch = core.session.source.take();
    core.present_history(read(false), None);
    core.session.source = watch;
    overdue(core);
    core.follow_source();
    assert!(core.take_source_refresh().is_none());

    core.present_history(read(true), None);
    core.session.cohub_details_pending =
        Some(Instant::now() - COHUB_DETAILS_PATIENCE - Duration::from_secs(1));
    core.follow_source();
    overdue(core);
    assert!(core.take_source_refresh().is_none());
    app.close().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn cohub_projects_present_history_and_liveness_scan_drive_running_activity() {
    use velune_agent_runtime::{
        creation::{DataRetention, Retained},
        projects::{NativeProject, NativeProjectKind, ProjectListing},
    };
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).unwrap();
    let root = std::env::temp_dir().join(format!(
        "velune-cohub-liveness-test-{:x}",
        u64::from_le_bytes(nonce)
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut app = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let core = &mut app.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "cohub-1".into(),
        name: "Cohub".into(),
        type_id: RuntimeKind::Cohub,
        gateway_id: String::new(),
        settings: serde_json::from_value(json!({
            "binary": "/synthetic/cohub",
            "nodeBinary": "/synthetic/node",
        }))
        .unwrap(),
    }];
    let source = core.runtime_source_key(&core.runtime_instances[0]).unwrap();
    let running_id = "cohub-1:sp-1/sess-run".to_owned();
    let listing = Retained::from_parts(
        ProjectListing {
            cohub_account: None,
            default_project_id: Some("sp-1".into()),
            projects: vec![NativeProject {
                id: "sp-1".into(),
                name: "Home".into(),
                roots: Vec::new(),
                kind: NativeProjectKind::CohubSpace {
                    slug: Some("home".into()),
                    is_default: true,
                    runtime: None,
                },
            }],
            assignments: BTreeMap::from([(running_id.clone(), "sp-1".into())]),
            conversations: vec![],
            active_conversation_ids: vec![running_id.clone()],
        },
        DataRetention::default(),
    );
    core.store_native_projects(source, listing, false).unwrap();

    let active = core.conversation_activity(0).sessions;
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].conversation_id, running_id);
    assert_eq!(active[0].run_state, RunState::Running);

    let opened = crate::conversation::ConversationSnapshot {
        revision: 1,
        conversation: crate::conversation::ConversationSummary {
            initiator: None,
            native_read_state: None,
            id: running_id.clone(),
            runtime_id: "cohub-1".into(),
            title: crate::conversation::ConversationTitle::Native("Running".into()),
            cwd: None,
            created_at_unix_ms: None,
            updated_at_unix_ms: None,
            native_activity: None,
            content_version: None,
            can_rename: true,
            can_delete: false,
            parent_conversation_id: None,
            fork_parent_id: None,
        },
        context_runtime_id: "cohub-1".into(),
        resource_id: Some("sp-1/sess-run".into()),
        model_record_key: None,
        run_state: RunState::Running,
        messages: Vec::new(),
        work_notification_ids: Vec::new(),
        retained_reply_ids: Vec::new(),
        executions: Default::default(),
        transcript_turns: Vec::new(),
        transcript_items: Vec::new(),
        transcript_outline: Vec::new(),
        transcript_message_identities: Vec::new(),
        message_identity_confirmations: Vec::new(),
        pending_interactions: Vec::new(),
        actions: crate::conversation::ConversationActions {
            input_access: Default::default(),
            can_send: true,
            can_cancel: true,
            can_switch: true,
        },
        follow_up: Default::default(),
        sub_agents: Vec::new(),
        collaborators: Vec::new(),
    };
    for parked in [false, true] {
        core.present_history(opened.clone(), None);
        for _ in 0..3 {
            core.follow_source();
        }
        let (_, _, in_flight) = core.take_source_refresh().expect("running refresh is due");
        if parked {
            core.focus_new();
        }
        assert!(core.finish_cohub_liveness_scan(vec![("cohub-1".into(), Ok(Vec::new()))]));
        if parked {
            assert!(core.focus_existing(&running_id));
        }
        core.fail_source_refresh(in_flight);
        for _ in 0..3 {
            core.follow_source();
        }
        let (id, runtime, finished) = core.take_source_refresh().expect("final refresh is due");
        assert_eq!(
            (id.as_str(), runtime.as_str()),
            (running_id.as_str(), "cohub-1")
        );
        assert_ne!(finished, in_flight);
        assert_eq!(core.current_snapshot().unwrap().run_state, RunState::Idle);
        assert!(core.conversation_activity(0).sessions.is_empty());
        assert!(
            core.finish_cohub_liveness_scan(vec![("cohub-1".into(), Ok(vec![running_id.clone()]))])
        );
        let restarted = core.current_snapshot().unwrap();
        assert_eq!(restarted.run_state, RunState::Running);
        assert!(
            restarted.actions.can_cancel
                && restarted.follow_up.can_queue
                && restarted.follow_up.can_steer
        );
    }

    drop(app);
    std::fs::remove_dir_all(root).unwrap();
}

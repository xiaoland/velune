use super::*;
use crate::local::session::Session;
use velune_test_support::TempRoot;

fn drain_activity_owners(core: &mut CoreRuntime, ready: impl Fn(&CoreRuntime) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        core.for_each_session(CoreRuntime::drain_runtime).unwrap();
        if ready(core) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "Pi owners did not publish the expected child work"
        );
        std::thread::yield_now();
    }
}

fn summary(
    root: &Path,
    id: String,
    parent_conversation_id: Option<String>,
) -> crate::conversation::ConversationSummary {
    crate::conversation::ConversationSummary {
        id,
        runtime_id: "pi".into(),
        title: crate::conversation::ConversationTitle::Untitled,
        cwd: Some(root.to_string_lossy().into_owned()),
        updated_at_unix_ms: None,
        created_at_unix_ms: None,
        parent_conversation_id,
        fork_parent_id: None,
        initiator: None,
        native_read_state: None,
        native_activity: None,
        content_version: None,
        can_rename: false,
        can_delete: false,
    }
}

fn history_session(snapshot: crate::conversation::ConversationSnapshot) -> Session {
    let mut session = Session::default();
    session.set_history(snapshot);
    session
}

fn running_snapshot(
    mut snapshot: crate::conversation::ConversationSnapshot,
) -> crate::conversation::ConversationSnapshot {
    snapshot.run_state = RunState::Running;
    snapshot.actions.can_send = false;
    snapshot.actions.can_cancel = true;
    snapshot.executions.records = vec![velune_conversation::ExecutionRecord {
        id: "execution".into(),
        kind: velune_conversation::ExecutionKind::UserTurn,
        message_ids: vec![],
        outcome: None,
        membership: Default::default(),
        replay_through: None,
        runs: vec![],
    }];
    snapshot.executions.current = Some(velune_conversation::Activity {
        id: "activity".into(),
        execution_id: "execution".into(),
        ended: false,
    });
    snapshot
}

fn attention_question(id: &str) -> crate::conversation::RuntimeInteraction {
    crate::conversation::RuntimeInteraction {
        id: id.into(),
        tool_id: None,
        source: None,
        kind: crate::conversation::InteractionKind::AsyncUserInput {
            questions: vec![crate::conversation::InteractionQuestion {
                id: "question".into(),
                text: "Question".into(),
                options: vec![],
                secret: false,
                default_text: None,
                multiline: false,
                allow_other: true,
                multiple: false,
            }],
            delivery: crate::conversation::AsyncQuestionDelivery::NativeReply,
        },
    }
}

fn work_has_child(core: &CoreRuntime, child_id: &str) -> bool {
    std::iter::once(&core.session)
        .chain(&core.parked)
        .any(|session| {
            session.work().is_ok_and(|work| {
                work.iter()
                    .any(|task| task.conversation_id.as_deref() == Some(child_id))
            })
        })
}

fn shutdown_pi_parent(core: &mut CoreRuntime, parent_id: &str) {
    for session in std::iter::once(&mut core.session).chain(&mut core.parked) {
        if session.conversation_id() == Some(parent_id)
            && let Some(live) = session.active_state.live_mut()
        {
            live.shutdown().unwrap();
        }
    }
}

#[test]
fn child_task_and_child_session_merge_independent_of_session_order() {
    for child_turn_running in [false, true] {
        for parent_active in [true, false] {
            let home = TempRoot::new("activity-merge-order");
            let root = home.to_path_buf();
            let helper = root.join("rpc.py");
            fs::write(&helper, r#"
import json,pathlib,sys
root=pathlib.Path(__file__).parent
for line in sys.stdin:
 r=json.loads(line); kind=r['type']; data={}
 if kind=='get_commands': data={'commands':[{'name':'velune-background-work'}]}
 elif kind=='prompt':
  frame={'version':1,'kind':'snapshot','tasks':[],'children':[{'sessionFile':str(root/'child.jsonl'),'state':'running','canStop':True}]}
  print(json.dumps({'type':'extension_ui_request','method':'setStatus','statusKey':'velune.background-work-v1','statusText':json.dumps(frame)}),flush=True)
  data={'disposition':'handled'}
 print(json.dumps({'type':'response','id':r['id'],'command':kind,'success':True,'data':data}),flush=True)
"#).unwrap();
            let mut application = crate::Application::open(crate::Options {
                home_directory: root.join("app"),
                resources_directory: root.clone(),
            })
            .unwrap();
            let parent_id = "pi:parent".to_string();
            let child_id = format!("pi:{}", root.join("child.jsonl").display());
            let config: PiConfig = serde_json::from_value(json!({
                "execution":{"kind":"local"},"os_home":root,
                "binary":"/usr/bin/python3","node_binary":"/usr/bin/python3","rpc_entry":helper,
            }))
            .unwrap();
            let client = pi::Client::spawn(config.clone()).unwrap();
            let mut pi = pi::PiSession::new(config);
            pi.start(
                client,
                PiProjection::new(summary(&root, parent_id.clone(), None)),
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
            let mut child_snapshot = PiProjection::new(summary(&root, child_id.clone(), None))
                .snapshot
                .unwrap();
            if child_turn_running {
                child_snapshot = running_snapshot(child_snapshot);
            }
            let child = history_session(child_snapshot);
            if parent_active {
                core.session = parent;
                core.parked.push(child);
            } else {
                core.session = child;
                core.parked.push(parent);
            }
            drain_activity_owners(core, |core| work_has_child(core, &child_id));
            let facts = core.observed_activity_facts();
            let child_fact = facts
                .iter()
                .find(|fact| fact.conversation_id == child_id)
                .cloned();
            shutdown_pi_parent(core, &parent_id);
            let child_fact = child_fact.unwrap_or_else(|| {
                panic!(
                    "child fact missing: child_turn_running={child_turn_running}, parent_active={parent_active}, facts={facts:?}"
                )
            });
            assert_eq!(
                child_fact.parent_conversation_id.as_deref(),
                Some(parent_id.as_str()),
                "child_turn_running={child_turn_running}, parent_active={parent_active}"
            );
            assert!(
                child_fact.running,
                "child_turn_running={child_turn_running}, parent_active={parent_active}"
            );
            assert_eq!(
                child_fact.blocks_idle_submission, child_turn_running,
                "child_turn_running={child_turn_running}, parent_active={parent_active}: background ownership must not revoke the child's own input block"
            );
            if child_turn_running {
                assert!(
                    child_fact.stop_target.is_some(),
                    "the child's own stop target must survive task merging"
                );
            }
        }
    }
}

#[test]
fn descendant_activity_reaches_every_ancestor_once() {
    let home = TempRoot::new("activity-merge-ancestors");
    let root_path = home.to_path_buf();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root_path.join("app"),
        resources_directory: root_path.clone(),
    })
    .unwrap();
    let root_id = "pi:root".to_string();
    let child_id = "pi:child".to_string();
    let grandchild_id = "pi:grandchild".to_string();
    let snapshot = |id: String, parent| {
        PiProjection::new(summary(&root_path, id, parent))
            .snapshot
            .unwrap()
    };
    let core = &mut application.runtime;
    core.session = history_session(snapshot(root_id.clone(), None));
    core.parked.push(history_session(snapshot(
        child_id.clone(),
        Some(root_id.clone()),
    )));
    let mut grandchild = running_snapshot(snapshot(grandchild_id.clone(), Some(child_id.clone())));
    grandchild.pending_interactions = vec![attention_question("grandchild-question")];
    core.parked.push(history_session(grandchild));

    let facts = core.observed_activity_facts();
    let fact = |id: &str| {
        facts
            .iter()
            .find(|fact| fact.conversation_id == id)
            .unwrap_or_else(|| panic!("missing activity fact for {id}: {facts:?}"))
    };
    assert!(fact(&grandchild_id).own_running);
    let child = fact(&child_id);
    assert!(child.running && child.background_running);
    assert!(!child.own_running && child.subagents_running);
    assert!(child.needs_attention);
    assert_eq!(child.attention_count, 1);
    let root = fact(&root_id);
    assert!(
        root.running && root.background_running,
        "grandchild running must reach the root: {root:?}"
    );
    assert!(!root.own_running && root.subagents_running);
    assert!(
        root.needs_attention,
        "grandchild attention must reach the root: {root:?}"
    );
    assert_eq!(
        root.attention_count, 1,
        "the same descendant question must be counted once at the root"
    );
}

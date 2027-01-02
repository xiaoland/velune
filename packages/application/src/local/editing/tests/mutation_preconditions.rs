use super::*;

#[test]
fn pi_edit_command_prepares_diagnostics_and_rechecks_storage_before_branch() {
    pi_message_mutation_preconditions(false);
}

#[test]
fn pi_delete_command_prepares_diagnostics_and_rechecks_storage_before_branch() {
    pi_message_mutation_preconditions(true);
}

fn pi_message_mutation_preconditions(test_deletion: bool) {
    for (mode, linked, deletion) in [
        ("wrong-token", false, None),
        ("missing-frame", false, None),
        ("wrong-identity", false, None),
        ("unchanged", false, None),
        ("compaction", false, None),
        ("user", false, None),
        ("stable", false, None),
        ("unchanged", true, None),
        ("user", true, None),
        ("stable", true, None),
        ("sync-failure", false, None),
        ("sync-failure", true, None),
        ("unchanged", false, Some(false)),
        ("unchanged", false, Some(true)),
        ("unchanged", true, Some(false)),
        ("unchanged", true, Some(true)),
        ("user", false, Some(false)),
        ("stable", true, Some(true)),
    ] {
        if deletion.is_some() != test_deletion {
            continue;
        }

        let (mut application, root, addressed) = prepare_mutation(mode, linked, deletion);
        let core = &mut application.runtime;
        let user_id = if linked {
            super::super::super::continuation::display_id(1, "pi:synthetic:user:0")
        } else {
            "pi:synthetic:user:0".into()
        };
        let view = core.current_snapshot().unwrap();
        assert_pi_mutation_plan(core, &view, &user_id, deletion);
        let recorded = view
            .transcript_turns
            .iter()
            .find(|turn| turn.user_message_id == user_id)
            .and_then(|turn| turn.settings.clone())
            .unwrap();
        let native_model = crate::ModelSelection::Native {
            provider_id: Some("synthetic".into()),
            model_id: "alpha".into(),
        };
        assert_eq!(recorded.model_selection.as_ref(), Some(&native_model));
        let next =
            velune_application_api::resolve_next_turn(velune_application_api::NextTurnInput {
                runtime_id: "pi".into(),
                runtime_type: None,
                providers: Vec::new(),
                catalog: Some(velune_application_api::RuntimeModelCatalog::from_models(
                    vec![
                        velune_application_api::RuntimeModel {
                            managed_unavailable: None,
                            selection: native_model.clone(),
                            name: "Synthetic Alpha".into(),
                            provider_model_id: None,
                            reasoning_efforts: Some(Vec::new()),
                            is_default: false,
                        },
                        velune_application_api::RuntimeModel {
                            managed_unavailable: None,
                            selection: crate::ModelSelection::Native {
                                provider_id: Some("other".into()),
                                model_id: "alpha".into(),
                            },
                            name: "Other Alpha".into(),
                            provider_model_id: None,
                            reasoning_efforts: Some(Vec::new()),
                            is_default: false,
                        },
                    ],
                )),
                known_efforts: None,
                permission_options: None,
                turn_settings: vec![recorded.clone()],
                conversation_runtime_id: Some("pi".into()),
                same_account_model_keys: Vec::new(),
                model_record_key: None,
                kept: Some(velune_application_api::TurnChoice {
                    model: recorded.model_selection,
                    ..Default::default()
                }),
                runtime_choices: None,
                agent_permission: None,
                new_conversation: Default::default(),
                routes: Vec::new(),
            });
        assert!(
            !next.chosen_model_unavailable,
            "a known provider-qualified edit model must stay available"
        );
        assert_eq!(next.model, Some(native_model));
        let revision = core.edit_revision(&view).unwrap();
        let result = if let Some(truncate) = deletion {
            core.begin_execution_command(
                super::super::super::execution_workers::ExecutionCommandKind::Delete,
            )
            .unwrap();
            let admitted = core
                .serve_live_control(Focus::Conversation(addressed.clone()), |core| {
                    core.delete_user_message("pi", &addressed, &user_id, truncate, &revision)
                });
            let ticket = core.finish_execution_command();
            if let Some(ticket) = ticket {
                admitted.unwrap();
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
                loop {
                    core.drain_runtime().unwrap();
                    if let Some(result) = core.drain_execution_results().remove(&ticket) {
                        break result.and_then(|_| core.snapshot_result());
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "Pi delete business receipt did not settle"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            } else {
                admitted
            }
        } else {
            core.edit_message_for_test(
                "pi",
                &addressed,
                &user_id,
                EditPlacement::InPlace,
                None,
                Some(&revision),
                None,
                crate::ComposedTurn {
                    ignore_daily_limit: false,
                    text: "replacement".into(),
                    attachments: vec![],
                    effort: None,
                    permission_mode: None,
                },
                None,
            )
        };
        if matches!(mode, "wrong-token" | "missing-frame" | "wrong-identity") {
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains(match mode {
                    "wrong-token" | "missing-frame" => "缺少同源快照",
                    "wrong-identity" => "消息身份不属于同一快照",
                    _ => unreachable!(),
                }),
                "{mode}: {error}"
            );
            assert!(
                !root.join("control.log").exists(),
                "invalid snapshot authorized branch or send"
            );
        } else if matches!(mode, "unchanged" | "compaction")
            || (mode == "stable" && deletion.is_none())
        {
            assert!(
                result.is_ok(),
                "unchanged history edit failed (linked={linked}, deletion={deletion:?}): {:?}",
                result.err()
            );
            if let Some(truncate) = deletion {
                assert_eq!(
                    std::fs::read_to_string(root.join("control.log")).unwrap(),
                    "delete\n"
                );
                let fresh = core.current_snapshot().unwrap();
                assert_eq!(fresh.conversation.id, addressed);
                assert!(!fresh.messages.iter().any(|m| m.id == user_id));
                assert_eq!(
                    fresh
                        .messages
                        .iter()
                        .filter(|m| m.role == MessageRole::Assistant)
                        .count(),
                    usize::from(linked) + if truncate { 1 } else { 3 }
                );
                assert!(root.join("conversation-edits").exists());
            } else {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
                loop {
                    let pending = core.current_snapshot().unwrap();
                    if pending.run_state == RunState::Running {
                        assert!(
                            pending.messages.iter().all(|message| {
                                message.id != user_id
                                    && !message.id.contains("future-user")
                                    && !message.id.contains("future-reply")
                            }),
                            "every intermediate Running snapshot must exclude abandoned native messages"
                        );
                    }
                    assert!(pending.transcript_turns.iter().all(|turn| {
                        turn.user_message_id != user_id
                            && !turn.user_message_id.contains("future-user")
                    }));
                    if pending.messages.iter().any(|message| {
                        message.role == MessageRole::User && message_text(message) == "replacement"
                    }) {
                        break;
                    }
                    assert!(
                        std::time::Instant::now() < deadline,
                        "the runtime did not accept the replacement prompt"
                    );
                    core.drain_runtime().unwrap();
                    std::thread::yield_now();
                }
                assert_eq!(
                    std::fs::read_to_string(root.join("control.log")).unwrap(),
                    "branch\nsend\n"
                );
                let fresh = core.current_snapshot().unwrap();
                assert_eq!(fresh.conversation.id, addressed);
                assert_eq!(fresh.run_state, RunState::Running);
                let native = fresh
                    .messages
                    .iter()
                    .filter(|message| {
                        matches!(message.role, MessageRole::User | MessageRole::Assistant)
                    })
                    .map(message_text)
                    .collect::<Vec<_>>();
                let mut expected = if linked {
                    vec!["sealed prompt", "sealed reply"]
                } else {
                    Vec::new()
                };
                expected.extend(["retained prompt", "retained reply", "replacement"]);
                assert_eq!(
                    native, expected,
                    "the accepted running projection must replace the selected message and its future"
                );
                assert!(fresh.transcript_turns.iter().all(|turn| {
                    turn.user_message_id != user_id && !turn.user_message_id.contains("future-user")
                }));
                assert!(
                    core.native_snapshot()
                        .unwrap()
                        .messages
                        .iter()
                        .any(|message| message.id.starts_with("pi-diagnostic-"))
                );
            }
        } else if mode == "sync-failure" {
            assert!(
                root.join("snapshot-sync-failure").exists(),
                "failure must hit the atomic projection snapshot, not legacy get_messages"
            );
            assert!(result.unwrap_err().to_string().contains("尚未发送替换内容"));
            assert_eq!(
                std::fs::read_to_string(root.join("control.log")).unwrap(),
                "branch\n"
            );
            assert!(matches!(core.session.active_state, ActiveState::Empty));
            assert!(
                core.current_snapshot().is_none(),
                "failed synchronization must discard the unverified live projection"
            );
        } else {
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("会话已在编辑期间改变"),
                "{mode} (linked={linked}, deletion={deletion:?}): {error}"
            );
            assert!(
                !root.join("control.log").exists(),
                "changed history was branched or sent"
            );
        }
        let closed = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            application.runtime.drain_sessions().unwrap();
            match application.close_stopping_work() {
                Ok(()) => break,
                Err(crate::Error::Busy(_)) if std::time::Instant::now() < closed => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(error) => panic!(
                    "{mode} cleanup (linked={linked}, deletion={deletion:?}) failed: {error}"
                ),
            }
        }
        drop(application);
        std::fs::remove_dir_all(root).unwrap();
    }
}

fn assert_pi_mutation_plan(
    core: &CoreRuntime,
    view: &ConversationSnapshot,
    user_id: &str,
    deletion: Option<bool>,
) {
    let editable = view
        .follow_up
        .editable
        .iter()
        .find(|choice| choice.message_id == user_id)
        .unwrap();
    assert!(editable.in_place);
    assert_eq!(
        core.mcp_editing_runtime(view, user_id, EditPlacement::InPlace)
            .unwrap(),
        "pi"
    );
    if let Some(truncate) = deletion {
        assert!(if truncate {
            editable.delete_following
        } else {
            editable.delete_only
        });
    }
}

fn synthetic_pi_history(mode: &str, root: &Path) -> serde_json::Value {
    let mut history = json!({"cwd":root,"messages":[
        {"id":"pi:synthetic:prefix-user:0","role":"user","content":"retained prompt"},
        {"id":"pi:synthetic:prefix-reply:0","role":"assistant","content":"retained reply","stopReason":"stop"},
        {"id":"pi:synthetic:user:0","role":"user","content":"original"},
        {"id":"pi:synthetic:reply:0","role":"assistant","provider":"synthetic","model":"alpha","content":"stable reply","stopReason":"stop"},
        {"id":"pi:synthetic:future-user:0","role":"user","content":"discarded future prompt"},
        {"id":"pi:synthetic:future-reply:0","role":"assistant","content":"discarded future reply","stopReason":"stop"}
    ]});
    if mode == "compaction" {
        history["messages"].as_array_mut().unwrap().insert(
            2,
            json!({"id":"pi:synthetic:compact:0","role":"compactionSummary","summary":"retained context"}),
        );
    }
    if mode == "fallback" {
        history["messages"].as_array_mut().unwrap().drain(..2);
        history["messages"][0].as_object_mut().unwrap().remove("id");
    }
    if mode.starts_with("resend") {
        history["messages"] = json!([
            history["messages"][0].clone(),
            history["messages"][1].clone(),
            history["messages"][2].clone(),
            {"id":"pi:synthetic:retry:0","role":"assistant","content":[],"stopReason":"error","errorMessage":"first failed attempt"},
            {"id":"pi:synthetic:failure:0","role":"assistant","content":[],"stopReason":"error","errorMessage":"final failure"}
        ]);
        if mode == "resend-first" {
            history["messages"].as_array_mut().unwrap().drain(..2);
        }
    }
    history
}

pub(super) fn prepare_mutation(
    mode: &str,
    linked: bool,
    deletion: Option<bool>,
) -> (crate::Application, std::path::PathBuf, String) {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!(
        "velune-pi-edit-command-{}",
        crate::new_record_key()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let mut application = crate::Application::open(crate::Options {
        home_directory: root.clone(),
        resources_directory: root.clone(),
    })
    .unwrap();
    let cli = root.join("pi");
    std::fs::write(&cli, "#!/bin/sh\nprintf '1.4.0\\n'\n").unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
    let node = root.join("node");
    std::fs::write(&node, r#"#!/usr/bin/python3
import json,os,pathlib,sys
if '--input-type=module' in sys.argv: print(json.dumps({'binary':str(pathlib.Path(__file__).with_name('pi'))}))
elif '--version' in sys.argv: print('1.4.0')
else: os.execv('/usr/bin/python3',['/usr/bin/python3']+sys.argv[1:])
"#).unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
    let session_path = root.join("session.jsonl");
    std::fs::write(&session_path, "synthetic membership marker").unwrap();
    let sealed_path = root.join("sealed.jsonl");
    std::fs::write(&sealed_path, "synthetic sealed membership marker").unwrap();
    std::fs::write(root.join("sealed-history.json"), json!({"cwd":root,"messages":[
                {"id":"pi:sealed:user:0","role":"user","content":"sealed prompt"},
                {"id":"pi:sealed:reply:0","role":"assistant","content":"sealed reply","stopReason":"stop"}
            ]}).to_string()).unwrap();
    let history = synthetic_pi_history(mode, &root);
    std::fs::write(root.join("history.json"), history.to_string()).unwrap();
    std::fs::write(root.join("mode"), mode).unwrap();
    std::fs::write(root.join("pi_sessions.mjs"), r#"
import json,pathlib,sys
root=pathlib.Path(__file__).parent
if '--inspect-session' in sys.argv:
    source=sys.argv[sys.argv.index('--inspect-session')+1]
    source_history='sealed-history.json' if source==str(root/'sealed.jsonl') else 'history.json'
    if source==str(root/'replacement.jsonl'): source_history='replacement-history.json'
    history=json.loads(root.joinpath(source_history).read_text())
    if '--with-summary' in sys.argv:
        history['summary']={'path':source,'cwd':str(root),'name':'Synthetic'}
    print(json.dumps(history))
elif '--export-context' in sys.argv:
    print(json.dumps({'messages':[]}))
elif '--delete-message' in sys.argv:
    request=json.load(sys.stdin)
    history=json.loads(root.joinpath('history.json').read_text())
    boundary=next(i for i,m in enumerate(history['messages']) if m['id']==request['messageId'])
    history['messages']=history['messages'][:boundary] if request['truncate'] else [m for i,m in enumerate(history['messages']) if i!=boundary]
    history['retainedReplyIds']=[m['id'] for m in history['messages'] if m['role']=='assistant']
    root.joinpath('history.json').write_text(json.dumps(history))
    root.joinpath('control.log').write_text('delete\n')
    print(json.dumps({'ok':True}))
else:
    json.load(sys.stdin)
    files=[{'path':str(root/name),'sessionId':identity,'size':'1','mtimeNs':'1','cwd':str(root)} for name,identity in [('session.jsonl','synthetic'),('sealed.jsonl','sealed')]]
    if (root/'replacement.jsonl').exists():
        files.append({'path':str(root/'replacement.jsonl'),'sessionId':'replacement','size':'1','mtimeNs':'1','cwd':str(root)})
    print(json.dumps({'contractVersion':3,'files':files,'sessions':[{'path':f['path'],'cwd':str(root),'name':'Synthetic'} for f in files]}))
"#).unwrap();
    std::fs::write(root.join("pi_rpc.mjs"), r#"
import json,pathlib,sys
root=pathlib.Path(__file__).parent
if '--validate' in sys.argv: sys.exit(0)
mode=(root/'mode').read_text()
session_file=root/'session.jsonl'
history_file=root/'history.json'
if mode=='fallback' and '--session' not in sys.argv:
    session_file=root/'replacement.jsonl'
    session_file.write_text('replacement membership marker')
    history_file=root/'replacement-history.json'
    history_file.write_text(json.dumps({'cwd':str(root),'messages':[]}))
history=json.loads(history_file.read_text())
if mode in ('user','stable'):
    history['messages'][2 if mode=='user' else 3]['content']='external change'
    history_file.write_text(json.dumps(history))
def emit(value): print(json.dumps(value),flush=True)
def status(key,value): emit({'type':'extension_ui_request','method':'setStatus','statusKey':key,'statusText':json.dumps(value)})
emit({'type':'extension_error','extensionPath':'synthetic.ts','event':'session_start','error':'synthetic startup diagnostic'})
for line in sys.stdin:
    request=json.loads(line); kind=request['type']; data={}
    if kind=='prompt':
        text=request.get('message','')
        if text.startswith('/velune-projection-sync '):
            token=text.split(' ',1)[1]
            assert token==request['id']
            if mode=='sync-failure' and (root/'control.log').exists():
                (root/'snapshot-sync-failure').write_text(token)
                emit({'type':'response','id':request['id'],'command':kind,'success':False,'error':'synthetic post-rewind snapshot failure'})
                continue
            messages=history['messages']
            frame={'requestId':token,'snapshotVersion':1,'messages':messages,
                   'messageIds':[m['id'] for m in messages],'identityConfirmations':[],
                   'sessionFile':str(session_file),'name':'Synthetic','cwd':history['cwd']}
            if mode=='wrong-token': frame['requestId']='stale-'+token
            if mode=='wrong-identity': frame['messageIds'][0]='foreign-user'
            if mode!='missing-frame': status('velune.session-metadata',frame)
            data={'disposition':'handled'}
        elif text.startswith('/velune-background-work '):
            status('velune.background-work-v1',{'version':1,'kind':'unsupported','supported':False,'tasks':[]})
            data={'disposition':'handled'}
        elif text.startswith('/velune-rewind '):
            with (root/'control.log').open('a') as f: f.write('branch\n')
            boundary=next(i for i,m in enumerate(history['messages']) if m['id'].split(':')[-2]==text.split(' ',1)[1])
            history['messages']=history['messages'][:boundary]
            history_file.write_text(json.dumps(history))
            status('velune.rewind',{'entryId':text.split(' ',1)[1]})
            data={'disposition':'handled'}
        else:
            with (root/'control.log').open('a') as f: f.write('send\n')
            message={'id':'pi:synthetic:replacement:0','role':'user','content':text}
            history['messages'].append(message)
            history_file.write_text(json.dumps(history))
            emit({'type':'agent_start'})
            emit({'type':'message_start','message':message})
            emit({'type':'message_end','message':message})
            data={'requestId':'synthetic-request'}
            if mode.startswith('resend'):
                emit({'type':'response','id':request['id'],'command':kind,'success':True,'data':data})
                if (root/'success').exists():
                    answer={'id':'pi:synthetic:answer:0','role':'assistant','content':'answer','stopReason':'stop'}
                    history['messages'].append(answer)
                    history_file.write_text(json.dumps(history))
                    emit({'type':'message_start','message':answer})
                    emit({'type':'message_end','message':answer})
                    emit({'type':'agent_settled'})
                    continue
                for entry in ('retry','failure'):
                    failure={'id':'pi:synthetic:'+entry+':0','role':'assistant','content':[],'stopReason':'error','errorMessage':entry}
                    history['messages'].append(failure)
                    emit({'type':'message_start','message':failure})
                    emit({'type':'message_end','message':failure})
                    if entry=='retry':
                        emit({'type':'auto_retry_start','attempt':1,'maxAttempts':2,'errorMessage':'retry','delayMs':10})
                        emit({'type':'agent_start'})
                history_file.write_text(json.dumps(history))
                emit({'type':'auto_retry_end','success':False,'finalError':'failure'})
                emit({'type':'agent_settled'})
                continue

    elif kind=='get_state': data={'sessionFile':str(session_file),'sessionName':'Synthetic'}
    elif kind=='get_messages': data={'messages':history['messages']}
    emit({'type':'response','id':request['id'],'command':kind,'success':True,'data':data})
"#).unwrap();
    let core = &mut application.runtime;
    core.runtime_instances = vec![RuntimeInstance {
        enabled: true,
        id: "pi".into(),
        name: "Synthetic Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: String::new(),
        settings: serde_json::from_value(
            json!({"binary":cli,"nodeBinary":node,"agentDir":root,"sessionDir":root}),
        )
        .unwrap(),
    }];
    let id = format!("pi:{}", session_path.display());
    core.index_history(&core.runtime_instances[0].clone())
        .unwrap();
    let original = core.read_history("pi", &id).unwrap();
    core.session.active_state = ActiveState::History(Box::new(original));
    let addressed = if linked {
        let sealed = core
            .read_history("pi", &format!("pi:{}", sealed_path.display()))
            .unwrap();
        let link = crate::config::ConversationLink {
            id: "logical:synthetic".into(),
            segments: vec![
                crate::config::ConversationSegmentReference {
                    excluded_message_ids: Vec::new(),
                    message_origins: BTreeMap::new(),
                    runtime_instance_id: "pi".into(),
                    runtime_type_id: RuntimeKind::Pi,
                    native_conversation_id: format!("pi:{}", sealed_path.display()),
                    cwd: Some(root.to_string_lossy().into_owned()),
                    cutoff: Some(crate::config::ConversationCutoff {
                        message_count: sealed.messages.len() as u64,
                        prefix_digest: super::super::super::continuation::prefix_digest(
                            &sealed.messages,
                        )
                        .unwrap(),
                    }),
                    handoff: None,
                    imported: None,
                    deleted: false,
                },
                crate::config::ConversationSegmentReference {
                    excluded_message_ids: Vec::new(),
                    message_origins: BTreeMap::new(),
                    runtime_instance_id: "pi".into(),
                    runtime_type_id: RuntimeKind::Pi,
                    native_conversation_id: id.clone(),
                    cwd: Some(root.to_string_lossy().into_owned()),
                    cutoff: None,
                    handoff: None,
                    imported: None,
                    deleted: false,
                },
            ],
        };
        core.conversation_links = vec![link.clone()];
        core.repository
            .store_conversation_links(&core.conversation_links)
            .unwrap();
        let (tail, projection) = core.read_link(&link).unwrap();
        core.session.active_state = ActiveState::History(Box::new(tail));
        core.session.logical_projection = Some(projection);
        if mode == "unchanged" && deletion.is_none() {
            let choice = crate::config::RuntimeTurnChoice {
                runtime_id: "pi".into(),
                choice: crate::config::TurnChoice {
                    model: Some(crate::ModelSelection::Native {
                        provider_id: Some("choice-provider".into()),
                        model_id: "choice-model".into(),
                    }),
                    effort: Some("high".into()),
                    permission_mode: None,
                },
            };
            core.composer_choices.conversations = vec![crate::config::NextTurnIntent {
                conversation_id: link.id.clone(),
                runtime_id: Some("pi".into()),
                choices: vec![choice],
            }];
            let choices_before = core.composer_choices.clone();
            let history_path = root.join("history.json");
            let original_history = std::fs::read_to_string(&history_path).unwrap();
            let crate::local::conversation_history::ConversationRead::Load(request) =
                core.prepare_conversation_refresh("pi", &link.id).unwrap()
            else {
                panic!("linked explicit refresh must reload source history")
            };
            let mut changed: Value = serde_json::from_str(&original_history).unwrap();
            changed["messages"][3]["content"] = json!("externally refreshed linked reply");
            std::fs::write(&history_path, changed.to_string()).unwrap();
            let loaded = std::thread::spawn(move || request.load()).join().unwrap();
            core.finish_conversation_refresh(loaded).unwrap();
            let refreshed = core.current_snapshot().unwrap();
            assert_eq!(refreshed.conversation.id, link.id);
            assert!(refreshed.messages.iter().any(|message| {
                message.blocks.iter().any(|block| {
                    matches!(
                        block,
                        crate::conversation::MessageBlock::Text { text }
                            if text == "externally refreshed linked reply"
                    )
                })
            }));
            assert_eq!(
                core.session
                    .logical_projection
                    .as_ref()
                    .map(|projection| projection.link.id.as_str()),
                Some(link.id.as_str())
            );
            assert_eq!(core.composer_choices, choices_before);
            std::fs::write(&history_path, original_history).unwrap();
            let (restored, projection) = core.read_link(&link).unwrap();
            core.session.active_state = ActiveState::History(Box::new(restored));
            core.session.logical_projection = Some(projection);
        }
        link.id
    } else {
        id.clone()
    };
    (application, root, addressed)
}

#[test]
fn edit_admission_file_image_and_cold_base64_have_the_same_content() {
    use crate::conversation::ImageSource;

    let (mut app, root, _) = prepare_mutation("unchanged", false, None);
    let core = &mut app.runtime;
    let mut live = core.current_snapshot().unwrap();
    let index = live
        .messages
        .iter()
        .position(|message| message.id == "pi:synthetic:user:0")
        .unwrap();
    let target = live.messages[index].id.clone();
    let image = |source| MessageBlock::Image {
        media_type: Some("image/png".into()),
        source,
    };
    live.messages[index]
        .blocks
        .push(image(ImageSource::sent_file("sent.png".into(), b"abc")));
    let revision = core.edit_revision(&live).unwrap();
    let mut cold = live.clone();
    cold.messages[index].blocks.pop();
    cold.messages[index].blocks.push(image(ImageSource::Data {
        data: "YWJj".into(),
    }));
    let same = [
        core.check_scoped_edit_revision(&cold, Some(&revision), Some(&target), false)
            .is_ok(),
        core.check_scoped_edit_revision(&cold, Some(&revision), Some(&target), true)
            .is_ok(),
        core.same_visible_edit_history(&live, &cold.messages),
        core.same_visible_fork_history(&live, &cold.messages, &target),
    ];
    let mut changed = cold.clone();
    changed.messages[index].blocks.pop();
    changed.messages[index]
        .blocks
        .push(image(ImageSource::Data {
            data: "YWJk".into(),
        }));
    let different = [
        core.check_scoped_edit_revision(&changed, Some(&revision), Some(&target), false)
            .is_err(),
        core.check_scoped_edit_revision(&changed, Some(&revision), Some(&target), true)
            .is_err(),
        !core.same_visible_edit_history(&live, &changed.messages),
        !core.same_visible_fork_history(&live, &changed.messages, &target),
    ];
    let mut unknown = live.clone();
    unknown.messages[index].blocks.pop();
    unknown.messages[index]
        .blocks
        .push(image(ImageSource::Path {
            path: "only-path.png".into(),
            content_sha256: None,
        }));
    let unknown_revision = core.edit_revision(&unknown).unwrap();
    let missing_digest = [
        core.check_scoped_edit_revision(&cold, Some(&unknown_revision), Some(&target), false)
            .is_ok(),
        core.check_scoped_edit_revision(&cold, Some(&unknown_revision), Some(&target), true)
            .is_ok(),
        core.same_visible_edit_history(&unknown, &cold.messages),
        core.same_visible_fork_history(&unknown, &cold.messages, &target),
    ];
    app.close_stopping_work().unwrap();
    drop(app);
    std::fs::remove_dir_all(root).unwrap();
    assert_eq!(
        same, [true; 4],
        "same image bytes must permit edit and fork"
    );
    assert_eq!(different, [true; 4], "different image bytes must conflict");
    assert_eq!(
        missing_digest, [true; 4],
        "unknown image bytes cannot establish a conflict"
    );
}

#[test]
fn edit_admission_resends_a_user_message_after_its_identity_is_confirmed() {
    let (mut app, root, id) = prepare_mutation("unchanged", false, None);
    let core = &mut app.runtime;
    let mut confirmed = core.current_snapshot().unwrap();
    let mut provisional = confirmed.clone();
    let native_id = "pi:synthetic:user:0";
    let temporary = "temporary-user";
    let message = provisional
        .messages
        .iter_mut()
        .find(|message| message.id == native_id)
        .unwrap();
    message.id = temporary.into();
    let revision = core.edit_revision(&provisional).unwrap();
    confirmed.message_identity_confirmations.push(
        crate::conversation::MessageIdentityConfirmation {
            previous_id: temporary.into(),
            current_id: native_id.into(),
        },
    );
    core.session.set_history(confirmed);
    core.edit_message_for_test(
        "pi",
        &id,
        temporary,
        EditPlacement::InPlace,
        None,
        Some(&revision),
        None,
        crate::ComposedTurn {
            text: "original".into(),
            attachments: vec![],
            effort: None,
            permission_mode: None,
            ignore_daily_limit: false,
        },
        None,
    )
    .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !std::fs::read_to_string(root.join("control.log"))
        .is_ok_and(|log| log == "branch\nsend\n")
    {
        core.drain_runtime().unwrap();
        assert!(
            std::time::Instant::now() < deadline,
            "confirmed message was not resent"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app.close_stopping_work().unwrap();
    drop(app);
    std::fs::remove_dir_all(root).unwrap();
}

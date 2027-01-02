use super::*;
use crate::{Application, ClientViewId, Command, Failure, Options, Response};
use velune_application_api::{
    ComposerContextKey, ComposerInputContent, ComposerInputOperation, ComposerTargetChoices,
    ComposerTargetRequest, RuntimeComposerChoices, TurnChoice,
};

#[path = "target_tests/permissions.rs"]
mod permissions;

const ACCOUNT: &str = "cohub-fixture";
const OLD: &str = "cohub-fixture#claude@registration-old";
const CURRENT: &str = "cohub-fixture#claude@registration-current";
const UNKNOWN: &str = "unknown-fixture-agent";
const DRAFT: &str = "draft:cohub-agent-target";
const INPUT_ID: &str = "07645bf3-bb0b-4c5c-a378-44d2ded072ee";
const TEXT: &str = "keep this fixture input";
const ACCOUNT_NAME: &str = "Cohub fixture";
const AGENT_NAME: &str = "Claude Code（Cohub yuan）";

fn open(root: &TempRoot) -> Application {
    Application::open(Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap()
}

fn execute(app: &mut Application, command: Command) -> Result<Response, Failure> {
    app.execute_command(command, false, &ClientViewId("cohub-agent-target".into()))
}

fn fixture(root: &TempRoot) -> Application {
    let mut app = open(root);
    execute(
        &mut app,
        Command::UpsertRuntime {
            runtime: RuntimeInstance {
                enabled: true,
                id: ACCOUNT.into(),
                name: ACCOUNT_NAME.into(),
                type_id: RuntimeKind::Cohub,
                gateway_id: "default".into(),
                settings: BTreeMap::from([
                    ("binary".into(), "/synthetic/cohub".into()),
                    ("nodeBinary".into(), "/synthetic/node".into()),
                ]),
            },
        },
    )
    .unwrap();
    app
}

fn observe_registration(app: &mut Application, registration: &str) {
    let core = &mut app.runtime;
    let account = core
        .runtime_instances
        .iter()
        .find(|instance| instance.id == ACCOUNT)
        .unwrap();
    let source = core.runtime_source_key(account).unwrap();
    core.store_native_projects(
        source,
        Retained::from_parts(
            ProjectListing {
                cohub_account: None,
                default_project_id: Some("yuan".into()),
                active_conversation_ids: Vec::new(),
                projects: vec![space("yuan", "yuan", local(registration, true))],
                assignments: BTreeMap::new(),
                conversations: Vec::new(),
            },
            DataRetention::default(),
        ),
        false,
    )
    .unwrap();
}

fn import(app: &mut Application, registration: &str) -> String {
    observe_registration(app, registration);
    let Response::DiscoverAgentHarnesses(candidates) = execute(
        app,
        Command::DiscoverAgentHarnesses {
            runtime_id: format!("{ACCOUNT}@{registration}"),
        },
    )
    .unwrap() else {
        panic!("expected discovered Cohub harness");
    };
    let harness = candidates.into_iter().next().unwrap().harness;
    let id = harness.id.clone();
    execute(app, Command::UpsertAgentHarness { harness }).unwrap();
    id
}

fn choices(runtime_id: &str) -> RuntimeComposerChoices {
    RuntimeComposerChoices {
        runtime_id: runtime_id.into(),
        runtime_type: RuntimeKind::Cohub,
        last_chosen: TurnChoice {
            permission_mode: Some("read_only".into()),
            ..Default::default()
        },
    }
}

fn save(app: &mut Application, choices: RuntimeComposerChoices) -> Result<Response, Failure> {
    execute(app, Command::SetRuntimeComposerChoices { choices })
}

fn saved(app: &mut Application) -> Vec<RuntimeComposerChoices> {
    let Response::ReadComposerChoices(choices) =
        execute(app, Command::ReadComposerChoices).unwrap()
    else {
        panic!("expected persisted composer choices");
    };
    choices.runtimes
}

#[test]
fn imported_agent_choices_survive_reopen() {
    let root = TempRoot::new("cohub-target-choices");
    let mut app = fixture(&root);
    let agent = import(&mut app, "registration-current");
    assert_eq!(agent, CURRENT);
    assert!(app.runtime.cohub_send_route(&agent).unwrap().is_some());
    save(&mut app, choices(ACCOUNT)).unwrap();
    let derived = choices(&agent);
    let result = save(&mut app, derived.clone());
    assert!(
        matches!(&result, Ok(Response::SetRuntimeComposerChoices)),
        "could not save choice for {agent}: {:?}",
        result.err()
    );
    let mut wrong_type = derived.clone();
    wrong_type.runtime_type = RuntimeKind::Pi;
    assert!(save(&mut app, wrong_type).is_err());
    let unknown = match save(&mut app, choices(UNKNOWN)) {
        Ok(_) => panic!("unknown runtime accepted"),
        Err(error) => error,
    };
    assert!(
        unknown.message.contains(UNKNOWN) && !unknown.message.is_ascii(),
        "{unknown:?}"
    );
    drop(app);
    let mut app = open(&root);
    assert_eq!(saved(&mut app), vec![choices(ACCOUNT), derived]);
}

fn composer(
    app: &mut Application,
    operation: ComposerInputOperation,
) -> velune_application_api::ComposerInputState {
    let Response::ManageComposerInputs(update) =
        execute(app, Command::ManageComposerInputs { operation }).unwrap()
    else {
        panic!("expected composer input response");
    };
    update.state.unwrap()
}

#[test]
fn old_registration_is_diagnosed_without_replacing_the_draft() {
    let root = TempRoot::new("cohub-target-old-registration");
    let mut app = fixture(&root);
    let old = import(&mut app, "registration-old");
    assert_eq!(old, OLD);
    let owner_id = app.composer.owner_id();
    let context =
        ComposerContextKey::of_conversation(Some(owner_id.clone()), DRAFT.into()).unwrap();
    let selection = |id: &str| ComposerTargetChoices {
        runtime_id: Some(id.into()),
        runtime_owner_id: Some(owner_id.clone()),
        choice_edited: true,
        ..Default::default()
    };
    composer(
        &mut app,
        ComposerInputOperation::Ensure {
            context: context.clone(),
            input_id: INPUT_ID.into(),
            seed: ComposerInputContent {
                text: TEXT.into(),
                attachments: Vec::new(),
            },
        },
    );
    let before = composer(
        &mut app,
        ComposerInputOperation::EnsureTarget {
            context: context.clone(),
            seed: selection(&old),
        },
    );
    assert_eq!(import(&mut app, "registration-current"), CURRENT);
    assert!(app.runtime.cohub_send_route(OLD).unwrap().is_some());
    assert!(app.runtime.cohub_send_route(CURRENT).unwrap().is_some());
    let both = app.runtime.cohub_agents();
    assert_eq!(both.len(), 2);
    assert_ne!(
        both[0].name, both[1].name,
        "different imports share one display label"
    );
    execute(&mut app, Command::DeleteAgentHarness { harness_id: old }).unwrap();

    let basis = |choices| Command::ReadComposerTargetBasis {
        request: ComposerTargetRequest {
            runtime_id: ACCOUNT.into(),
            conversation_id: Some(DRAFT.into()),
        },
        choices: Some(choices),
    };
    assert!(execute(&mut app, basis(selection(CURRENT))).is_ok());
    let old_choices = before
        .targets
        .iter()
        .find(|target| target.context == context)
        .unwrap()
        .choices
        .clone();
    let preparation = execute(&mut app, basis(old_choices.clone()));
    let turn = crate::ComposedTurn {
        ignore_daily_limit: false,
        text: TEXT.into(),
        effort: None,
        permission_mode: None,
        attachments: Vec::new(),
    };
    let rejected = execute(
        &mut app,
        Command::SendTurn {
            submission_id: None,
            source_runtime_id: ACCOUNT.into(),
            conversation_id: DRAFT.into(),
            target_runtime_id: OLD.into(),
            selection: None,
            turn,
        },
    );
    let after = composer(
        &mut app,
        ComposerInputOperation::Read {
            since_revision: None,
        },
    );
    assert_eq!(after, before);
    assert_eq!(old_choices.runtime_id.as_deref(), Some(OLD));
    let missing = app
        .runtime
        .cohub_send_route("cohub-fixture#codex@registration-current")
        .unwrap_err()
        .to_string();
    assert!(missing.contains("尚未导入"), "{missing}");
    assert_cohub_diagnostic(
        &missing,
        &[ACCOUNT_NAME, "Codex（Cohub yuan）"],
        ACCOUNT,
        "registration-current",
    );
    let errors: Vec<_> = [("prepare", preparation), ("send", rejected)]
        .into_iter()
        .map(|(action, result)| match result {
            Ok(_) => panic!("{action} accepted removed registration"),
            Err(error) => error,
        })
        .collect();
    for error in errors {
        assert_eq!(error.code, "cohub_registration_mismatch");
        assert_cohub_diagnostic(
            &error.message,
            &[ACCOUNT_NAME, AGENT_NAME],
            ACCOUNT,
            "registration-old",
        );
        assert!(error.message.ends_with("registration-current）"), "{error}");
    }
    let revision = after
        .targets
        .iter()
        .find(|target| target.context == context)
        .unwrap()
        .revision;
    let manually_chosen = selection(CURRENT);
    let updated = composer(
        &mut app,
        ComposerInputOperation::SaveTarget {
            context: context.clone(),
            expected_revision: Some(revision),
            choices: manually_chosen.clone(),
        },
    );
    let target = updated
        .targets
        .iter()
        .find(|target| target.context == context)
        .unwrap();
    assert_eq!(target.choices.runtime_id.as_deref(), Some(CURRENT));
    assert_eq!(updated.inputs, before.inputs);
    assert!(execute(&mut app, basis(manually_chosen)).is_ok());
}

#[test]
fn composer_entrypoints_use_the_full_target_address() {
    let root = TempRoot::new("cohub-target-composer-address");
    let mut app = fixture(&root);
    import(&mut app, "registration-current");
    let operations: [fn(String) -> Command; 4] = [
        |id| Command::SelectRuntime { id },
        |runtime_id| Command::SetRuntimeComposerChoices {
            choices: choices(&runtime_id),
        },
        |runtime_id| Command::ReadComposerTargetBasis {
            request: ComposerTargetRequest {
                runtime_id,
                conversation_id: Some(DRAFT.into()),
            },
            choices: None,
        },
        |runtime_id| Command::ReadComposerQuota {
            context: crate::ComposerQuotaContext {
                runtime_id,
                selection: None,
                conversation_id: None,
            },
            refresh: false,
        },
    ];
    for operation in operations {
        for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
            let command = operation(address.into());
            let kind = command.kind();
            if address == CURRENT && matches!(&command, Command::ReadComposerTargetBasis { .. }) {
                // Earlier selection commands refresh the source. Supply the new observation.
                observe_registration(&mut app, "registration-current");
            }
            let result = execute(&mut app, command);
            match address {
                ACCOUNT | CURRENT => {
                    let response =
                        result.unwrap_or_else(|error| panic!("{kind:?} {address}: {error}"));
                    match response {
                        Response::SelectRuntime(configuration) => {
                            assert_eq!(
                                configuration.selected_runtime_instance_id.as_deref(),
                                Some(address)
                            );
                        }
                        Response::SetRuntimeComposerChoices => {
                            assert!(saved(&mut app).contains(&choices(address)));
                        }
                        Response::ReadComposerTargetBasis(basis) => {
                            assert_eq!(basis.input.runtime_id, address)
                        }
                        Response::ReadComposerQuota(quota) => assert!(quota.is_empty()),
                        _ => panic!("{kind:?}: unexpected response"),
                    }
                }
                UNKNOWN => {
                    let Err(error) = result else {
                        panic!("{kind:?}: accepted an unknown target");
                    };
                    assert!(
                        error.message.contains(UNKNOWN) && !error.message.is_ascii(),
                        "{kind:?}: {error}"
                    );
                }
                OLD => {
                    let Err(error) = result else {
                        panic!("{kind:?}: accepted an old registration");
                    };
                    assert_eq!(
                        error.code, "cohub_registration_mismatch",
                        "{kind:?}: {error}"
                    );
                    assert!(
                        error.message.contains("registration-old")
                            && error.message.contains("registration-current"),
                        "{kind:?}: {error}"
                    );
                }
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn draft_identity_and_storage_preserve_all_four_addresses_until_execution_preparation() {
    let root = TempRoot::new("cohub-target-durable-matrix");
    let mut app = fixture(&root);
    import(&mut app, "registration-current");
    let owner = app.composer.owner_id();
    let context = ComposerContextKey::of_conversation(Some(owner.clone()), DRAFT.into()).unwrap();
    for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
        let Response::ReadComposerTargetIdentity(identity) = execute(
            &mut app,
            Command::ReadComposerTargetIdentity {
                request: ComposerTargetRequest {
                    runtime_id: address.into(),
                    conversation_id: Some(DRAFT.into()),
                },
            },
        )
        .unwrap() else {
            panic!("expected a draft identity");
        };
        assert_eq!(identity.context, context);
        assert_eq!(identity.owner_id, owner);
        assert_eq!(identity.default_runtime_id, address);
        execute(
            &mut app,
            Command::SetNextTurnIntent {
                intent: crate::config::NextTurnIntent {
                    conversation_id: DRAFT.into(),
                    runtime_id: Some(address.into()),
                    choices: Vec::new(),
                },
            },
        )
        .unwrap();
        let Response::ReadComposerChoices(choices) =
            execute(&mut app, Command::ReadComposerChoices).unwrap()
        else {
            panic!("expected saved choices");
        };
        let legacy = choices
            .conversations
            .iter()
            .find(|entry| entry.conversation_id == DRAFT)
            .unwrap();
        assert_eq!(legacy.runtime_id.as_deref(), Some(address));
        let target = app.composer.target(&context).unwrap();
        let state = composer(
            &mut app,
            ComposerInputOperation::SaveTarget {
                context: context.clone(),
                expected_revision: Some(target.revision),
                choices: ComposerTargetChoices {
                    runtime_id: Some(address.into()),
                    runtime_owner_id: Some(owner.clone()),
                    choice_edited: true,
                    ..Default::default()
                },
            },
        );
        let target = state
            .targets
            .iter()
            .find(|target| target.context == context)
            .unwrap();
        assert_eq!(target.choices.runtime_id.as_deref(), Some(address));
        assert_eq!(
            target.choices.runtime_owner_id.as_deref(),
            Some(owner.as_str())
        );
    }
}

#[test]
fn native_configuration_reads_resolve_the_address_first() {
    let root = TempRoot::new("cohub-target-execution-address");
    let mut app = fixture(&root);
    import(&mut app, "registration-current");
    let mut failures = Vec::new();
    type ReadCommand = fn(String) -> Command;
    let operations: [(&str, ReadCommand); 2] = [
        ("execution", |runtime_id| Command::ReadRuntimeExecution {
            runtime_id,
        }),
        ("home", |runtime_id| Command::ReadRuntimeHomeDirectory {
            runtime_id,
        }),
    ];
    for (operation, command) in operations {
        assert!(execute(&mut app, command(ACCOUNT.into())).is_ok());
        for address in [CURRENT, UNKNOWN, OLD] {
            let result = execute(&mut app, command(address.into()));
            match (address, result) {
                (CURRENT, Ok(_)) => {}
                (CURRENT, Err(error)) if error.class() == crate::FailureClass::Unsupported => {
                    assert_cohub_diagnostic(
                        &error.message,
                        &[AGENT_NAME],
                        ACCOUNT,
                        "registration-current",
                    );
                }
                (UNKNOWN, Err(error))
                    if error.message.contains(UNKNOWN) && !error.message.is_ascii() => {}
                (OLD, Err(error))
                    if error.code == "cohub_registration_mismatch"
                        && error.message.contains("registration-old")
                        && error.message.contains("registration-current") => {}
                (_, Err(error)) => failures.push(format!("{operation} {address}: {error:?}")),
                (_, Ok(_)) => failures.push(format!("{operation} {address}: incorrectly accepted")),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn assert_cohub_diagnostic(message: &str, names: &[&str], account: &str, registration: &str) {
    let (body, details) = message
        .split_once("（实例 ID：")
        .unwrap_or_else(|| panic!("missing troubleshooting details: {message}"));
    assert!(names.iter().all(|name| body.contains(name)), "{message}");
    assert!(
        !body.contains(account) && !body.contains(registration),
        "{message}"
    );
    assert!(
        details.contains(account) && details.contains(registration) && details.ends_with('）'),
        "{message}"
    );
}

#[test]
fn disabled_agents_and_accounts_are_identified_by_display_name() {
    let root = TempRoot::new("cohub-target-named-disabled");
    let mut app = fixture(&root);
    import(&mut app, "registration-current");
    let core = &mut app.runtime;
    let account = core
        .runtime_instances
        .iter_mut()
        .find(|item| item.id == ACCOUNT)
        .unwrap();
    let mut imports = imported_cohub_agents(&account.settings);
    imports[0].enabled = false;
    velune_application_api::set_imported_cohub_agents(&mut account.settings, &imports);
    let unavailable = |core: &CoreRuntime, id| {
        let Err(RuntimeError::Contract(error)) =
            core.resolve_runtime_address(id).require_available()
        else {
            panic!("disabled agent was available");
        };
        assert_eq!(error.code, "runtime_disabled");
        error.into_details().message
    };
    assert_cohub_diagnostic(
        &unavailable(core, CURRENT),
        &[ACCOUNT_NAME, AGENT_NAME],
        ACCOUNT,
        "registration-current",
    );
    let account = core
        .runtime_instances
        .iter_mut()
        .find(|item| item.id == ACCOUNT)
        .unwrap();
    account.enabled = false;
    assert_cohub_diagnostic(
        &unavailable(core, CURRENT),
        &[ACCOUNT_NAME, AGENT_NAME],
        ACCOUNT,
        "registration-current",
    );
    assert_eq!(
        unavailable(core, ACCOUNT),
        format!("代理「{ACCOUNT_NAME}」已停用，请先启用（实例 ID：{ACCOUNT}）")
    );
}

#[test]
fn derived_conversation_source_is_bound_to_its_space() {
    let root = TempRoot::new("cohub-target-source-address");
    let mut app = fixture(&root);
    import(&mut app, "registration-current");
    let id = format!("{ACCOUNT}:yuan/thread");
    let address = app.runtime.conversation_read_address(ACCOUNT, &id).unwrap();
    assert_eq!(address.source_runtime_id, ACCOUNT);

    let core = &app.runtime;
    let address = core.conversation_read_address(CURRENT, &id).unwrap();
    assert_eq!(address.source_runtime_id, ACCOUNT);
    assert_eq!(address.context_runtime_id, ACCOUNT);
    let reject = |runtime, conversation| match core.conversation_read_address(runtime, conversation)
    {
        Ok(_) => panic!("accepted {runtime} as the source of {conversation}"),
        Err(error) => error.to_string(),
    };
    let wrong_space = reject(CURRENT, "cohub-fixture:other/thread");
    assert!(wrong_space.contains(AGENT_NAME), "{wrong_space}");
    assert!(
        wrong_space
            .ends_with("Space ID：other，实例 ID：cohub-fixture，注册号：registration-current）"),
        "{wrong_space}"
    );
    let stale = reject(OLD, &id);
    assert!(
        stale.contains("registration-current") && stale.contains("registration-old"),
        "{stale}"
    );
    assert!(reject(UNKNOWN, &id).contains(UNKNOWN));
}

#[test]
fn conversation_payload_reads_keep_the_space_and_registration_scope() {
    let root = TempRoot::new("cohub-target-payload-address");
    let mut app = fixture(&root);
    import(&mut app, "registration-current");
    let conversation_id = format!("{ACCOUNT}:yuan/thread");
    let operations: [fn(String, String) -> Command; 2] = [
        |runtime_id, conversation_id| Command::ReadMessagePayloads {
            runtime_id,
            conversation_id,
            message_ids: vec!["absent-message".into()],
        },
        |runtime_id, conversation_id| Command::ReadConversationHistoryPayloads {
            runtime_id,
            conversation_id,
            messages: vec![velune_application_api::HistoryPageMessageReference {
                id: "absent-message".into(),
                stamp: 1,
            }],
        },
    ];
    for command in operations {
        for address in [ACCOUNT, CURRENT] {
            assert!(matches!(
                execute(&mut app, command(address.into(), conversation_id.clone())),
                Ok(Response::ReadMessagePayloads(messages)) if messages.is_empty()
            ));
        }
        for (address, code) in [(OLD, "cohub_registration_mismatch"), (UNKNOWN, "invalid")] {
            let result = execute(&mut app, command(address.into(), conversation_id.clone()));
            let Err(error) = result else {
                panic!("accepted unknown or removed conversation source {address}");
            };
            assert_eq!(error.code, code);
        }
        assert!(
            execute(
                &mut app,
                command(CURRENT.into(), format!("{ACCOUNT}:other/thread"))
            )
            .is_err()
        );
    }
}

#[test]
fn queued_edits_and_steering_validate_the_conversation_source() {
    let root = TempRoot::new("cohub-target-queue-source");
    let mut app = fixture(&root);
    import(&mut app, "registration-current");
    let conversation_id = format!("{ACCOUNT}:yuan/thread");
    let operations: [fn(String, String) -> Command; 2] = [
        |runtime_id, conversation_id| Command::EditSendQueue {
            submission_id: None,
            runtime_id,
            conversation_id,
            operation: crate::SendQueueOperation::Remove {
                id: "queued-fixture".into(),
                expected_revision: None,
            },
        },
        |runtime_id, conversation_id| Command::SteerTurn {
            submission_id: None,
            runtime_id,
            conversation_id,
            turn: crate::ComposedTurn {
                ignore_daily_limit: false,
                text: TEXT.into(),
                effort: None,
                permission_mode: None,
                attachments: Vec::new(),
            },
            target_runtime_id: None,
        },
    ];
    for operation in operations {
        for runtime_id in [UNKNOWN, OLD] {
            let command = operation(runtime_id.into(), conversation_id.clone());
            let kind = command.kind();
            let Err(error) = execute(&mut app, command) else {
                panic!("{kind:?}: accepted {runtime_id}");
            };
            if runtime_id == OLD {
                assert_eq!(
                    error.code, "cohub_registration_mismatch",
                    "{kind:?}: {error}"
                );
                assert!(
                    error.message.contains("registration-old")
                        && error.message.contains("registration-current")
                );
            } else {
                assert!(error.message.contains(runtime_id), "{kind:?}: {error}");
            }
        }
    }
}

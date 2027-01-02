use super::*;
use velune_test_support::TempRoot;

mod address_checks;
use address_checks::check_capability_issue;
use address_checks::check_handoff_bindings;
use address_checks::check_history_delivery_bindings;
use address_checks::check_settled_controls;
use address_checks::check_source_issue;
use address_checks::check_watch_bindings;
mod environment_checks;
use environment_checks::check_draft_environment_bindings;
use environment_checks::check_environment_bindings;
use environment_checks::check_management_bindings;
use environment_checks::check_resource_bindings;
use environment_checks::check_scheduled_bindings;
use environment_checks::configured_environment_issue;
mod catalog;
mod namespaces;

pub(crate) const ACCOUNT: &str = "cohub-1";
pub(crate) const CURRENT: &str = "cohub-1#claude@rt-9";
pub(crate) const UNKNOWN: &str = "unknown-binding-agent";
pub(crate) const OLD: &str = "cohub-1#claude@rt-old";
pub(crate) const CONVERSATION: &str = "cohub-1:space/session";

#[test]
fn cohub_address_value_bindings_keep_choices_and_transcript_deltas_address_scoped() {
    let model = ModelSelection::Native {
        provider_id: None,
        model_id: "fixture".into(),
    };
    let context = ComposerContextKey::NewConversation;
    let owner = "fixture-device";
    for address in [ACCOUNT, CURRENT, UNKNOWN, OLD] {
        let other = if address == OLD { CURRENT } else { OLD };
        let choice = TurnChoice {
            model: Some(model.clone()),
            ..Default::default()
        };
        let remembered = RuntimeComposerChoices {
            runtime_id: address.into(),
            runtime_type: RuntimeKind::Acp,
            last_chosen: choice.clone(),
        };
        let mut runtime = RuntimeInstance {
            id: address.into(),
            enabled: true,
            name: "Fixture".into(),
            type_id: remembered.runtime_type,
            gateway_id: "default".into(),
            settings: Default::default(),
        };
        let setting = ModelAutoCompaction {
            model: model.clone(),
            setting: AutoCompactionSetting::Acp {
                option_id: "fixture-option".into(),
                value: AcpConfigValue::Boolean(true),
            },
        };
        runtime
            .set_model_auto_compactions(vec![setting.clone()])
            .unwrap();
        assert_eq!(
            runtime_model_auto_compactions(runtime.clone()).unwrap(),
            vec![setting]
        );
        assert_eq!(
            runtime_start_choice(runtime.clone(), Some(remembered.clone())).unwrap(),
            choice
        );
        assert_eq!(
            runtime_start_choice(
                runtime.clone(),
                Some(RuntimeComposerChoices {
                    runtime_id: other.into(),
                    ..remembered
                })
            )
            .unwrap(),
            TurnChoice::default()
        );
        let fixed = NewConversationChoice::Chosen {
            choice: choice.clone(),
        };
        let runtime = runtime_with_new_conversation_choice(runtime, fixed.clone()).unwrap();
        assert_eq!(runtime.id, address);
        assert_eq!(runtime_new_conversation_choice(runtime).unwrap(), fixed);

        let choices = ComposerTargetChoices {
            runtime_id: Some(address.into()),
            choice_edited: true,
            ..Default::default()
        };
        assert_eq!(normalize_composer_target_choices(choices.clone()), choices);
        let input = NextTurnInput {
            runtime_id: address.into(),
            runtime_type: None,
            providers: vec![],
            catalog: Some(velune_application_api::RuntimeModelCatalog::from_models(
                vec![RuntimeModel {
                    name: "Fixture model".into(),
                    selection: model.clone(),
                    provider_model_id: None,
                    reasoning_efforts: Some(vec![]),
                    is_default: false,
                    managed_unavailable: None,
                }],
            )),
            known_efforts: None,
            permission_options: None,
            turn_settings: vec![],
            conversation_runtime_id: None,
            same_account_model_keys: Vec::new(),
            model_record_key: None,
            kept: None,
            runtime_choices: None,
            agent_permission: None,
            new_conversation: NewConversationChoice::LastChosen,
            routes: vec![],
        };
        let next = resolve_next_turn(input.clone());
        assert_eq!(next.runtime_id, address);
        let change = TurnChoiceChange::Model {
            selection: Some(model.clone()),
        };
        assert_eq!(
            change_next_turn(next.clone(), None, change.clone())
                .unwrap()
                .choice,
            choice
        );
        let update =
            change_composer_target(next, choices.clone(), owner.into(), None, change).unwrap();
        assert_eq!(update.choices.choices[0].runtime_id, address);
        let request = ComposerTargetRequest {
            runtime_id: address.into(),
            conversation_id: None,
        };
        let basis = ComposerTargetBasis {
            request: request.clone(),
            context: context.clone(),
            owner_id: owner.into(),
            default_runtime_id: address.into(),
            input: input.clone(),
            history_input: None,
        };
        assert_eq!(
            resolve_composer_target_basis(basis.clone(), update.choices.clone(), None)
                .unwrap()
                .choice,
            choice
        );
        let mismatched = ComposerTargetChoices {
            runtime_id: Some(other.into()),
            ..choices.clone()
        };
        assert!(resolve_composer_target_basis(basis, mismatched.clone(), None).is_none());
        let prepared = PreparedComposerTarget {
            request,
            owner_id: owner.into(),
            context: context.clone(),
            default_runtime_id: address.into(),
            target: ComposerTarget {
                context: context.clone(),
                revision: 1,
                choices: update.choices,
            },
            basis: input,
            history_input: None,
        };
        assert_eq!(
            resolve_composer_target(prepared.clone(), None, None)
                .unwrap()
                .runtime_id,
            address
        );
        assert!(resolve_composer_target(prepared, Some(mismatched), None).is_none());

        let base = TranscriptCursor {
            generation: 1,
            sequence: 2,
        };
        let position = |runtime: &str, cursor| TranscriptDeliveryPosition {
            context_runtime_id: runtime.into(),
            conversation_id: CONVERSATION.into(),
            cursor,
        };
        let incoming = position(
            address,
            TranscriptCursor {
                sequence: 3,
                ..base
            },
        );
        assert_eq!(
            classify_transcript_delivery(
                Some(position(address, base)),
                incoming.clone(),
                Some(base),
                true
            ),
            TranscriptDeliveryDisposition::ApplyDelta
        );
        assert_eq!(
            classify_transcript_delivery(Some(position(other, base)), incoming, Some(base), true),
            TranscriptDeliveryDisposition::ReadFull
        );
    }
}

fn check<T>(
    operation: &str,
    address: &str,
    result: Result<T, BindingError>,
    verified: impl FnOnce(T),
    configured_only: bool,
) {
    match (address, result) {
        (ACCOUNT, Ok(result)) => verified(result),
        (CURRENT, Ok(result)) if !configured_only => verified(result),
        (
            CURRENT,
            Err(BindingError::Diagnostic {
                failure_class: velune_application_api::FailureClass::Unsupported,
                detail,
                ..
            }),
        ) if configured_only => {
            assert!(
                detail.starts_with("代理「Claude Code（Cohub Test Space）」"),
                "{operation}: {detail}"
            );
            assert!(
                detail.ends_with("（实例 ID：cohub-1，注册号：rt-9）"),
                "{operation}: {detail}"
            );
        }
        (UNKNOWN, Err(BindingError::Diagnostic { detail, .. })) => {
            assert!(
                detail.ends_with("（代理地址：unknown-binding-agent）"),
                "{operation}: {detail}"
            );
        }
        (OLD, Err(BindingError::Diagnostic { code, detail, .. })) => {
            assert_eq!(code, "cohub_registration_mismatch", "{operation}: {detail}");
            assert!(
                detail.contains("所选注册号：rt-old") && detail.ends_with("rt-9）"),
                "{operation}: {detail}"
            );
        }
        (_, Ok(_)) => panic!("{operation} accepted {address}"),
        (_, Err(error)) => panic!("{operation} {address}: {error}"),
    }
}

/// Adds the fixture Space to the project library, as the user would, and returns the
/// project id new conversations are created under.
pub(crate) fn adopted_space(app: &VeluneApplication) -> String {
    use velune_application_api::{
        ProjectLibraryEdit, ProjectLibraryOperation, ProjectLibraryResult, ProjectLocationInput,
    };
    let ProjectLibraryResult::ConfirmedLocation { location } = app
        .manage_project_library(ProjectLibraryOperation::ConfirmLocation {
            input: ProjectLocationInput::CohubSpace {
                runtime_id: ACCOUNT.into(),
                space_id: "space".into(),
            },
        })
        .unwrap()
    else {
        panic!("expected a confirmed Space");
    };
    let ProjectLibraryResult::Library {
        library: snapshot, ..
    } = app
        .manage_project_library(ProjectLibraryOperation::Read)
        .unwrap()
    else {
        panic!("expected the library");
    };
    let ProjectLibraryResult::Library {
        selected_project_id: Some(project_id),
        ..
    } = app
        .manage_project_library(ProjectLibraryOperation::Edit {
            revision: snapshot.revision,
            edit: ProjectLibraryEdit::Create {
                name: "Test Space".into(),
                location: Some(location),
                match_clues: false,
            },
        })
        .unwrap()
    else {
        panic!("expected the created project");
    };
    project_id
}

pub(crate) fn addressed_app(root: &TempRoot) -> Arc<VeluneApplication> {
    std::fs::write(
        root.join("cohub_history.mjs"),
        include_str!("../../test-support/fixtures/cohub/address_history.py"),
    )
    .unwrap();
    let app = VeluneApplication::open(BindingOptions {
        home_directory: root.dir("state").to_string_lossy().into_owned(),
        resources_directory: root.to_string_lossy().into_owned(),
    })
    .unwrap();
    app.upsert_runtime(
        serde_json::from_value(serde_json::json!({
            "id": ACCOUNT, "name": "Cohub fixture", "enabled": true, "typeId": "cohub-10",
            "gatewayId": "default", "settings": {"binary": "/usr/bin/false",
                "nodeBinary": root.executable("cohub-python-node", velune_test_support::COHUB_PYTHON_NODE), "agentDir": root.to_path_buf()},
        }))
        .unwrap(),
    )
    .unwrap();
    app.list().unwrap();
    let candidates = app
        .discover_agent_harnesses(format!("{ACCOUNT}@rt-9"))
        .unwrap();
    let harness = candidates.into_iter().next().unwrap().harness;
    assert_eq!(harness.id, CURRENT);
    app.upsert_agent_harness(harness).unwrap();
    app
}

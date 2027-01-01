use super::*;

#[test]
fn current_schema_unknown_nested_input_is_rejected_without_rewrite() {
    let home = std::env::temp_dir().join(format!("velune-composer-{}", identity()));
    fs::create_dir_all(&home).unwrap();
    ComposerInputs::open(&home).unwrap();
    let path = home.join("composer-inputs.json");
    let mut value: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    value["state"]["inputs"][0]["content"]["future"] = serde_json::json!("retain");
    let bytes = serde_json::to_vec_pretty(&value).unwrap();
    fs::write(&path, &bytes).unwrap();
    assert!(ComposerInputs::open(&home).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn directory_and_attachments_outlive_views_and_native_promotion() {
    let home = std::env::temp_dir().join(format!("velune-composer-{}", identity()));
    fs::create_dir_all(&home).unwrap();
    let options = Options {
        home_directory: home.clone(),
        resources_directory: home.clone(),
    };
    let service = ApplicationService::open(options.clone()).unwrap();
    let first = call(
        &service,
        "desktop",
        ComposerInputOperation::Read {
            since_revision: None,
        },
    );
    let input_id = first.bindings[0].input_id.clone();
    let attachment = match service
        .execute_checked(
            ClientViewId("desktop".into()),
            ExecutionContext {
                expected_revision: None,
            },
            Command::UploadComposerAttachment {
                name: "pasted.png".into(),
                bytes: b"synthetic-image".to_vec(),
            },
        )
        .unwrap()
        .response
    {
        Response::UploadComposerAttachment(attachment) => attachment,
        _ => panic!("unexpected attachment response"),
    };
    let payload = ComposerInputContent {
        text: "UNSENT X".into(),
        attachments: vec![attachment.clone()],
    };
    call(
        &service,
        "desktop",
        ComposerInputOperation::SaveTarget {
            context: ComposerContextKey::NewConversation,
            expected_revision: Some(1),
            choices: ComposerTargetChoices {
                runtime_id: Some("runtime-a".into()),
                runtime_owner_id: Some(first.owner_id.clone()),
                choices: vec![ComposerRuntimeChoice {
                    owner_id: first.owner_id.clone(),
                    runtime_id: "runtime-a".into(),
                    choice: TurnChoice {
                        model: Some(ModelSelection::Native {
                            model_id: "model-a".into(),
                            provider_id: None,
                        }),
                        effort: Some("high".into()),
                        permission_mode: Some("allow-edits".into()),
                    },
                }],
                choice_edited: true,
            },
        },
    );
    let written = call(
        &service,
        "desktop",
        ComposerInputOperation::Save {
            input_id: input_id.clone(),
            expected_revision: Some(1),
            content: payload.clone(),
        },
    );
    let phone = call(
        &service,
        "phone",
        ComposerInputOperation::Read {
            since_revision: None,
        },
    );
    assert_eq!(
        written, phone,
        "the directory must not swap with ClientState"
    );
    service
        .execute(ClientViewId("desktop".into()), Command::ReleaseView)
        .unwrap();
    let reopened = call(
        &service,
        "another-view",
        ComposerInputOperation::Ensure {
            context: ComposerContextKey::NewConversation,
            input_id: identity(),
            seed: Default::default(),
        },
    );
    assert_eq!(reopened, phone, "opening new must not reset its state");
    let promoted = call(
        &service,
        "phone",
        ComposerInputOperation::Promote {
            input_id: input_id.clone(),
            owner_id: first.owner_id.clone(),
            conversation_id: "created-native-session".into(),
            runtime_id: "runtime-a".into(),
        },
    );
    assert_eq!(
        promoted
            .inputs
            .iter()
            .find(|input| input.id == input_id)
            .unwrap()
            .content,
        payload
    );
    let new_id = &promoted
        .bindings
        .iter()
        .find(|binding| binding.context == ComposerContextKey::NewConversation)
        .unwrap()
        .input_id;
    assert_ne!(new_id, &input_id);
    let next = &promoted
        .inputs
        .iter()
        .find(|input| &input.id == new_id)
        .unwrap()
        .content;
    assert!(next.text.is_empty() && next.attachments.is_empty());
    assert_eq!(
        promoted
            .targets
            .iter()
            .find(|target| target.context == ComposerContextKey::NewConversation)
            .unwrap()
            .choices
            .runtime_id
            .as_deref(),
        Some("runtime-a")
    );
    let bytes = match service
        .execute_checked(
            ClientViewId("another-view".into()),
            ExecutionContext {
                expected_revision: None,
            },
            Command::ReadComposerAttachment {
                attachment_id: attachment.id.clone(),
            },
        )
        .unwrap()
        .response
    {
        Response::ReadComposerAttachment(content) => content.bytes,
        _ => panic!("unexpected attachment content"),
    };
    assert_eq!(bytes, b"synthetic-image");
    service.close(false).unwrap();
    let service = ApplicationService::open(options).unwrap();
    assert_eq!(
        call(
            &service,
            "after-restart",
            ComposerInputOperation::Read {
                since_revision: None
            }
        ),
        promoted
    );
    let Response::ReadComposerAttachment(restored) = service
        .execute(
            ClientViewId("after-restart".into()),
            Command::ReadComposerAttachment {
                attachment_id: attachment.id,
            },
        )
        .unwrap()
    else {
        panic!("expected persisted attachment content")
    };
    assert_eq!(restored.attachment.name, "pasted.png");
    assert_eq!(restored.bytes, b"synthetic-image");
    service.close(false).unwrap();
    fs::remove_dir_all(home).unwrap();
}

#[test]
fn schema_two_upgrade_preserves_seed_eligibility_and_exact_backup() {
    let home = velune_test_support::TempRoot::new("composer-target-seed-migration");
    let open = || ComposerInputs::open(home.path()).unwrap();
    let owner_id = open().owner_id();
    let scoped = |conversation: &str| ComposerContextKey::Conversation {
        owner_id: owner_id.clone(),
        conversation_id: conversation.into(),
    };
    let prepared = scoped("prepared");
    let explicitly_reset = scoped("reset");
    let path = home.join("composer-inputs.json");
    let mut legacy: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    legacy["schemaVersion"] = 2.into();
    legacy.as_object_mut().unwrap().remove("unseededTargets");
    legacy["state"]["revision"] = 8.into();
    legacy["state"]["targets"].as_array_mut().unwrap().extend(
        [(prepared.clone(), 1), (explicitly_reset.clone(), 2)]
            .into_iter()
            .map(|(context, revision)| {
                serde_json::to_value(ComposerTarget {
                    context,
                    revision,
                    choices: ComposerTargetChoices::default(),
                })
                .unwrap()
            }),
    );
    let bytes = serde_json::to_vec(&legacy).unwrap();
    fs::write(&path, &bytes).unwrap();

    crate::persistence_migrations::prepare(home.path()).unwrap();
    let backup = fs::read_dir(home.path())
        .unwrap()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("before-beta-migration-")
        })
        .unwrap()
        .path();
    assert_eq!(
        fs::read(backup.join("composer-inputs.json")).unwrap(),
        bytes
    );

    let mut store = open();
    let seeded = ComposerTargetChoices {
        runtime_id: Some("selected".into()),
        runtime_owner_id: Some(owner_id),
        choice_edited: true,
        ..Default::default()
    };
    for context in [prepared.clone(), explicitly_reset.clone()] {
        store
            .operate(ComposerInputOperation::EnsureTarget {
                context,
                seed: seeded.clone(),
            })
            .unwrap();
    }
    let prepared = store.target(&prepared).unwrap();
    assert_eq!(prepared.choices, seeded);
    assert!(prepared.revision > 8);
    let reset = store.target(&explicitly_reset).unwrap();
    assert_eq!(reset.revision, 2);
    assert_eq!(reset.choices, ComposerTargetChoices::default());
}

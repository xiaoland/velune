use super::*;

pub(super) fn execute(
    application: ApplicationService,
    view: ClientViewId,
    command: Command,
    target: SendTarget,
) -> Result<Value, SharedError> {
    let execute =
        |command| application.execute_checked(view.clone(), ExecutionContext::default(), command);
    let mut command = command;
    if let Command::ReadComposerTargetBasis { request, choices } = command {
        let (default_runtime, next) =
            next_turn(&execute, request, choices).map_err(control_failure)?;
        return Ok(json!({
            "response": "readComposerTargetBasis",
            "value": {"defaultRuntimeId": default_runtime, "nextTurn": next}
        }));
    }

    let reply = if target == SendTarget::Composer && matches!(&command, Command::SendTurn { .. }) {
        application.execute_saved_composer_send(view, command)
    } else {
        let expected_revision = preserve_edit_attachments(&execute, &mut command)?;
        application.execute_checked(view, ExecutionContext { expected_revision }, command)
    }
    .map_err(control_failure)?;
    let result = match reply.response {
        Response::ReadConfiguration(configuration) => project_control_configuration(configuration),
        response => serde_json::to_value(response).map_err(|_| SharedError::Unavailable)?,
    };
    Ok(result)
}

/// Keep existing blocks before new attachments. The edit must still match the
/// revision returned by the final upload, or the original message if there were none.
fn preserve_edit_attachments(
    execute: &impl Fn(Command) -> Result<ApplicationReply, Failure>,
    command: &mut Command,
) -> Result<Option<velune_application_api::Revision>, SharedError> {
    let mut expected_revision = None;
    if let Command::EditMessage {
        runtime_id,
        conversation_id,
        message_id,
        turn,
        ..
    } = command
    {
        let message = execute(Command::ReadMessagePayloads {
            runtime_id: runtime_id.clone(),
            conversation_id: conversation_id.clone(),
            message_ids: vec![message_id.clone()],
        })
        .map_err(control_failure)?;
        expected_revision = Some(message.revision);
        let Response::ReadMessagePayloads(messages) = message.response else {
            return Err(SharedError::Unavailable);
        };
        let original = messages
            .iter()
            .find(|message| message.id == *message_id)
            .ok_or(SharedError::Invalid)?;
        let mut attachments = Vec::new();
        for (index, block) in original.blocks.iter().enumerate() {
            let default_name = || format!("attachment-{}", index + 1);
            let name = match block {
                DeliveredBlock::File { path, .. } => std::path::Path::new(path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_owned)
                    .unwrap_or_else(default_name),
                DeliveredBlock::Image { media_type, .. } => {
                    let extension = match media_type.as_deref() {
                        Some("image/jpeg") => "jpg",
                        Some("image/gif") => "gif",
                        Some("image/webp") => "webp",
                        _ => "png",
                    };
                    format!("{}.{extension}", default_name())
                }
                _ => continue,
            };
            let attachment = execute(Command::ReadAttachment {
                runtime_id: runtime_id.clone(),
                conversation_id: conversation_id.clone(),
                message_id: message_id.clone(),
                block_index: index as u32,
                message_stamp: None,
                range: None,
            })
            .map_err(control_failure)?;
            let Response::ReadAttachment(attachment) = attachment.response else {
                return Err(SharedError::Unavailable);
            };
            let uploaded = execute(Command::UploadAttachment {
                name,
                bytes: attachment.bytes,
            })
            .map_err(control_failure)?;
            expected_revision = Some(uploaded.revision);
            let Response::UploadAttachment(uploaded) = uploaded.response else {
                return Err(SharedError::Unavailable);
            };
            attachments.push(uploaded.reference);
        }
        attachments.append(&mut turn.attachments);
        turn.attachments = attachments;
    }

    Ok(expected_revision)
}

fn next_turn(
    execute: &impl Fn(Command) -> Result<ApplicationReply, Failure>,
    request: ComposerTargetRequest,
    overlay: Option<ComposerTargetChoices>,
) -> Result<(String, NextTurn), Failure> {
    let unexpected = || {
        Failure::new(
            velune_application_api::FailureClass::Unavailable,
            "无法读取下一轮执行配置",
        )
    };
    let Response::ReadComposerOwner(owner_id) = execute(Command::ReadComposerOwner)?.response
    else {
        return Err(unexpected());
    };
    let mut choices = match request.conversation_id.clone().and_then(|conversation_id| {
        ComposerContextKey::of_conversation(Some(owner_id.clone()), conversation_id)
    }) {
        Some(context) => match execute(Command::ReadComposerTarget { context })?.response {
            Response::ReadComposerTarget(target) => {
                target.map(|target| target.choices).unwrap_or_default()
            }
            _ => return Err(unexpected()),
        },
        None => ComposerTargetChoices::default(),
    };
    if let Some(overlay) = overlay {
        if let Some(runtime_id) = overlay.runtime_id {
            choices.runtime_id = Some(runtime_id);
            choices.runtime_owner_id = overlay.runtime_owner_id.or(Some(owner_id));
            choices.choice_edited = true;
        }
        for choice in overlay.choices {
            choices.choices.retain(|saved| {
                saved.runtime_id != choice.runtime_id || saved.owner_id != choice.owner_id
            });
            choices.choices.push(choice);
            choices.choice_edited = true;
        }
    }
    let Response::ReadComposerTargetBasis(basis) = execute(Command::ReadComposerTargetBasis {
        request: request.clone(),
        choices: Some(choices),
    })?
    .response
    else {
        return Err(unexpected());
    };
    let observation = if let Ok(ApplicationReply {
        response: Response::ReadRuntimeModels(models),
        ..
    }) = execute(Command::ReadRuntimeModels {
        runtime_id: basis.input.runtime_id.clone(),
        conversation_id: request.conversation_id,
        project: None,
        model_id: basis.input.claude_catalog_model(),
        mode: Default::default(),
    }) {
        Some(models)
    } else {
        None
    };
    Ok((
        basis.default_runtime_id,
        velune_application_api::resolve_observed_next_turn(basis.input, observation),
    ))
}

fn control_failure(failure: Failure) -> SharedError {
    SharedError::Application(failure)
}

fn project_control_configuration(
    configuration: velune_application_api::ConfigurationSnapshot,
) -> Value {
    let runtimes: Vec<_> = configuration
        .runtime_instances
        .iter()
        .map(|runtime| {
            json!({
                "id": runtime.id,
                "name": runtime.name,
                "typeId": runtime.type_id,
                "enabled": runtime.enabled,
            })
        })
        .collect();
    let runtime_types: Vec<_> = configuration
        .runtime_types
        .iter()
        .map(|runtime| {
            json!({
                "id": runtime.id,
                "name": runtime.name,
                "permissionModes": runtime.permission_modes,
            })
        })
        .collect();
    json!({
        "response": "readConfiguration",
        "value": {
            "conversations": configuration.conversations,
            "conversationGroups": configuration.conversation_groups,
            "conversationProjects": configuration.conversation_projects,
            "workingDirectoryProjects": configuration.working_directory_projects,
            "showsArchived": configuration.shows_archived,
            "runtimeInstances": runtimes,
            "runtimeTypes": runtime_types,
            "selectedRuntimeInstanceID": configuration.selected_runtime_instance_id,
        }
    })
}

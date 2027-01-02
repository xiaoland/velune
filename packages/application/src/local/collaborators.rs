use super::*;
use crate::conversation::{
    AgentOperation, Collaborator, ConversationSnapshot, MessageBlock, MessageRole, agent_message,
};

impl CoreRuntime {
    pub(super) fn collaborators(&self, snapshot: &ConversationSnapshot) -> Vec<Collaborator> {
        let mut found = Vec::<Collaborator>::new();
        let sub_agent_ids: std::collections::BTreeSet<&str> = snapshot
            .sub_agents
            .iter()
            .map(|agent| agent.conversation_id.as_str())
            .collect();
        let record =
            |found: &mut Vec<Collaborator>, id: String, sender: Option<agent_message::Sender>| {
                if id == snapshot.conversation.id {
                    return;
                }
                let index = found
                    .iter()
                    .position(|known| known.conversation_id == id)
                    .unwrap_or_else(|| {
                        found.push(Collaborator {
                            conversation_id: id,
                            title: String::new(),
                            runtime_name: None,
                            contacted: false,
                            contacted_by: false,
                        });
                        found.len() - 1
                    });
                let entry = &mut found[index];
                match sender {
                    Some(sender) => {
                        entry.contacted_by = true;
                        entry.title = sender.title;
                        entry.runtime_name = Some(sender.runtime_name);
                    }
                    None => entry.contacted = true,
                }
            };
        for message in &snapshot.messages {
            for block in &message.blocks {
                if let Some(call) = block.agent_call() {
                    if matches!(
                        call.operation,
                        AgentOperation::SendMessage
                            | AgentOperation::SendInput
                            | AgentOperation::FollowUp
                    ) && call.sender.as_deref() == Some(snapshot.conversation.id.as_str())
                    {
                        for target in &call.targets {
                            if !sub_agent_ids.contains(target.conversation_id.as_str()) {
                                record(&mut found, target.conversation_id.clone(), None);
                            }
                        }
                    }
                    continue;
                }
                match block {
                    MessageBlock::Tool {
                        conversation_id: Some(id),
                        ..
                    } if !sub_agent_ids.contains(id.as_str()) => {
                        record(&mut found, id.clone(), None);
                    }
                    MessageBlock::Tool {
                        conversation_id: None,
                        output: Some(output),
                        ..
                    } => {
                        if let Some(id) = delivery::collaboration_conversation(output) {
                            record(&mut found, id, None);
                        }
                    }
                    MessageBlock::Text { text } => {
                        let body = if message.role == MessageRole::User {
                            if let Some((clean, sender)) = agent_message::split(text) {
                                record(&mut found, sender.conversation_id.clone(), Some(sender));
                                clean
                            } else {
                                text.as_str()
                            }
                        } else {
                            text.as_str()
                        };
                        for id in cohub_session_links(body, &snapshot.conversation.runtime_id) {
                            record(&mut found, id, None);
                        }
                    }
                    _ => {}
                }
            }
        }
        let listed = self.listed_sources();
        for entry in &mut found {
            if let Some(source) = listed.get(&entry.conversation_id) {
                entry.title = source.summary.title.display_text().to_owned();
                if let Ok(runtime) = self
                    .resolve_runtime_address(&source.summary.runtime_id)
                    .configured_instance()
                {
                    entry.runtime_name = Some(runtime.name.clone());
                }
            }
        }
        found
    }
}

fn cohub_session_links(text: &str, runtime_id: &str) -> Vec<String> {
    let mut ids = Vec::new();
    let prefix = "cohub://spaces/";
    let mut rest = text;
    while let Some(pos) = rest.find(prefix) {
        let after = &rest[pos + prefix.len()..];
        let token_end = after
            .find(|ch: char| {
                ch.is_whitespace() || matches!(ch, ')' | ']' | '>' | '"' | '\'' | ',' | ';' | '）')
            })
            .unwrap_or(after.len());
        let token = &after[..token_end];
        if let Some((space_id, session_part)) = token.split_once("/sessions/") {
            let session_id = session_part.split('/').next().unwrap_or("");
            if !space_id.is_empty() && !session_id.is_empty() {
                ids.push(format!("{runtime_id}:{space_id}/{session_id}"));
            }
        }
        rest = &after[token_end..];
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{ConversationSummary, ConversationTitle, ToolState};

    #[test]
    fn collaborators_include_tool_conversation_ids_and_cohub_session_links() {
        let mut nonce = [0; 8];
        getrandom::fill(&mut nonce).unwrap();
        let root = std::env::temp_dir().join(format!(
            "velune-cohub-collab-test-{:x}",
            u64::from_le_bytes(nonce)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let app = crate::Application::open(crate::Options {
            home_directory: root.clone(),
            resources_directory: root.clone(),
        })
        .unwrap();
        let snapshot = ConversationSnapshot {
            revision: 1,
            conversation: ConversationSummary {
                initiator: None,
                native_read_state: None,
                id: "cohub-1:sp-a/sess-a".into(),
                runtime_id: "cohub-1".into(),
                title: ConversationTitle::Native("Parent".into()),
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
            resource_id: Some("sp-a/sess-a".into()),
            model_record_key: None,
            run_state: RunState::Idle,
            messages: vec![crate::conversation::Message {
                completed: true,
                id: "m1".into(),
                role: MessageRole::Assistant,
                branch_point: None,
                agent_source: None,
                phase: None,
                delivery: Default::default(),
                timestamp_unix_ms: None,
                timestamp_is_observed: false,
                blocks: vec![
                    MessageBlock::Tool {
                        tool_id: Some("tc1".into()),
                        title: "bash".into(),
                        state: ToolState::Completed,
                        interrupted: false,
                        activity: None,
                        output: None,
                        conversation_id: Some("cohub-1:sp-b/sess-b".into()),
                    },
                    MessageBlock::Text {
                        text: "[打开已创建的会话](cohub://spaces/sp-c/sessions/sess-c)".into(),
                    },
                ],
                turn_settings: None,
                turn_usage: None,
            }],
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
                can_cancel: false,
                can_switch: true,
            },
            follow_up: Default::default(),
            sub_agents: Vec::new(),
            collaborators: Vec::new(),
        };
        let collabs = app.runtime.collaborators(&snapshot);
        assert_eq!(collabs.len(), 2);
        assert_eq!(collabs[0].conversation_id, "cohub-1:sp-b/sess-b");
        assert!(collabs[0].contacted);
        assert_eq!(collabs[1].conversation_id, "cohub-1:sp-c/sess-c");
        assert!(collabs[1].contacted);

        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
}

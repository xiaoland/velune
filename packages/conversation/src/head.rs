use crate::{
    ControlHandoff, ConversationSnapshot, ConversationSummary, InputAccess, MessageRole,
    QueuedMessage, RunState, RuntimeInteraction, TurnOutcome, TurnSettings,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationHead {
    pub conversation: ConversationSummary,
    pub native_conversation_id: String,
    pub context_runtime_id: String,
    pub model_record_key: Option<String>,
    pub run_state: RunState,
    pub native_can_send: bool,
    pub native_can_switch: bool,
    pub native_can_resume: bool,
    pub latest_user_turn_outcome: Option<TurnOutcome>,
    pub input_access: InputAccess,
    pub control_handoff: Option<ControlHandoff>,
    pub pending_interactions: Vec<RuntimeInteraction>,
    pub queue: Vec<QueuedMessage>,
    pub latest_user_message_id: Option<String>,
    pub latest_request: Option<TurnSettings>,
    pub settings: HeadTurnSettings,
}

impl ConversationHead {
    pub fn from_snapshot(snapshot: &ConversationSnapshot) -> Self {
        let mut head = Self::from_native_state(snapshot);
        for message in &snapshot.messages {
            if message.role != MessageRole::User {
                continue;
            }
            head.record_user_turn(&message.id, message.turn_settings.as_ref(), None);
        }
        head
    }

    pub fn from_native_state(snapshot: &ConversationSnapshot) -> Self {
        Self {
            conversation: snapshot.conversation.clone(),
            native_conversation_id: snapshot.conversation.id.clone(),
            context_runtime_id: snapshot.context_runtime_id.clone(),
            model_record_key: snapshot.model_record_key.clone(),
            run_state: snapshot.run_state.clone(),
            native_can_send: snapshot.actions.can_send,
            native_can_switch: snapshot.actions.can_switch,
            native_can_resume: snapshot.follow_up.can_resume,
            latest_user_turn_outcome: snapshot
                .executions
                .records
                .iter()
                .rev()
                .find(|record| record.kind == crate::ExecutionKind::UserTurn)
                .and_then(|record| record.outcome),
            input_access: snapshot.actions.input_access,
            control_handoff: snapshot.follow_up.control_handoff,
            pending_interactions: snapshot.pending_interactions.clone(),
            queue: snapshot.follow_up.queue.clone(),
            latest_user_message_id: None,
            latest_request: None,
            settings: HeadTurnSettings::default(),
        }
    }

    pub fn record_user_turn(
        &mut self,
        id: &str,
        applied: Option<&TurnSettings>,
        requested: Option<&TurnSettings>,
    ) {
        self.latest_user_message_id = Some(id.to_owned());
        self.latest_request = requested.cloned();
        let mut applied = applied.cloned().unwrap_or_default();
        applied
            .runtime_id
            .get_or_insert_with(|| self.context_runtime_id.clone());
        self.settings
            .record_requested(applied, requested, &self.context_runtime_id);
    }

    pub fn record_unattributed_user_turn(&mut self, id: &str, requested: Option<&TurnSettings>) {
        self.latest_user_message_id = Some(id.to_owned());
        self.latest_request = requested.cloned();
        self.settings.latest_runtime_id = None;
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeadTurnSettings {
    pub latest_runtime_id: Option<String>,
    pub runtimes: BTreeMap<String, RuntimeTurnSettings>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeTurnSettings {
    pub latest: TurnSettings,
    pub latest_model: Option<TurnSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested: Option<TurnSettings>,
}

impl HeadTurnSettings {
    pub fn record(&mut self, settings: TurnSettings, context_runtime_id: &str) {
        self.record_requested(settings, None, context_runtime_id);
    }

    fn record_requested(
        &mut self,
        mut applied: TurnSettings,
        requested: Option<&TurnSettings>,
        context_runtime_id: &str,
    ) {
        applied
            .runtime_id
            .get_or_insert_with(|| context_runtime_id.to_owned());
        let mut settings =
            TurnSettings::effective(Some(&applied), requested).expect("applied settings");
        let runtime_id = settings
            .runtime_id
            .get_or_insert_with(|| context_runtime_id.to_owned())
            .clone();
        self.latest_runtime_id = Some(runtime_id.clone());
        let has_model = settings.model.is_some() || settings.model_selection.is_some();
        match self.runtimes.entry(runtime_id) {
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let entry = entry.get_mut();
                entry.latest_model = if has_model {
                    Some(settings.clone())
                } else {
                    entry.latest_model.take()
                };
                entry.latest = settings;
                entry.requested = requested.cloned();
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(RuntimeTurnSettings {
                    latest_model: has_model.then(|| settings.clone()),
                    latest: settings,
                    requested: requested.cloned(),
                });
            }
        }
    }

    pub fn recall_window_requests(&mut self, window: Self) {
        for (id, turn) in window.runtimes {
            let Some(native) = self.runtimes.get_mut(&id) else {
                continue;
            };
            if let Some(requested) = turn.requested {
                native.latest = TurnSettings::effective(Some(&native.latest), Some(&requested))
                    .expect("native settings");
                native.requested = Some(requested);
            }
            if native.latest.model.is_some() || native.latest.model_selection.is_some() {
                native.latest_model = Some(native.latest.clone());
            } else if turn.latest_model.is_some() {
                native.latest_model = turn.latest_model;
            }
        }
    }

    pub fn latest(&self, runtime_id: &str) -> Option<&TurnSettings> {
        self.runtimes.get(runtime_id).map(|turn| &turn.latest)
    }

    pub fn composer_settings(&self, runtime_id: &str) -> Vec<TurnSettings> {
        let Some(turn) = self.runtimes.get(runtime_id) else {
            return Vec::new();
        };
        let older_model = turn
            .latest_model
            .as_ref()
            .filter(|_| turn.latest.model.is_none() && turn.latest.model_selection.is_none());
        older_model
            .into_iter()
            .chain(std::iter::once(&turn.latest))
            .cloned()
            .collect()
    }
}

impl TurnSettings {
    pub fn effective(native: Option<&Self>, requested: Option<&Self>) -> Option<Self> {
        if requested.is_none() && native.is_none() {
            return None;
        }
        let pick =
            |native: Option<&String>, requested: Option<&String>| native.or(requested).cloned();
        let model_source = native
            .filter(|settings| settings.model.is_some() || settings.model_selection.is_some())
            .or(requested);
        Some(Self {
            runtime_id: pick(
                native.and_then(|n| n.runtime_id.as_ref()),
                requested.and_then(|r| r.runtime_id.as_ref()),
            ),
            model: model_source.and_then(|settings| settings.model.clone()),
            effort: pick(
                native.and_then(|n| n.effort.as_ref()),
                requested.and_then(|r| r.effort.as_ref()),
            ),
            permission_mode: pick(
                native.and_then(|n| n.permission_mode.as_ref()),
                requested.and_then(|r| r.permission_mode.as_ref()),
            ),
            model_selection: model_source.and_then(|settings| settings.model_selection.clone()),
            model_provider: model_source.and_then(|settings| settings.model_provider.clone()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModelSelection;

    #[test]
    fn turn_model_pair_preserves_incomplete_native_record() {
        let requested = TurnSettings {
            model: Some("requested name".into()),
            model_selection: Some(ModelSelection::Managed {
                model_record_key: "requested".into(),
            }),
            effort: Some("high".into()),
            ..Default::default()
        };
        for native in [
            TurnSettings {
                model: Some("native name".into()),
                ..Default::default()
            },
            TurnSettings {
                model_selection: Some(ModelSelection::Native {
                    provider_id: None,
                    model_id: "native-id".into(),
                }),
                ..Default::default()
            },
        ] {
            let effective = TurnSettings::effective(Some(&native), Some(&requested)).unwrap();
            assert_eq!(
                (effective.model, effective.model_selection),
                (native.model, native.model_selection)
            );
            assert_eq!(effective.effort.as_deref(), Some("high"));
        }
        let native = TurnSettings {
            effort: Some("off".into()),
            ..Default::default()
        };
        assert_eq!(
            TurnSettings::effective(Some(&native), Some(&requested)),
            Some(TurnSettings {
                effort: native.effort,
                ..requested
            })
        );
    }

    #[test]
    fn recorded_settings_take_precedence_over_a_conflicting_request() {
        let native = TurnSettings {
            model: Some("observed-model".into()),
            model_selection: Some(ModelSelection::Native {
                provider_id: Some("observed-provider".into()),
                model_id: "observed-model".into(),
            }),
            effort: Some("off".into()),
            ..Default::default()
        };
        let request = TurnSettings {
            model: Some("requested-model".into()),
            model_selection: Some(ModelSelection::Managed {
                model_record_key: "requested".into(),
            }),
            effort: Some("high".into()),
            permission_mode: Some("requested-mode".into()),
            ..Default::default()
        };
        assert_eq!(
            TurnSettings::effective(Some(&native), Some(&request)),
            Some(TurnSettings {
                permission_mode: request.permission_mode,
                ..native
            })
        );
    }
}

use super::{runtime_address::RuntimeAddress, *};
use crate::config::{ComposerChoices, RuntimeComposerChoices};
use crate::conversation::{ConversationSnapshot, Message, MessageBlock, MessageRole, TurnSettings};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum TurnKey {
    Message {
        source_id: String,
        message_id: String,
    },
    Legacy {
        ordinal: usize,
        digest: String,
    },
    UnresolvedLegacy {
        ordinal: usize,
        digest: String,
    },
}

pub(crate) type TurnRequests = BTreeMap<String, BTreeMap<TurnKey, TurnSettings>>;

pub(super) fn stable_turn_key(
    kind: RuntimeKind,
    source: &str,
    message_id: &str,
) -> Option<TurnKey> {
    let stable = match kind {
        RuntimeKind::Codex166 => !message_id.is_empty(),
        RuntimeKind::ClaudeCode => {
            message_id.len() == 36
                && message_id.bytes().enumerate().all(|(index, byte)| {
                    if matches!(index, 8 | 13 | 18 | 23) {
                        byte == b'-'
                    } else {
                        byte.is_ascii_hexdigit()
                    }
                })
        }
        RuntimeKind::Pi => message_id.starts_with("pi:"),
        RuntimeKind::Cohub => message_id.starts_with("cohub-user:"),
        RuntimeKind::Acp | RuntimeKind::Devin => message_id
            .strip_prefix("acp:")
            .is_some_and(|id| id.ends_with(":message")),
        RuntimeKind::DeepSeek => message_id.starts_with("deepseek-user:"),
    };
    stable.then(|| TurnKey::Message {
        source_id: source.to_owned(),
        message_id: message_id.to_owned(),
    })
}

fn text_digest(blocks: &[MessageBlock]) -> String {
    let mut hash = Sha256::new();
    for block in blocks {
        if let MessageBlock::Text { text } = block {
            hash.update(text.as_bytes());
            hash.update([0]);
        }
    }
    format!("{:x}", hash.finalize())[..16].to_owned()
}

pub(super) fn user_messages(snapshot: &ConversationSnapshot) -> impl Iterator<Item = &Message> {
    snapshot
        .messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
}

pub(super) fn resolve_legacy_turn_requests(
    snapshot: &ConversationSnapshot,
    records: &BTreeMap<TurnKey, TurnSettings>,
    key_for: impl Fn(&Message) -> Option<TurnKey>,
) -> Vec<(TurnKey, TurnKey)> {
    if !records
        .keys()
        .any(|key| !matches!(key, TurnKey::Message { .. }))
    {
        return Vec::new();
    }
    let users: Vec<_> = user_messages(snapshot).collect();
    records
        .keys()
        .filter_map(|key| {
            let (ordinal, digest) = match key {
                TurnKey::Message { .. } => return None,
                TurnKey::Legacy { ordinal, digest }
                | TurnKey::UnresolvedLegacy { ordinal, digest } => (*ordinal, digest),
            };
            let resolved = users
                .get(ordinal)
                .filter(|message| text_digest(&message.blocks) == *digest)
                .and_then(|message| key_for(message))
                .unwrap_or_else(|| TurnKey::UnresolvedLegacy {
                    ordinal,
                    digest: digest.clone(),
                });
            (*key != resolved).then(|| (key.clone(), resolved))
        })
        .collect()
}

impl CoreRuntime {
    pub(super) fn turn_key(&self, conversation: &ConversationSummary, id: &str) -> Option<TurnKey> {
        if let Some(link) = self
            .conversation_links
            .iter()
            .find(|link| link.id == conversation.id)
        {
            let (index, id) = super::editing::segment_message_id(id, link.segments.len())?;
            let segment = &link.segments[index];
            return stable_turn_key(segment.runtime_type_id, &segment.native_conversation_id, id);
        }
        let runtime = self
            .resolve_runtime_address(&conversation.runtime_id)
            .configured_instance()
            .ok()?;
        stable_turn_key(runtime.type_id, &conversation.id, id)
    }

    pub(super) fn pending_legacy_turn_requests(&self, id: &str) -> BTreeMap<TurnKey, TurnSettings> {
        self.turn_requests_for(id)
            .into_iter()
            .flatten()
            .filter(|(key, _)| matches!(key, TurnKey::Legacy { .. }))
            .map(|(key, settings)| (key.clone(), settings.clone()))
            .collect()
    }

    pub(super) fn saved_turn_request(
        &self,
        conversation: &ConversationSummary,
        message_id: &str,
    ) -> Option<&TurnSettings> {
        self.turn_requests_for(&conversation.id)?
            .get(&self.turn_key(conversation, message_id)?)
    }

    fn observed_turn_requests(&self) -> &TurnRequests {
        self.pending_turn_requests
            .as_ref()
            .unwrap_or_else(|| self.turn_requests.records())
    }

    pub(super) fn turn_requests_for(&self, id: &str) -> Option<&BTreeMap<TurnKey, TurnSettings>> {
        self.observed_turn_requests().get(id)
    }

    pub(super) fn complete_legacy_turn_requests(
        &mut self,
        id: &str,
        resolutions: Vec<(TurnKey, TurnKey)>,
    ) {
        if resolutions.is_empty() || self.client_baseline.is_some() {
            return;
        }
        let mut next = self.observed_turn_requests().clone();
        let Some(kept) = next.get_mut(id) else {
            return;
        };
        for (old, identity) in resolutions {
            let Some(settings) = kept.remove(&old) else {
                continue;
            };
            match kept.entry(identity) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(settings);
                }
                std::collections::btree_map::Entry::Occupied(entry) if entry.get() != &settings => {
                    let unresolved = match old {
                        TurnKey::Legacy { ordinal, digest } => {
                            TurnKey::UnresolvedLegacy { ordinal, digest }
                        }
                        key => key,
                    };
                    kept.entry(unresolved).or_insert(settings);
                }
                _ => {}
            }
        }
        self.pending_turn_requests = Some(next);
        self.commit_pending_turn_requests();
    }

    pub(super) fn recall_turn_requests(&mut self, snapshot: &ConversationSnapshot) {
        let Some(kept) = self.turn_requests_for(&snapshot.conversation.id) else {
            return;
        };
        if matches!(self.session.active_state, ActiveState::History(_))
            && self.session.history_window.is_none()
        {
            let resolutions = resolve_legacy_turn_requests(snapshot, kept, |message| {
                self.turn_key(&snapshot.conversation, &message.id)
            });
            if self.client_baseline.is_some() {
                let recalled: Vec<_> = resolutions
                    .into_iter()
                    .filter_map(|(legacy, identity)| {
                        if kept.contains_key(&identity) {
                            return None;
                        }
                        let TurnKey::Message { message_id, .. } = identity else {
                            return None;
                        };
                        Some((message_id, kept.get(&legacy)?.clone()))
                    })
                    .collect();
                for (message_id, settings) in recalled {
                    self.session
                        .transcript_projection
                        .recall_request(&message_id, settings);
                }
            } else {
                self.complete_legacy_turn_requests(&snapshot.conversation.id, resolutions);
            }
        }
        let recalled: Vec<_> = user_messages(snapshot)
            .filter_map(|message| {
                let settings = self.saved_turn_request(&snapshot.conversation, &message.id)?;
                Some((message.id.as_str(), settings.clone()))
            })
            .collect();
        for (id, settings) in recalled {
            self.session
                .transcript_projection
                .recall_request(id, settings);
        }
    }

    pub(super) fn keep_turn_requests(&mut self, snapshot: &ConversationSnapshot) {
        if self.client_baseline.is_some() {
            return;
        }
        let requested = self.session.transcript_projection.requested();
        let previous = self.turn_requests_for(&snapshot.conversation.id);
        let updates: Vec<_> = user_messages(snapshot)
            .filter_map(|message| {
                let settings = requested.get(&message.id)?;
                let key = self.turn_key(&snapshot.conversation, &message.id)?;
                (previous.and_then(|records| records.get(&key)) != Some(settings))
                    .then(|| (key, settings.clone()))
            })
            .collect();
        if !updates.is_empty() {
            let mut next = self.observed_turn_requests().clone();
            next.entry(snapshot.conversation.id.clone())
                .or_default()
                .extend(updates);
            self.pending_turn_requests = Some(next);
        }
        self.commit_pending_turn_requests();
    }

    fn commit_pending_turn_requests(&mut self) {
        let Some(next) = &self.pending_turn_requests else {
            return;
        };
        if self.turn_requests.records() != next {
            match self.repository.store_turn_requests(next) {
                Ok(committed) => self.turn_requests = committed,
                Err(error) => {
                    tracing::warn!(target:"velune_application",event="turn_requests_store_failed",detail=%error);
                    return;
                }
            }
        }
        self.pending_turn_requests = None;
    }

    pub(crate) fn composer_choices(&self) -> Result<ComposerChoices, RuntimeError> {
        Ok(self.composer_choices.clone())
    }

    pub(crate) fn set_runtime_composer_choices(
        &mut self,
        choices: RuntimeComposerChoices,
    ) -> Result<(), RuntimeError> {
        let kind = match self.resolve_runtime_address(&choices.runtime_id) {
            RuntimeAddress::Configured(instance) => instance.instance().type_id,
            RuntimeAddress::CohubAgent(agent) => {
                agent.require_available()?.account.instance().type_id
            }
            RuntimeAddress::Unknown(id) => {
                return Err(super::browsing::unknown_runtime_instance(id));
            }
        };
        if kind != choices.runtime_type {
            return Err(RuntimeError::classified_invalid(
                "运行时类型已改变，请刷新后重选".into(),
                velune_application_api::FailureClass::Stale,
            ));
        }
        let mut next = self.composer_choices.clone();
        next.runtimes
            .retain(|kept| kept.runtime_id != choices.runtime_id);
        if !choices.last_chosen.is_empty() {
            next.runtimes.push(choices);
            next.runtimes
                .sort_by(|a, b| a.runtime_id.cmp(&b.runtime_id));
        }
        self.store_composer_choices(next)
    }

    fn store_composer_choices(&mut self, next: ComposerChoices) -> Result<(), RuntimeError> {
        if next != self.composer_choices {
            if self.client_baseline.is_none() {
                self.repository.store_composer_choices(&next)?;
            }
            self.composer_choices = next;
        }
        Ok(())
    }

    pub(super) fn discard_conversation_choices(&mut self, conversation_id: &str) {
        if self
            .composer_choices
            .conversations
            .iter()
            .any(|intent| intent.conversation_id == conversation_id)
        {
            let mut next = self.composer_choices.clone();
            next.conversations
                .retain(|intent| intent.conversation_id != conversation_id);
            self.commit_choice_cleanup(next);
        }
        if self.client_baseline.is_none() && self.turn_requests_for(conversation_id).is_some() {
            let mut next = self.observed_turn_requests().clone();
            next.remove(conversation_id);
            self.pending_turn_requests = Some(next);
            self.commit_pending_turn_requests();
        }
    }

    pub(super) fn discard_runtime_choices(&mut self, runtime_id: &str) {
        let mut next: ComposerChoices = self.composer_choices.clone();
        next.runtimes.retain(|kept| kept.runtime_id != runtime_id);
        for intent in &mut next.conversations {
            intent
                .choices
                .retain(|choice| choice.runtime_id != runtime_id);
            if intent.runtime_id.as_deref() == Some(runtime_id) {
                intent.runtime_id = None;
            }
        }
        next.conversations
            .retain(|intent| intent.runtime_id.is_some() || !intent.choices.is_empty());
        self.commit_choice_cleanup(next);
    }

    fn commit_choice_cleanup(&mut self, next: ComposerChoices) {
        if let Err(error) = self.store_composer_choices(next) {
            tracing::warn!(target:"velune_application",event="composer_choices_store_failed",detail=%error);
        }
    }
}

#[cfg(test)]
mod ws_effect_tests {
    use super::*;
    use crate::config::TurnChoice;
    use velune_test_support::TempRoot;

    #[test]
    fn ws_effect_keeps_choices_when_cleanup_commit_fails() {
        let root = TempRoot::new("ws-effect-cleanup");
        let home = root.dir("app");
        let choices = ComposerChoices {
            conversations: Vec::new(),
            runtimes: vec![RuntimeComposerChoices {
                runtime_id: "removed-runtime".into(),
                runtime_type: RuntimeKind::Codex166,
                last_chosen: TurnChoice {
                    model: Some(crate::ModelSelection::Native {
                        provider_id: None,
                        model_id: "original".into(),
                    }),
                    ..Default::default()
                },
            }],
        };
        crate::repository::Repository::open(&home)
            .unwrap()
            .0
            .store_composer_choices(&choices)
            .unwrap();
        let mut app = crate::Application::open(RuntimeOptions {
            home_directory: home.clone(),
            resources_directory: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../agent-runtime/resources"),
        })
        .unwrap();
        let obstruction =
            crate::repository::commit_failure_path(&home.join("composer-choices.json"));
        std::fs::create_dir(&obstruction).unwrap();
        app.runtime.discard_runtime_choices("removed-runtime");
        assert_eq!(app.runtime.composer_choices().unwrap(), choices);
        std::fs::remove_dir(obstruction).unwrap();
        app.runtime.discard_runtime_choices("removed-runtime");
        assert_eq!(
            app.runtime.composer_choices().unwrap(),
            ComposerChoices::default()
        );
        assert_eq!(
            app.runtime.repository.load_composer_choices().unwrap(),
            ComposerChoices::default()
        );
    }
}

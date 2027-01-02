use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

// Views are short-lived on remote clients. Preserve a generous recent-write
// window per input across restarts without retaining every previous launch.
const MAX_WRITE_RECEIPTS_PER_INPUT: usize = 32;

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct DraftRecords {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    updated: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    writes: Vec<WriteReceipt>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    native: BTreeMap<String, NativeReceipt>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) origins: BTreeMap<String, super::scope::DraftOrigin>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) submissions: BTreeMap<String, super::submission::DeliveryRecord>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) retired_submissions: BTreeMap<String, super::submission::RetiredSubmission>,
}

impl DraftRecords {
    pub(super) fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteReceipt {
    input_id: String,
    view: String,
    expected: Option<u64>,
    digest: String,
    saved_revision: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeReceipt {
    runtime_id: String,
    title: Option<String>,
    fingerprint: String,
    following: Option<FollowedInput>,
    eligible: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FollowedInput {
    id: String,
    revision: u64,
    binding_revision: u64,
}

pub(crate) struct NativeDraftObservation {
    pub conversation_id: String,
    pub runtime_id: String,
    pub title: Option<String>,
    pub text: Option<String>,
    pub eligible: bool,
}

pub(super) fn nonempty(content: &ComposerInputContent) -> bool {
    !content.text.is_empty() || !content.attachments.is_empty()
}

fn digest(content: &ComposerInputContent) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(content).expect("serializable input"))
    )
}

pub(super) fn timestamp() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

impl Stored {
    pub(super) fn save_input(
        &mut self,
        input_id: String,
        expected: Option<u64>,
        content: ComposerInputContent,
        view: &str,
    ) -> Result<(), Error> {
        let digest = digest(&content);
        let prior = self
            .drafts
            .writes
            .iter()
            .find(|write| write.input_id == input_id && write.view == view);
        if prior.is_some_and(|write| write.expected == expected && write.digest == digest) {
            return Ok(());
        }
        let saved_revision = if let Some(position) = self
            .state
            .inputs
            .iter()
            .position(|input| input.id == input_id)
        {
            let current = &self.state.inputs[position];
            let continued = !view.is_empty()
                && prior.is_some_and(|write| write.saved_revision == current.revision);
            let changed = current.content != content;
            if changed {
                if expected != Some(current.revision) && !continued && nonempty(&current.content) {
                    let context = self
                        .input_binding(&input_id)
                        .map(|binding| binding.context.clone())
                        .or_else(|| {
                            let submission = self
                                .drafts
                                .submissions
                                .values()
                                .find(|record| record.holds(&input_id));
                            self.recorded_draft_context(&input_id, submission)
                        });
                    self.retain_draft(identity(), current.content.clone(), context, false);
                }
                let current = &mut self.state.inputs[position];
                current.content = content;
                current.revision = current
                    .revision
                    .checked_add(1)
                    .ok_or_else(|| Error::invalid("输入修订已达上限"))?;
            }
            if changed || continued {
                self.state.inputs[position].revision
            } else {
                0
            }
        } else if expected.is_none() {
            self.state.inputs.push(ComposerInput {
                id: input_id.clone(),
                revision: 1,
                content,
            });
            1
        } else {
            return Err(Error::invalid("composer input does not exist"));
        };
        self.drafts
            .writes
            .retain(|write| write.input_id != input_id || write.view != view);
        self.drafts.writes.push(WriteReceipt {
            input_id,
            view: view.into(),
            expected,
            digest,
            saved_revision,
        });
        Ok(())
    }

    pub(super) fn select_draft(
        &mut self,
        context: ComposerContextKey,
        input_id: String,
        revision: u64,
    ) -> Result<(), Error> {
        if self
            .state
            .bindings
            .iter()
            .any(|binding| binding.context == context && binding.input_id == input_id)
        {
            return Ok(());
        }
        self.check_draft_binding(&input_id, &context, true)?;
        if !self
            .state
            .inputs
            .iter()
            .any(|input| input.id == input_id && nonempty(&input.content))
            || self
                .state
                .bindings
                .iter()
                .any(|binding| binding.input_id == input_id)
        {
            return Err(
                Failure::new(FailureClass::Stale, "草稿已在另一端切换，当前输入已保留").into(),
            );
        }
        self.state
            .bindings
            .retain(|binding| binding.context != context);
        self.state.bindings.push(ComposerInputBinding {
            context,
            input_id,
            revision,
        });
        Ok(())
    }

    pub(super) fn remove_followed_draft(&mut self, context: &ComposerContextKey) {
        let Some(receipt) = self.drafts.native.get_mut(context.conversation_id()) else {
            return;
        };
        receipt.following = None;
        receipt.eligible = false;
    }

    pub(super) fn prune_draft_records(&mut self) {
        let live: BTreeSet<_> = self
            .state
            .inputs
            .iter()
            .map(|input| input.id.as_str())
            .collect();
        self.drafts
            .updated
            .retain(|id, _| live.contains(id.as_str()));
        self.drafts
            .origins
            .retain(|id, _| live.contains(id.as_str()));
        let mut counts = BTreeMap::<String, usize>::new();
        // Receipts are appended on saves, so traverse newest first.
        self.drafts.writes.reverse();
        self.drafts.writes.retain(|write| {
            if !live.contains(write.input_id.as_str()) {
                return false;
            }
            let count = counts.entry(write.input_id.clone()).or_default();
            *count += 1;
            *count <= MAX_WRITE_RECEIPTS_PER_INPUT
        });
        self.drafts.writes.reverse();
    }

    pub(super) fn reconcile_drafts(&mut self, previous: &Stored) {
        self.prune_draft_records();
        let now = timestamp();
        let mut detached = Vec::new();
        for input in &self.state.inputs {
            let changed =
                previous.state.inputs.iter().find(|old| old.id == input.id) != Some(input);
            let unbound = if self.input_binding(&input.id).is_some() {
                self.drafts.origins.remove(&input.id);
                false
            } else if let Some(binding) = previous.input_binding(&input.id) {
                if nonempty(&input.content) {
                    detached.push((input.id.clone(), binding.context.clone()));
                }
                true
            } else {
                false
            };
            if changed || unbound {
                self.drafts.updated.insert(input.id.clone(), now);
            }
        }
        for (id, context) in detached {
            self.record_detached_draft(&id, &context);
        }
        for (conversation, receipt) in &mut self.drafts.native {
            if let Some(follow) = &receipt.following {
                let bound = self.state.bindings.iter().any(|binding| {
                    binding.context.conversation_id() == conversation
                        && binding.input_id == follow.id
                        && binding.revision == follow.binding_revision
                });
                let unchanged = self
                    .state
                    .inputs
                    .iter()
                    .any(|input| input.id == follow.id && input.revision == follow.revision);
                let shared = self
                    .state
                    .bindings
                    .iter()
                    .filter(|binding| binding.input_id == follow.id)
                    .count()
                    > 1;
                if !bound || !unchanged || shared {
                    receipt.following = None;
                }
            }
        }
    }

    pub(super) fn snapshot(&self) -> ComposerInputState {
        let mut state = self.state.clone();
        let mut entries = Vec::new();
        for input in &state.inputs {
            if !nonempty(&input.content) {
                continue;
            }
            let submission = self
                .drafts
                .submissions
                .values()
                .find(|record| record.holds(&input.id));
            if submission.is_some_and(|record| record.holds_unselectable(&input.id)) {
                continue;
            }
            let native = self.drafts.native.iter().find(|(_, receipt)| {
                receipt.eligible
                    && receipt
                        .following
                        .as_ref()
                        .is_some_and(|follow| follow.id == input.id)
            });
            let (context, source, conversation_title, action) =
                if let Some((conversation, receipt)) = native {
                    (
                        Some(ComposerContextKey::Conversation {
                            owner_id: state.owner_id.clone(),
                            conversation_id: conversation.clone(),
                        }),
                        ComposerDraftSource::Codex,
                        receipt.title.clone(),
                        ComposerDraftAction::OpenConversation {
                            runtime_id: receipt.runtime_id.clone(),
                            conversation_id: conversation.clone(),
                        },
                    )
                } else if self.input_binding(&input.id).is_none() {
                    let unknown = submission.is_some()
                        || self
                            .drafts
                            .origins
                            .get(&input.id)
                            .is_some_and(|origin| origin.outcome_unknown);
                    (
                        self.recorded_draft_context(&input.id, submission),
                        if unknown {
                            ComposerDraftSource::SubmissionUnknown
                        } else {
                            ComposerDraftSource::Retained
                        },
                        None,
                        ComposerDraftAction::BindInput {
                            input_id: input.id.clone(),
                        },
                    )
                } else {
                    continue;
                };
            let text = input
                .content
                .text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let summary = if text.is_empty() {
                input
                    .content
                    .attachments
                    .iter()
                    .map(|file| file.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                text
            };
            entries.push(ComposerDraftEntry {
                input_id: input.id.clone(),
                source,
                conversation_id: match &context {
                    Some(ComposerContextKey::Conversation {
                        conversation_id, ..
                    }) => Some(conversation_id.clone()),
                    _ => None,
                },
                context,
                conversation_title,
                summary: summary.chars().take(120).collect(),
                updated_at_unix_ms: self.drafts.updated.get(&input.id).copied().unwrap_or(0),
                action,
            });
        }
        entries.sort_by(|a, b| {
            b.updated_at_unix_ms
                .cmp(&a.updated_at_unix_ms)
                .then_with(|| a.input_id.cmp(&b.input_id))
        });
        state.drafts = entries;
        state
    }
}

impl ComposerInputs {
    pub(crate) fn native_draft_conversations(&self) -> Vec<(String, String)> {
        self.stored
            .drafts
            .native
            .iter()
            .map(|(id, receipt)| (receipt.runtime_id.clone(), id.clone()))
            .collect()
    }

    pub(crate) fn observe_native_drafts(
        &mut self,
        observations: Vec<NativeDraftObservation>,
    ) -> Result<(), Error> {
        if observations.is_empty() {
            return Ok(());
        }
        let mut next = self.stored.as_ref().clone();
        let revision = next
            .state
            .revision
            .checked_add(1)
            .ok_or_else(|| Error::invalid("共享输入修订已达上限"))?;
        for observation in observations {
            next.observe_native_draft(observation, revision)?;
        }
        if next.state != self.stored.state || next.drafts != self.stored.drafts {
            next.state.revision = revision;
            self.publish(next)?;
        }
        Ok(())
    }
}

impl Stored {
    fn observe_native_draft(
        &mut self,
        observed: NativeDraftObservation,
        revision: u64,
    ) -> Result<(), Error> {
        let NativeDraftObservation {
            conversation_id,
            runtime_id,
            title,
            text,
            eligible,
        } = observed;
        let Some(text) = text.filter(|_| eligible) else {
            if let Some(receipt) = self.drafts.native.get_mut(&conversation_id) {
                receipt.eligible = eligible;
                if !eligible && let Some(follow) = receipt.following.take() {
                    // Exclusion is a catalog change, not a user dismissal.
                    receipt.fingerprint.clear();
                    if let Some(input) =
                        self.state.inputs.iter_mut().find(|input| {
                            input.id == follow.id && input.revision == follow.revision
                        })
                    {
                        input.content = Default::default();
                        input.revision = input
                            .revision
                            .checked_add(1)
                            .ok_or_else(|| Error::invalid("输入修订已达上限"))?;
                    }
                }
            }
            return Ok(());
        };
        let content = ComposerInputContent {
            text,
            attachments: vec![],
        };
        let fingerprint = digest(&content);
        let prior = self.drafts.native.get(&conversation_id);
        let mut following = prior.and_then(|prior| prior.following.clone());
        if prior.is_none_or(|prior| prior.fingerprint != fingerprint) {
            let context = ComposerContextKey::Conversation {
                owner_id: self.state.owner_id.clone(),
                conversation_id: conversation_id.clone(),
            };
            let binding = self
                .state
                .bindings
                .iter()
                .find(|binding| binding.context == context)
                .cloned();
            if let Some(binding) = binding {
                let shared = self
                    .state
                    .bindings
                    .iter()
                    .filter(|other| other.input_id == binding.input_id)
                    .count()
                    > 1;
                if shared {
                    following = None;
                    // Unshare an empty input before importing session-specific text.
                    if nonempty(&content)
                        && self
                            .state
                            .inputs
                            .iter()
                            .any(|input| input.id == binding.input_id && !nonempty(&input.content))
                    {
                        let input = ComposerInput {
                            id: identity(),
                            revision: 1,
                            content,
                        };
                        following = Some(FollowedInput {
                            id: input.id.clone(),
                            revision: 1,
                            binding_revision: revision,
                        });
                        let binding = self
                            .state
                            .bindings
                            .iter_mut()
                            .find(|binding| binding.context == context)
                            .expect("existing binding");
                        binding.input_id = input.id.clone();
                        binding.revision = revision;
                        self.state.inputs.push(input);
                    }
                } else {
                    let input = self
                        .state
                        .inputs
                        .iter_mut()
                        .find(|input| input.id == binding.input_id)
                        .expect("bound input");
                    if following.is_some() || !nonempty(&input.content) {
                        if input.content != content {
                            input.content = content.clone();
                            input.revision = input
                                .revision
                                .checked_add(1)
                                .ok_or_else(|| Error::invalid("输入修订已达上限"))?;
                        }
                        following = nonempty(&content).then(|| FollowedInput {
                            id: input.id.clone(),
                            revision: input.revision,
                            binding_revision: binding.revision,
                        });
                    }
                }
            } else if nonempty(&content) {
                let input = ComposerInput {
                    id: identity(),
                    revision: 1,
                    content,
                };
                following = Some(FollowedInput {
                    id: input.id.clone(),
                    revision: input.revision,
                    binding_revision: revision,
                });
                self.state.bindings.push(ComposerInputBinding {
                    context,
                    input_id: input.id.clone(),
                    revision,
                });
                self.state.inputs.push(input);
            }
        }
        self.drafts.native.insert(
            conversation_id,
            NativeReceipt {
                runtime_id,
                title,
                fingerprint,
                following,
                eligible,
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_receipts_are_bounded_per_input_and_pruned_for_removed_inputs() {
        let home = tempfile::tempdir().unwrap();
        let mut store = ComposerInputs::open(home.path()).unwrap();
        let id = store.stored.state.bindings[0].input_id.clone();
        let recent_view = "recent-view";
        let recent_save = ComposerInputOperation::Save {
            input_id: id.clone(),
            expected_revision: Some(1),
            content: ComposerInputContent {
                text: "recent".into(),
                attachments: vec![],
            },
        };
        for index in 0..MAX_WRITE_RECEIPTS_PER_INPUT * 3 {
            let revision = store.stored.state.inputs[0].revision;
            let view = format!("view-{index}");
            for edit in 0..2 {
                let save = ComposerInputOperation::Save {
                    input_id: id.clone(),
                    expected_revision: Some(revision),
                    content: ComposerInputContent {
                        text: format!("write {index}, edit {edit}"),
                        attachments: vec![],
                    },
                };
                let state = store.operate_as(save, &view).unwrap();
                assert!(state.drafts.is_empty());
                assert!(store.stored.drafts.writes.len() <= MAX_WRITE_RECEIPTS_PER_INPUT);
            }
        }
        store.operate_as(recent_save.clone(), recent_view).unwrap();
        let revision = store.stored.state.inputs[0].revision;
        store
            .operate_as(
                ComposerInputOperation::Save {
                    input_id: id.clone(),
                    expected_revision: Some(revision),
                    content: ComposerInputContent {
                        text: "another view".into(),
                        attachments: vec![],
                    },
                },
                "another-view",
            )
            .unwrap();
        drop(store);
        let mut store = ComposerInputs::open(home.path()).unwrap();
        let before = store.stored.snapshot();
        assert_eq!(store.operate_as(recent_save, recent_view).unwrap(), before);
        assert_eq!(
            store.stored.drafts.writes.len(),
            MAX_WRITE_RECEIPTS_PER_INPUT
        );
        let mut removed = store.stored.as_ref().clone();
        removed.state.inputs.retain(|input| input.id != id);
        removed.prune_draft_records();
        assert!(removed.drafts.writes.is_empty());
        assert!(!removed.drafts.updated.contains_key(&id));
    }
}

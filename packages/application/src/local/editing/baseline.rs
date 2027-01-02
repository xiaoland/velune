use super::*;
use crate::conversation::{
    InputContentEvidence, MessageIdentityConfirmation, confirmed_message_id,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::local) struct EditRevision {
    conversation: String,
    users: Vec<UserVersion>,
    target: Option<String>,
    fork: bool,
}

impl std::str::FromStr for EditRevision {
    type Err = RuntimeError;

    fn from_str(token: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(token).map_err(|_| edit_history_changed("edit_baseline"))
    }
}

fn user_messages(messages: &[Message]) -> impl Iterator<Item = &Message> {
    messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct UserVersion {
    id: String,
    content: InputContentEvidence,
}

impl UserVersion {
    fn id<'a>(&'a self, confirmations: &'a [MessageIdentityConfirmation]) -> &'a str {
        confirmed_message_id(&self.id, confirmations)
    }

    fn matches(&self, other: &Self, confirmations: &[MessageIdentityConfirmation]) -> bool {
        self.id(confirmations) == other.id(confirmations)
            && self.content.matches(&other.content, true)
    }
}

pub(super) fn user_versions(messages: &[Message]) -> Vec<UserVersion> {
    user_messages(messages)
        .map(|message| UserVersion {
            id: message.id.clone(),
            content: message.input_content_evidence(),
        })
        .collect()
}

pub(super) fn same_user_versions(
    before: &[UserVersion],
    after: &[UserVersion],
    confirmations: &[MessageIdentityConfirmation],
) -> bool {
    before.len() == after.len()
        && before
            .iter()
            .zip(after)
            .all(|(old, new)| old.matches(new, confirmations))
}

fn ends_with_users(
    before: &[UserVersion],
    after: &[UserVersion],
    confirmations: &[MessageIdentityConfirmation],
) -> bool {
    after.len() >= before.len()
        && same_user_versions(before, &after[after.len() - before.len()..], confirmations)
}

pub(super) fn edit_history_changed(phase: &'static str) -> RuntimeError {
    let mut failure = crate::Failure::new(
        crate::FailureClass::Stale,
        "会话已在编辑期间改变，请核对当前历史后再确认提交。",
    )
    .with_code("edit_history_changed");
    failure.phase = phase.into();
    RuntimeError::from(failure)
}

pub(super) fn native_edit_message(message: &&Message) -> bool {
    let native_id = message
        .id
        .strip_prefix("segment-")
        .and_then(|id| id.split_once(':'))
        .filter(|(index, _)| {
            index
                .parse::<usize>()
                .is_ok_and(|value| value.to_string() == *index)
        })
        .map_or(message.id.as_str(), |(_, native)| native);
    if message.role != MessageRole::System {
        return true;
    }
    !(native_id.starts_with("pi-diagnostic-")
        || ((native_id.starts_with("velune-handoff-compaction:")
            || native_id.starts_with("pi-compaction-"))
            && matches!(
                message.blocks.as_slice(),
                [MessageBlock::ContextCompaction { .. }]
            ))
        || (native_id.starts_with("prepare-failed:")
            && matches!(message.blocks.as_slice(), [MessageBlock::Notice { .. }])))
}

pub(super) fn same_edit_history(current: &ConversationSnapshot, fresh: &[Message]) -> bool {
    same_user_versions(
        &user_versions(&current.messages),
        &user_versions(fresh),
        &current.message_identity_confirmations,
    )
}

pub(super) fn same_edit_messages(before: &[Message], fresh: &[Message]) -> bool {
    same_user_versions(&user_versions(before), &user_versions(fresh), &[])
}

pub(super) fn same_visible_edit_history(current: &ConversationSnapshot, fresh: &[Message]) -> bool {
    let before = user_versions(&current.messages);
    let after = user_versions(fresh);
    ends_with_users(&before, &after, &current.message_identity_confirmations)
}

impl CoreRuntime {
    pub(super) fn same_visible_edit_history(
        &self,
        current: &ConversationSnapshot,
        fresh: &[Message],
    ) -> bool {
        same_visible_edit_history(current, fresh)
    }

    pub(super) fn same_visible_fork_history(
        &self,
        current: &ConversationSnapshot,
        fresh: &[Message],
        target: &str,
    ) -> bool {
        let before = user_versions(&current.messages);
        let after = user_versions(fresh);
        let confirmations = &current.message_identity_confirmations;
        let target = confirmed_message_id(target, confirmations);
        before
            .iter()
            .position(|user| user.id(confirmations) == target)
            .zip(
                after
                    .iter()
                    .position(|user| user.id(confirmations) == target),
            )
            .is_some_and(|(before_end, after_end)| {
                ends_with_users(&before[..=before_end], &after[..=after_end], confirmations)
            })
    }

    pub(in crate::local) fn edit_revision(
        &self,
        snapshot: &ConversationSnapshot,
    ) -> Option<String> {
        serde_json::to_string(&EditRevision {
            conversation: snapshot.conversation.id.clone(),
            users: user_versions(&snapshot.messages),
            target: None,
            fork: false,
        })
        .ok()
    }

    pub(super) fn check_edit_revision(
        &self,
        current: &ConversationSnapshot,
        expected: Option<&str>,
    ) -> Result<EditRevision, RuntimeError> {
        self.check_scoped_edit_revision(current, expected, None, false)
    }

    pub(super) fn check_scoped_edit_revision(
        &self,
        current: &ConversationSnapshot,
        expected: Option<&str>,
        target: Option<&str>,
        fork: bool,
    ) -> Result<EditRevision, RuntimeError> {
        let expected = expected
            .ok_or_else(|| RuntimeError::invalid("编辑缺少会话版本，请重新打开消息编辑后再发送"))?;
        let mut expected: EditRevision = expected.parse()?;
        expected.target = target.map(str::to_owned);
        expected.fork = fork;
        self.check_edit_baseline(current, &expected)?;
        let confirmations = &current.message_identity_confirmations;
        for user in &mut expected.users {
            user.id = user.id(confirmations).to_owned();
        }
        expected.target = expected
            .target
            .map(|id| confirmed_message_id(&id, confirmations).to_owned());
        Ok(expected)
    }

    pub(super) fn check_edit_baseline(
        &self,
        current: &ConversationSnapshot,
        expected: &EditRevision,
    ) -> Result<(), RuntimeError> {
        let users = user_versions(&current.messages);
        let confirmations = &current.message_identity_confirmations;
        let matches = match &expected.target {
            None => ends_with_users(&expected.users, &users, confirmations),
            Some(target) => {
                let target = confirmed_message_id(target, confirmations);
                let before = expected
                    .users
                    .iter()
                    .position(|user| user.id(confirmations) == target);
                let after = users
                    .iter()
                    .position(|user| user.id(confirmations) == target);
                before.zip(after).is_some_and(|(before, after)| {
                    if expected.fork {
                        ends_with_users(&expected.users[..=before], &users[..=after], confirmations)
                    } else {
                        users[after].matches(&expected.users[before], confirmations)
                            && users[after + 1..].iter().all(|user| {
                                expected.users[before + 1..]
                                    .iter()
                                    .any(|old| old.id(confirmations) == user.id(confirmations))
                            })
                    }
                })
            }
        };
        if current.conversation.id != expected.conversation || !matches {
            return Err(edit_history_changed("edit_baseline"));
        }
        Ok(())
    }
}

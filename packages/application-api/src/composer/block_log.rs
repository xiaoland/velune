use super::ComposerTargetRequest;
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::{LazyLock, Mutex};

static COMPOSER_ADDRESSES: LazyLock<RandomState> = LazyLock::new(RandomState::new);
static COMPOSER_BLOCKS: LazyLock<Mutex<HashMap<u64, &'static str>>> = LazyLock::new(Mutex::default);
pub(super) fn composer_address(owner_id: &str, request: &ComposerTargetRequest) -> Option<String> {
    request.conversation_id.as_ref().map(|id| {
        format!(
            "{:016x}",
            COMPOSER_ADDRESSES.hash_one((owner_id, &request.runtime_id, id))
        )
    })
}

/// The plan is recomputed on every refresh; record a target only when its
/// block reason changes, and forget it once it is admitted again.
pub(super) fn note_composer_block(
    owner_id: &str,
    request: &ComposerTargetRequest,
    reason: Option<&'static str>,
    record: impl FnOnce(&'static str),
) {
    const LIMIT: usize = 256;
    let key =
        COMPOSER_ADDRESSES.hash_one((owner_id, &request.runtime_id, &request.conversation_id));
    let mut blocked = COMPOSER_BLOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match reason {
        None => {
            blocked.remove(&key);
        }
        Some(reason) => {
            if blocked.get(&key) == Some(&reason) {
                return;
            }
            if blocked.len() >= LIMIT {
                blocked.clear();
            }
            blocked.insert(key, reason);
            record(reason);
        }
    }
}

pub(super) fn composer_block_reason(next: &crate::NextTurn) -> Option<&'static str> {
    if next.chosen_model_unavailable {
        Some("model_unavailable")
    } else if next.chosen_permission_unavailable {
        Some("permission_unavailable")
    } else if next.chosen_effort_unavailable {
        Some("effort_unavailable")
    } else {
        None
    }
}

//! Translate only the final client projection. The transcript delta cache keeps
//! the host's original timestamps, so clock adjustment cannot disturb its base.
use velune_application_api::conversation::PromptCache;
use velune_application_api::{
    DeliveredSnapshot, FirstTurnOutcome, Response, SessionInfoValue, SnapshotResult, SnapshotUpdate,
};

pub(super) fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

pub(super) fn translate(response: &mut Response, host_clock: i64) {
    let offset = now_unix_ms().saturating_sub(host_clock);
    let shift = |cache: &mut PromptCache| {
        cache.expires_at_unix_ms = cache.expires_at_unix_ms.saturating_add(offset);
    };
    let snapshot = |snapshot: &mut DeliveredSnapshot| {
        if let Some(cache) = &mut snapshot.usage.prompt_cache {
            shift(cache);
        }
    };
    let result = |result: &mut SnapshotResult| {
        if let Some(value) = &mut result.snapshot {
            snapshot(value);
        }
    };
    let update = |update: &mut SnapshotUpdate| {
        if let SnapshotUpdate::Changed { snapshot: value } = update {
            snapshot(value);
        }
    };
    match response {
        Response::CreateConversation(value)
        | Response::OpenConversation(value)
        | Response::ReadConversation(value)
        | Response::ReadSnapshot(value)
        | Response::SendTurn(value)
        | Response::SendPreparedHandoff(value)
        | Response::EditSendQueue(value)
        | Response::SteerTurn(value)
        | Response::ResumeTurn(value)
        | Response::CompactConversation(value)
        | Response::EditMessage(value)
        | Response::DeleteUserMessage(value)
        | Response::ForkConversation(value)
        | Response::Cancel(value)
        | Response::StopSubAgents(value)
        | Response::SetConversationHandoff(value)
        | Response::TakeoverConversation(value)
        | Response::OpenSideChat(value)
        | Response::SendSideChat(value)
        | Response::ReplyRuntimeInteraction(value) => result(value),
        Response::CreateConversationWithTurn(value) => {
            result(&mut value.created);
            match &mut value.turn {
                FirstTurnOutcome::Sent { result: value }
                | FirstTurnOutcome::NotSent {
                    result: Some(value),
                    ..
                }
                | FirstTurnOutcome::Unknown {
                    result: Some(value),
                    ..
                } => result(value),
                _ => {}
            }
        }
        Response::QueueHandoffSummary(start) | Response::RetryQueuedHandoffSummary(start) => {
            result(&mut start.result)
        }
        Response::ReadConversationHistoryPage(Some(page)) => snapshot(&mut page.snapshot),
        Response::ReadSnapshotUpdate(value) => update(value),
        Response::AwaitChanges(notice) => {
            for change in &mut notice.conversations {
                update(&mut change.update);
            }
        }
        Response::ReadSessionInfo(info) => {
            for row in info
                .sections
                .iter_mut()
                .flat_map(|section| &mut section.rows)
            {
                if let SessionInfoValue::PromptCache { cache } = &mut row.value {
                    shift(cache);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_application_api::{LocalizedText, SessionInfo, SessionInfoRow, SessionInfoSection};

    #[test]
    fn remote_cache_countdown_uses_the_host_clock_even_when_clocks_disagree() {
        let host = 1_000_000;
        let mut response = Response::ReadSessionInfo(SessionInfo {
            conversation_id: "fixture".into(),
            sections: vec![SessionInfoSection {
                id: "usage".into(),
                title: LocalizedText::plain("用量"),
                rows: vec![SessionInfoRow {
                    id: "cache".into(),
                    label: LocalizedText::plain("提示缓存"),
                    value: SessionInfoValue::PromptCache {
                        cache: PromptCache {
                            expires_at_unix_ms: host + 60_000,
                            ttl_seconds: 300,
                        },
                    },
                    copy_text: None,
                }],
            }],
        });
        let before = now_unix_ms();
        translate(&mut response, host);
        let Response::ReadSessionInfo(info) = response else {
            panic!("info")
        };
        let SessionInfoValue::PromptCache { cache } = &info.sections[0].rows[0].value else {
            panic!("cache")
        };
        assert!(cache.expires_at_unix_ms >= before + 60_000);
        assert!(cache.expires_at_unix_ms <= now_unix_ms() + 60_000);
    }
}

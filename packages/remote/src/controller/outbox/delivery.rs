use super::*;
use velune_application_api::{FirstTurnOutcome, Response};

enum Outcome {
    Done,
    Reject(String),
    Uncertain(String),
    Retry(RemoteError),
}

impl Outcome {
    fn submission(result: FirstTurnOutcome) -> Self {
        match result {
            FirstTurnOutcome::Sent { .. } | FirstTurnOutcome::Accepted { .. } => Self::Done,
            FirstTurnOutcome::NotSent { failure, .. } => Self::Reject(failure.message.clone()),
            FirstTurnOutcome::Unknown { failure, .. } => Self::Uncertain(failure.message.clone()),
        }
    }

    fn transport(error: RemoteError) -> Self {
        match error {
            RemoteError::Timeout
            | RemoteError::Closed
            | RemoteError::Unavailable
            | RemoteError::Capacity => Self::Retry(error),
            _ => Self::Uncertain(error.to_string()),
        }
    }
}

impl Controller {
    // One independent lane per conversation. A targeted stop does not wait for
    // the send it is meant to interrupt. Never hold a store lock across an RPC.
    pub(in crate::controller) fn schedule_outbox(self: &Arc<Self>) {
        let Ok(owner) = self.owner() else { return };
        if self.client().is_err() {
            return;
        }
        let Ok(mut active) = self.outbox_lanes.lock() else {
            return;
        };
        let _ = owner.state.store.outbox.read(|entries| {
            for entry in entries
                .iter()
                .filter(|e| e.peer == self.peer && !e.terminal())
            {
                if active.len() >= 4 {
                    break;
                }
                let lane = entry.lane();
                if active.insert(lane.clone()) {
                    let controller = self.clone();
                    tokio::spawn(async move {
                        let result = controller.drain_lane(&lane).await;
                        if let Ok(mut active) = controller.outbox_lanes.lock() {
                            active.remove(&lane);
                        }
                        if result.is_ok() {
                            controller.schedule_outbox();
                        }
                    });
                }
            }
        });
    }

    async fn drain_lane(&self, lane: &(String, bool)) -> Result<()> {
        loop {
            let owner = self.owner()?;
            let store = &owner.state.store;
            let Some(entry) = store.outbox.read(|entries| {
                entries
                    .iter()
                    .find(|e| e.peer == self.peer && !e.terminal() && e.lane() == *lane)
                    .cloned()
            })?
            else {
                return Ok(());
            };
            if entry.attempts >= ATTEMPTS {
                store.outbox.finish(
                    store,
                    &entry.id,
                    Outcome::Uncertain("无法确认执行结果，请查看原会话".into()),
                )?;
                continue;
            }
            if entry.attempts > 0 {
                tokio::time::sleep(Duration::from_secs(1 << (entry.attempts - 1).min(2))).await;
            }
            let client = self.client()?;
            let status = self.status()?;
            if !status.selected || !status.foreground || status.phase != ControllerPhase::Connected
            {
                return Err(RemoteError::Unavailable);
            }
            let contact = store.contact(&self.peer)?;
            if contact.confirmation != entry.pairing || !store.is_member(&self.peer)? {
                store
                    .outbox
                    .finish(store, &entry.id, Outcome::Reject("设备配对已更改".into()))?;
                continue;
            }
            let request = match entry.request {
                Some(request) => request,
                None => client.next_request_id()?,
            };
            // Claim and persist the immutable ID before a single byte can leave
            // this device. A cancellation that wins this race prevents dispatch.
            let claimed = store.outbox.update(store, |entries| {
                let Some(current) = entries.iter_mut().find(|e| e.id == entry.id) else {
                    return Ok(false);
                };
                if current.terminal() {
                    return Ok(false);
                }
                current.phase = OutboxPhase::Delivering;
                current.request = Some(request.clone());
                current.attempts += 1;
                current.detail = None;
                Ok(true)
            })?;
            if !claimed {
                continue;
            }
            let result = dispatch(&client, request, entry.command, entry.attempts > 0)
                .await
                .unwrap_or_else(Outcome::transport);
            store.outbox.finish(store, &entry.id, result)?;
        }
    }
}

impl Entry {
    fn lane(&self) -> (String, bool) {
        let action = self.action();
        (
            action.conversation.to_owned(),
            action.kind == OutboxKind::Stop,
        )
    }
}

impl Outbox {
    fn finish(&self, store: &DeviceStore, id: &str, result: Outcome) -> Result<()> {
        self.update(store, |entries| {
            let Some(index) = entries.iter().position(|e| e.id == id) else {
                return Ok(());
            };
            let entry = &mut entries[index];
            if entry.terminal() {
                return Ok(());
            }
            let (phase, detail) = match result {
                Outcome::Done => {
                    entries.remove(index);
                    return Ok(());
                }
                Outcome::Reject(message) => (OutboxPhase::Rejected, message),
                Outcome::Uncertain(message) => (OutboxPhase::Uncertain, message),
                Outcome::Retry(error) if entry.attempts < ATTEMPTS => {
                    (OutboxPhase::Retrying, error.to_string())
                }
                Outcome::Retry(error) => (OutboxPhase::Uncertain, error.to_string()),
            };
            entry.phase = phase;
            entry.detail = Some(detail.chars().take(320).collect());
            Ok(())
        })
    }
}

async fn dispatch(
    client: &RemoteClient,
    id: RequestId,
    command: Command,
    retry: bool,
) -> Result<Outcome> {
    crate::protocol::validate_request_id(&id, &client.descriptor().incarnation)?;
    let deadline = tokio::time::Instant::now()
        + client.timeout
        + command.background_timeout().unwrap_or_default();
    // Only an unknown ID on the SAME host incarnation can be resubmitted.
    // The ledger also fences expired records and races with an earlier submit.
    let prior = if retry {
        client.query(id.clone()).await?
    } else {
        RequestStatus::Unknown
    };
    let mut status = match prior {
        RequestStatus::Unknown => {
            client
                .submit_for_call(
                    id.clone(),
                    ClientViewId("outbox".into()),
                    ExecutionContext::default(),
                    command,
                    None,
                )
                .await?
        }
        other => other,
    };
    loop {
        match status {
            RequestStatus::Running => status = client.query_before(id.clone(), deadline).await?,
            RequestStatus::Completed(Ok(reply)) => {
                return Ok(match reply.response {
                    Response::SendTurn(snapshot) | Response::EditSendQueue(snapshot) => {
                        Outcome::submission(FirstTurnOutcome::of_result(snapshot))
                    }
                    Response::Cancel(_) => Outcome::Done,
                    _ => Outcome::Uncertain("执行端返回了不匹配的结果".into()),
                });
            }
            RequestStatus::Completed(Err(failure)) => {
                return Ok(Outcome::submission(FirstTurnOutcome::of_failure(failure)));
            }
            RequestStatus::Failed(error) => return Ok(Outcome::Uncertain(error.to_string())),
            RequestStatus::Unknown | RequestStatus::ResultExpired => {
                return Ok(Outcome::Uncertain("无法确认执行结果，请查看原会话".into()));
            }
        }
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;

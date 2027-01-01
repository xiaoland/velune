use super::*;

impl DeviceStore {
    pub(crate) fn record_pending(&self, operation: PendingOperation) -> Result<()> {
        self.change(|state| {
            if let Some(existing) = state.pending.iter().find(|existing| {
                existing.peer_id == operation.peer_id && existing.request_id == operation.request_id
            }) {
                if existing.kind != operation.kind
                    || existing.view != operation.view
                    || existing.execution.expected_revision != operation.execution.expected_revision
                {
                    return Err(RemoteError::RequestIdConflict);
                }
                return Ok(());
            }
            if state.pending.len() >= MAX_PENDING {
                let oldest_result = state
                    .pending
                    .iter()
                    .position(|operation| operation.status.is_determined())
                    .or_else(|| {
                        state.pending.iter().position(|operation| {
                            matches!(
                                operation.status,
                                PendingStatus::Unknown | PendingStatus::ResultExpired
                            )
                        })
                    })
                    .ok_or(RemoteError::Capacity)?;
                state.pending.remove(oldest_result);
            }
            state.pending.push(operation);
            Ok(())
        })
    }
    pub(crate) fn pending_status(
        &self,
        peer: &str,
        id: &RequestId,
    ) -> Result<Option<PendingStatus>> {
        Ok(self
            .lock_state()?
            .pending
            .iter()
            .find(|operation| operation.peer_id == peer && operation.request_id == *id)
            .map(|operation| operation.status))
    }
    pub(crate) fn pending_request_ids(
        &self,
        peer: &str,
        statuses: &[PendingStatus],
    ) -> Result<Vec<RequestId>> {
        Ok(self
            .lock_state()?
            .pending
            .iter()
            .filter(|operation| operation.peer_id == peer && statuses.contains(&operation.status))
            .map(|operation| operation.request_id.clone())
            .collect())
    }
    pub(crate) fn update_pending(
        &self,
        peer: &str,
        id: &RequestId,
        status: PendingStatus,
    ) -> Result<()> {
        self.change(|state| {
            let pending = state
                .pending
                .iter_mut()
                .find(|operation| operation.peer_id == peer && operation.request_id == *id)
                .ok_or(RemoteError::InvalidRequestId)?;
            if !pending.status.is_determined() {
                pending.status = status;
            }
            Ok(())
        })
    }
    pub(crate) fn acknowledge(&self, peer: &str, id: &RequestId) -> Result<()> {
        self.change(|state| {
            state
                .pending
                .retain(|operation| operation.peer_id != peer || operation.request_id != *id);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_unknown_summaries_do_not_exhaust_pending_capacity() {
        let store = DeviceStore::memory();
        let peer = DeviceIdentity::generate("pending test".into())
            .unwrap()
            .id();
        let record = |sequence| PendingOperation {
            peer_id: peer.clone(),
            request_id: RequestId {
                incarnation: "a".repeat(32),
                client: "b".repeat(32),
                sequence,
            },
            view: "view".into(),
            execution: Default::default(),
            kind: CommandKind::SendTurn,
            runtime_id: None,
            conversation_id: None,
            status: PendingStatus::Recorded,
        };
        let active = record(1);
        store.record_pending(active.clone()).unwrap();
        for sequence in 2..=(MAX_PENDING as u64 + 2) {
            let operation = record(sequence);
            store.record_pending(operation.clone()).unwrap();
            let status = if sequence % 2 == 0 {
                PendingStatus::Unknown
            } else {
                PendingStatus::ResultExpired
            };
            store
                .update_pending(&peer, &operation.request_id, status)
                .unwrap();
            assert_eq!(
                store.pending_status(&peer, &operation.request_id).unwrap(),
                Some(status)
            );
        }
        assert_eq!(
            store.pending_status(&peer, &active.request_id).unwrap(),
            Some(PendingStatus::Recorded)
        );
        assert_eq!(
            store.pending_status(&peer, &record(2).request_id).unwrap(),
            None
        );
    }
}

use super::*;
use std::{
    collections::VecDeque,
    sync::mpsc::{self, Receiver, TryRecvError},
};

pub(super) enum UsageUpdate {
    Replace,
    Add,
}

struct SettledTurn {
    usage: Option<TurnUsage>,
    user_message_id: Option<String>,
}

type ReadUsage = Box<dyn FnOnce() -> Option<SettledTurn> + Send>;

#[derive(Default)]
pub(super) struct UsageReads {
    queued: VecDeque<(String, UsageUpdate, ReadUsage)>,
    running: Option<(String, UsageUpdate, Receiver<Option<SettledTurn>>)>,
}

impl UsageReads {
    #[cfg(test)]
    pub(super) fn pending(&self) -> bool {
        self.running.is_some() || !self.queued.is_empty()
    }

    fn enqueue(&mut self, message: String, update: UsageUpdate, read: ReadUsage) {
        self.queued.push_back((message, update, read));
    }

    fn poll(
        &mut self,
        readiness: &crate::transport::Readiness,
    ) -> Option<(String, UsageUpdate, SettledTurn)> {
        let result = match self
            .running
            .as_ref()
            .map(|(_, _, receiver)| receiver.try_recv())
        {
            Some(Err(TryRecvError::Empty)) => return None,
            Some(result) => {
                let (message, update, _) = self.running.take().expect("pending usage read");
                result.ok().flatten().map(|usage| (message, update, usage))
            }
            None => None,
        };
        if let Some((message, update, read)) = self.queued.pop_front() {
            let (sender, receiver) = mpsc::channel();
            let readiness = readiness.clone();
            std::thread::spawn(move || {
                let _ = sender.send(read());
                readiness.notify();
            });
            self.running = Some((message, update, receiver));
        }
        result
    }
}

impl NativeSession {
    pub(super) fn enqueue_turn_usage(
        &mut self,
        message: String,
        update: UsageUpdate,
        read: impl FnOnce() -> Option<TurnUsage> + Send + 'static,
    ) {
        self.rpc.readiness.notify();
        self.usage_reads.enqueue(
            message,
            update,
            Box::new(move || {
                read().map(|usage| SettledTurn {
                    usage: Some(usage),
                    user_message_id: None,
                })
            }),
        );
    }

    pub(super) fn enqueue_deepseek_settlement(
        &mut self,
        message: String,
        read: impl FnOnce() -> Option<crate::history::NativeTurnFacts> + Send + 'static,
    ) {
        self.rpc.readiness.notify();
        self.usage_reads.enqueue(
            message,
            UsageUpdate::Replace,
            Box::new(move || {
                read().map(|facts| SettledTurn {
                    usage: facts.usage,
                    user_message_id: facts.user_message_id,
                })
            }),
        );
    }

    pub(super) fn poll_turn_usage(&mut self) {
        let Some((message_id, update, settled)) = self.usage_reads.poll(&self.rpc.readiness) else {
            return;
        };
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        if let Some(message) = snapshot
            .messages
            .iter_mut()
            .find(|message| message.id == message_id && message.role == MessageRole::User)
        {
            update_usage(&mut message.turn_usage, settled.usage, update);
            if let Some(id) = settled.user_message_id.filter(|id| id != &message_id) {
                message.id = id.clone();
                snapshot.message_identity_confirmations.push(
                    crate::conversation::MessageIdentityConfirmation {
                        previous_id: message_id,
                        current_id: id,
                    },
                );
                snapshot
                    .executions
                    .confirm(&snapshot.message_identity_confirmations);
            }
            snapshot.revision += 1;
        } else if let Some((id, usage)) = &mut self.resumed_user
            && id == &message_id
        {
            update_usage(usage, settled.usage, update);
            snapshot.revision += 1;
        }
    }
}

fn update_usage(slot: &mut Option<TurnUsage>, usage: Option<TurnUsage>, update: UsageUpdate) {
    if let Some(usage) = usage {
        match (slot, update) {
            (Some(total), UsageUpdate::Add) => total.add(&usage),
            (slot, _) => *slot = Some(usage),
        }
    }
}

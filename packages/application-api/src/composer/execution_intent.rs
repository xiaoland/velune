use super::ComposerCreation;
use crate::{NextTurn, RuntimeComposerChoices, TurnChoice, TurnChoiceChange};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ComposerExecutionEvent {
    pub order: u64,
    pub peer_id: Option<String>,
    pub runtime_id: String,
}

#[uniffi::export]
pub fn begin_composer_execution_event(
    peer_id: Option<String>,
    runtime_id: String,
) -> ComposerExecutionEvent {
    static ORDER: AtomicU64 = AtomicU64::new(1);
    ComposerExecutionEvent {
        order: ORDER.fetch_add(1, Ordering::Relaxed),
        peer_id,
        runtime_id,
    }
}

#[uniffi::export]
pub fn composer_effective_execution(next: NextTurn) -> Option<RuntimeComposerChoices> {
    Some(RuntimeComposerChoices {
        runtime_id: next.runtime_id.clone(),
        runtime_type: next.runtime_type?,
        last_chosen: effective_choice(&next),
    })
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ComposerExecutionUpdate {
    pub event: ComposerExecutionEvent,
    pub choice: RuntimeComposerChoices,
}

#[uniffi::export]
pub fn capture_composer_execution(
    peer_id: Option<String>,
    next: NextTurn,
) -> Option<ComposerExecutionUpdate> {
    let choice = composer_effective_execution(next)?;
    let event = begin_composer_execution_event(peer_id, choice.runtime_id.clone());
    Some(ComposerExecutionUpdate { event, choice })
}

#[derive(Default, uniffi::Object)]
pub struct ComposerExecutionEdits {
    pending: Mutex<Option<ComposerExecutionEvent>>,
}

#[uniffi::export]
impl ComposerExecutionEdits {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn request(
        &self,
        peer_id: Option<String>,
        runtime_id: String,
        window: Option<Arc<ComposerExecutionOrder>>,
        application: Option<Arc<ComposerExecutionOrder>>,
    ) {
        let mut pending = self.pending.lock().unwrap();
        let event = begin_composer_execution_event(peer_id, runtime_id);
        if let Some(window) = window {
            window.window.lock().unwrap().reserve(event.order);
        }
        if let Some(application) = application {
            application.with_target(&event, |order| order.reserve(event.order));
        }
        *pending = Some(event);
    }

    pub fn resolve(&self, next: NextTurn) -> Option<ComposerExecutionUpdate> {
        let mut pending = self.pending.lock().unwrap();
        if pending.as_ref()?.runtime_id != next.runtime_id {
            return None;
        }
        let choice = composer_effective_execution(next)?;
        let event = pending.take()?;
        Some(ComposerExecutionUpdate { event, choice })
    }

    pub fn clear(&self) {
        self.pending.lock().unwrap().take();
    }
}

fn effective_choice(next: &NextTurn) -> TurnChoice {
    TurnChoice {
        model: next.model.clone(),
        effort: next.effective_effort.clone(),
        permission_mode: next.permission_mode.as_ref().map(|mode| mode.id.clone()),
    }
}

/// Pin the other fields of a first-turn plan when changing one field.
/// A cleared field stays clear when the editor is replanned.
#[uniffi::export]
pub fn edit_composer_execution(mut next: NextTurn, change: TurnChoiceChange) -> Option<TurnChoice> {
    next.choice = effective_choice(&next);
    crate::change_next_turn(next, None, change).map(|update| update.choice)
}

#[derive(Default, uniffi::Object)]
pub struct ComposerExecutionOrder {
    window: Mutex<OperationOrder>,
    application: Mutex<BTreeMap<ExecutionTarget, OperationOrder>>,
}

type ExecutionTarget = (Option<String>, String);

#[uniffi::export]
impl ComposerExecutionOrder {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn accept_window(&self, event: ComposerExecutionEvent) -> bool {
        self.window.lock().unwrap().accept(event.order)
    }

    pub fn accept_application(&self, event: ComposerExecutionEvent) -> bool {
        self.with_target(&event, |order| order.accept(event.order))
    }
}

impl ComposerExecutionOrder {
    fn with_target<T>(
        &self,
        event: &ComposerExecutionEvent,
        update: impl FnOnce(&mut OperationOrder) -> T,
    ) -> T {
        update(
            self.application
                .lock()
                .unwrap()
                .entry((event.peer_id.clone(), event.runtime_id.clone()))
                .or_default(),
        )
    }
}

#[derive(Default)]
struct OperationOrder {
    reserved: u64,
    applied: u64,
}

impl OperationOrder {
    fn reserve(&mut self, order: u64) {
        self.reserved = self.reserved.max(order);
    }

    fn accept(&mut self, order: u64) -> bool {
        if order < self.reserved || order <= self.applied {
            return false;
        }
        self.applied = order;
        true
    }
}

/// Both confirmation channels settle the same operation. A catalog entry
/// proves ownership only when it identifies the original submission.
#[derive(uniffi::Object)]
pub struct ComposerExecutionSubmission {
    submission_id: String,
    input_id: String,
    owner_id: String,
    runtime_id: String,
    confirmed: AtomicBool,
}

#[uniffi::export]
impl ComposerExecutionSubmission {
    #[uniffi::constructor]
    pub fn new(
        submission_id: String,
        input_id: String,
        owner_id: String,
        runtime_id: String,
    ) -> Arc<Self> {
        Arc::new(Self {
            submission_id,
            input_id,
            owner_id,
            runtime_id,
            confirmed: AtomicBool::new(false),
        })
    }

    pub fn confirm(&self, conversation_id: String, runtime_id: String) -> bool {
        !conversation_id.is_empty()
            && runtime_id == self.runtime_id
            && !self.confirmed.swap(true, Ordering::AcqRel)
    }

    pub fn recover(&self, creation: ComposerCreation) -> bool {
        creation.submission_id.as_ref() == Some(&self.submission_id)
            && creation.input_id == self.input_id
            && creation.owner_id == self.owner_id
            && self.confirm(creation.conversation_id, creation.runtime_id)
    }
}

#[cfg(test)]
mod tests;

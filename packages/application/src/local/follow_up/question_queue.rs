use super::*;

impl CoreRuntime {
    pub(in crate::local) fn question_steer_waiting(&self, ticket: ExecutionTicket) -> bool {
        self.session.send_queue.turns.iter().any(|turn| {
            turn.steering && turn.request.question_id.is_some()
                && matches!(turn.delivery, QueueDelivery::Awaiting { ticket: current, .. } if current == ticket)
        })
    }

    pub(in crate::local) fn queued_question_ids<'a>(
        &'a self,
        conversation_id: &'a str,
    ) -> impl Iterator<Item = &'a str> {
        self.session
            .send_queue
            .turns
            .iter()
            .filter(move |turn| turn.request.conversation_id == conversation_id)
            .filter_map(|turn| turn.request.question_id.as_deref())
    }

    pub(in crate::local) fn question_queue_delivery(
        &self,
        conversation_id: &str,
        question_id: &str,
    ) -> Option<&QueueDelivery> {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .flat_map(|session| session.send_queue.turns.iter())
            .find(|turn| {
                turn.request.conversation_id == conversation_id
                    && turn.request.question_id.as_deref() == Some(question_id)
            })
            .map(|turn| &turn.delivery)
    }
    pub(in crate::local) fn question_delivery_unknown(
        &self,
        conversation_id: &str,
        question_id: &str,
    ) -> bool {
        self.question_queue_delivery(conversation_id, question_id)
            .is_some_and(|delivery| delivery.blocking_class() == Some(FailureClass::OutcomeUnknown))
    }
}

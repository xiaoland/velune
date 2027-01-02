use super::*;

pub(super) fn test_request(
    service: &crate::service::ApplicationService,
    view: ClientViewId,
    command: Command,
) -> (
    CommandRequest,
    mpsc::Receiver<Result<ApplicationReply, Failure>>,
) {
    let (reply, receiver) = mpsc::channel();
    (
        CommandRequest {
            view: ClientView::Primary(view),
            context: None,
            command: Box::new(command),
            cancellation: None,
            queued_at: Instant::now(),
            history_completion: service.sender.clone(),
            dispatch: tracing::dispatcher::get_default(Clone::clone),
            span: tracing::Span::none(),
            reply: reply.into(),
        },
        receiver,
    )
}

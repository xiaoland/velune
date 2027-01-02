use super::{CommandRequest, Job, closed, execution::DeferredCohubComposer, owner::Owner};
use crate::{ApplicationReply, Command, Failure, FailureClass, Response};
use std::{sync::mpsc, time::Instant};
use velune_application_api::{CreatedConversationTurn, FirstTurnOutcome, FirstTurnRequest};

impl Owner {
    pub(super) fn start_first_turn(&mut self, request: CommandRequest) {
        let CommandRequest {
            view,
            context,
            command,
            cancellation,
            history_completion,
            dispatch,
            span,
            reply,
            ..
        } = request;
        let Command::CreateConversationWithTurn {
            runtime_id,
            cwd,
            temporary,
            project,
            selection,
            first_turn,
        } = *command
        else {
            unreachable!("routed by command kind")
        };
        let cohub = self.application.runtime.is_cohub_runtime(&runtime_id);
        let steps = FirstTurnRequest {
            runtime_id,
            cwd,
            temporary,
            project,
            selection,
            first_turn,
        };
        let owner = self.owner_sender.clone();
        let caller_reply = reply.clone();
        let submission_id = steps.first_turn.submission_id.clone();
        let spawned = std::thread::Builder::new()
            .name("velune-first-turn".into())
            .spawn(move || {
                let mut revision = None;
                let result = run_first_turn(&steps, cohub, |command, send, composer| {
                    let internal_settlement = matches!(
                        &command,
                        Command::ManageComposerInputs {
                            operation: velune_application_api::ComposerInputOperation::ResolveSubmission { .. }
                        }
                    );
                    let (step_reply, step_result) = mpsc::channel();
                    let request = CommandRequest {
                        view: view.clone(),
                        context: if internal_settlement {
                            None
                        } else {
                            context.clone()
                        },
                        command: Box::new(command),
                        cancellation: cancellation.clone().filter(|_| send),
                        queued_at: Instant::now(),
                        history_completion: history_completion.clone(),
                        dispatch: dispatch.clone(),
                        span: span.clone(),
                        reply: step_reply.into(),
                    };
                    let job = if let Some(composer) = composer {
                        Job::ExecutableContinuation(Box::new(move |owner| {
                            owner.dispatch_command_with_composer(request, Some(composer));
                        }))
                    } else {
                        Job::Execute(request)
                    };
                    owner.send(job).map_err(|_| closed())?;
                    let reply = step_result.recv().map_err(|_| closed())??;
                    revision = Some(reply.revision);
                    Ok(reply.response)
                });
                let _ = reply.send(result.and_then(|created| {
                    Ok(ApplicationReply {
                        revision: revision.ok_or_else(closed)?,
                        response: Response::CreateConversationWithTurn(created),
                    host_clock_unix_ms: None,
})
                }));
            });
        if let Err(error) = spawned {
            tracing::warn!(target: "velune_application", event = "first_turn_thread_failed", detail = %error);
            if let Some(submission_id) = submission_id {
                let _ = self.execute(
                    crate::ClientViewId("first-turn-thread-failure".into()),
                    None,
                    Command::ManageComposerInputs {
                        operation:
                            velune_application_api::ComposerInputOperation::ResolveSubmission {
                                submission_id,
                                status: velune_application_api::ComposerSubmissionStatus::NotSent,
                                conversation_id: None,
                                queued: Some(false),
                            },
                    },
                );
            }
            let _ = caller_reply.send(Err(Failure::new(
                FailureClass::Unavailable,
                "无法开始首轮发送，输入尚未派发",
            )
            .with_code("submission_not_dispatched")));
        }
    }
}

fn settle_before_dispatch(
    steps: &FirstTurnRequest,
    conversation_id: Option<String>,
    execute: &mut impl FnMut(Command, bool, Option<DeferredCohubComposer>) -> Result<Response, Failure>,
) {
    let Some(submission_id) = steps.first_turn.submission_id.clone() else {
        return;
    };
    let _ = execute(
        Command::ManageComposerInputs {
            operation: velune_application_api::ComposerInputOperation::ResolveSubmission {
                submission_id,
                status: velune_application_api::ComposerSubmissionStatus::NotSent,
                conversation_id,
                queued: Some(false),
            },
        },
        false,
        None,
    );
}

fn run_first_turn(
    steps: &FirstTurnRequest,
    cohub: bool,
    mut execute: impl FnMut(Command, bool, Option<DeferredCohubComposer>) -> Result<Response, Failure>,
) -> Result<CreatedConversationTurn, Failure> {
    let created = match execute(steps.create(), false, None) {
        Ok(Response::CreateConversation(created)) => created,
        Ok(_) => {
            settle_before_dispatch(steps, None, &mut execute);
            return Err(Failure::invalid("执行端返回了不匹配的创建结果"));
        }
        Err(failure) => {
            settle_before_dispatch(steps, None, &mut execute);
            return Err(failure);
        }
    };
    let mut created = created;
    let Some(snapshot) = created.snapshot.as_ref() else {
        settle_before_dispatch(steps, None, &mut execute);
        return Err(Failure::invalid("执行端没有返回新会话"));
    };
    let awaiting_identity = cohub && snapshot.resource_id.is_none();
    let mut composer = None;
    let mut deferred = None;
    let mut association = None;
    if awaiting_identity {
        if let Some(composer) = steps.first_turn.composer.clone() {
            let (reply, update) = mpsc::channel();
            deferred = Some(DeferredCohubComposer {
                composer,
                submission_id: steps.first_turn.submission_id.clone(),
                reply,
            });
            association = Some(update);
        }
    } else if let Some(promotion) = steps.promotion(snapshot) {
        let failure = match execute(promotion, false, None) {
            Ok(Response::ManageComposerInputs(update)) => {
                composer = Some(update);
                None
            }
            Ok(_) => {
                let failure =
                    Failure::invalid("执行端返回了不匹配的输入转移结果").with_code("contract");
                Some(failure)
            }
            Err(failure) => Some(failure),
        };
        if let Some(failure) = failure {
            settle_before_dispatch(steps, Some(snapshot.conversation.id.clone()), &mut execute);
            return Ok(CreatedConversationTurn {
                created,
                composer: None,
                turn: FirstTurnOutcome::NotSent {
                    failure,
                    result: None,
                },
            });
        }
    }
    let turn = match execute(steps.send(snapshot), true, deferred) {
        Ok(Response::SendTurn(result)) => FirstTurnOutcome::of_result(result),
        Ok(_) => FirstTurnOutcome::Unknown {
            failure: Failure::new(FailureClass::OutcomeUnknown, "执行端返回了不匹配的发送结果")
                .with_code("contract"),
            result: None,
        },
        Err(failure) => FirstTurnOutcome::of_failure(failure),
    };
    if association.is_some() {
        // A composer must bind to the native conversation, while callers without
        // a composer still receive the original creation and dispatch snapshots.
        created.snapshot = match &turn {
            FirstTurnOutcome::Sent { result } => result
                .snapshot
                .as_ref()
                .filter(|snapshot| snapshot.resource_id.is_some())
                .cloned(),
            _ => None,
        };
    }
    Ok(CreatedConversationTurn {
        created,
        composer: composer.or_else(|| association?.try_recv().ok()),
        turn,
    })
}

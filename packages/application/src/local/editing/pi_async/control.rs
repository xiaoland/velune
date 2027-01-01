use super::*;

impl CoreRuntime {
    pub(in crate::local) fn advance_pi_submission(&mut self, retiring: bool) {
        let Some(submission) = self.session.pi_submission.take() else {
            return;
        };
        let result = match &mut self.session.active_state {
            ActiveState::Pi(pi) => match pi.take_confirmation(submission.native) {
                Ok(None) if retiring => Err(execution_workers::retired_submission()),
                Ok(None) => {
                    self.session.pi_submission = Some(submission);
                    return;
                }
                Ok(Some(result)) => result.map_err(|error| dependency_error("Pi 输入回执", error)),
                Err(error) => Err(dependency_error("Pi 输入回执", error)),
            },
            _ => Err(RuntimeError::operation_indeterminate(
                "Pi 确认输入前，原运行时连接已改变",
            )),
        };
        let result = match result {
            Ok(()) => {
                if !submission.is_steer {
                    self.mark_turn_analytics_dispatched();
                }
                let archive = self.apply_accepted_unarchive(submission.archive);
                Self::with_unarchive_result(Ok(ExecutionSuccess::default()), archive)
            }
            Err(failure) => {
                if !submission.is_steer && matches!(self.session.active_state, ActiveState::Pi(_)) {
                    if !failure.delivery_unknown() {
                        self.session.transcript_projection.withdraw_request();
                    }
                    self.abort_turn_analytics();
                }
                Err(failure)
            }
        };
        if !self.settle_restart_submission(submission.application, &result) {
            self.execution_results
                .insert(submission.application, result);
        }
    }

    pub(in crate::local) fn try_start_pi_control(
        &mut self,
        reply: Option<(&str, velune_conversation::RuntimeInteractionReply)>,
        scoped: bool,
    ) -> Result<bool, RuntimeError> {
        if !matches!(self.session.active_state, ActiveState::Pi(_)) {
            return Ok(false);
        }
        let kind = if reply.is_some() {
            ExecutionCommandKind::Reply
        } else {
            ExecutionCommandKind::Cancel
        };
        let Some(application) = self.execution_control_ticket(kind)? else {
            return Ok(false);
        };
        if self.session.pi_control.is_some()
            || self.session.pi_cleanup_required
            || self.session.pi_io_cleanup.is_some()
        {
            return Err(RuntimeError::busy());
        }
        let source = self.active_execution_source()?;
        let cancel = reply.is_none();
        let admitted = match reply {
            Some((id, reply)) => self.session.pi()?.begin_reply_confirmation(id, reply),
            None if scoped => self.session.pi()?.begin_observed_cancel_confirmation(),
            None => self.session.pi()?.begin_cancel_confirmation(),
        };
        let native = match admitted {
            Ok(native) => native,
            Err(error) => {
                if self.session.pi()?.requires_failure_cleanup() {
                    self.session.pi_cleanup_required = true;
                    let _ = self.start_native_cleanup_worker();
                }
                return Err(if cancel {
                    dependency_error("Pi 控制未确认", error)
                } else {
                    RuntimeError::runtime_operation("Pi 回复未确认", Box::new(error))
                });
            }
        };
        self.session.pi_control = Some(PiControl {
            application,
            native,
            source,
            cancel,
        });
        self.mark_execution_started(application);
        Ok(true)
    }

    pub(in crate::local) fn advance_pi_control(&mut self) {
        let Some(control) = self.session.pi_control.take() else {
            return;
        };
        let clear_queue_confirmed = self
            .session
            .pi()
            .is_ok_and(|pi| pi.cancel_prefix_confirmed(control.native));
        let result = match self.session.pi() {
            Ok(pi) => pi.take_confirmation(control.native),
            Err(error) => {
                self.execution_results
                    .insert(control.application, Err(error));
                return;
            }
        };
        let result = match result {
            Ok(Some(result)) => result.map_err(|error| {
                dependency_error(
                    if clear_queue_confirmed {
                        "Pi 清队列已确认；Abort 停止控制未确认"
                    } else {
                        "Pi 控制未确认"
                    },
                    error,
                )
            }),
            Ok(None) if control.source.is_current(self) => {
                self.session.pi_control = Some(control);
                return;
            }
            Ok(None) => {
                self.session
                    .pi()
                    .expect("Pi owner retained")
                    .cancel_confirmation(control.native);
                Err(RuntimeError::operation_indeterminate(
                    "Pi 控制期间来源已改变",
                ))
            }
            Err(error) => Err(dependency_error("Pi 控制票据失效", error)),
        };
        if control.cancel && result.is_ok() {
            self.session.cancel_requested = true;
            self.session.send_queue.pause_after_stop();
            if let Some(gateway) = self.session.gateway() {
                gateway.cancel();
            }
        }
        if self
            .session
            .pi()
            .is_ok_and(|pi| pi.requires_failure_cleanup())
        {
            self.session.pi_cleanup_required = true;
            let _ = self.start_native_cleanup_worker();
        }
        self.execution_results.insert(
            control.application,
            result.map(|()| ExecutionSuccess::default()),
        );
    }
}

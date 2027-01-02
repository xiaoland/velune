use super::*;

impl CoreRuntime {
    pub(super) fn wake_conversation<'a>(&self, caller: &'a McpCaller) -> Option<&'a str> {
        let local = caller.local_session()?;
        self.mcp_session(&local.conversation_id)
            .filter(|session| session.collaboration_ticket.is_some())?;
        let runtime = self
            .resolve_runtime_address(&local.runtime_id)
            .configured_instance()
            .ok()?;
        let execution = self.resolve_runtime_execution(runtime).ok()?;
        (self.runtime_execution_enabled(runtime)
            && runtime_execution::allows_host_loopback(&execution.target))
        .then_some(local.conversation_id.as_str())
    }

    pub(super) fn mcp_watch(
        &mut self,
        caller: &McpCaller,
        device: &str,
        request: api::Watch,
    ) -> Result {
        let Object::Turn { conversation, turn } = target_on(device, &request.turn_ref)? else {
            return Err(invalid("关注需要 turn_ref"));
        };
        caller.authorize(&conversation, Action::Read)?;
        let record = self.checked_turn(&conversation, &turn)?;
        let wake = (request.enabled && request.auto_wake)
            .then(|| self.wake_conversation(caller))
            .flatten();
        let cursor =
            self.ledger()
                .watch(&caller.principal, &record, &turn, request.enabled, wake)?;
        if request.enabled {
            self.collaboration.events.send_modify(|_| {});
        }
        Ok(json!(api::WatchResult {
            turn_ref: turn_ref(device, &conversation, &turn),
            watching: request.enabled,
            auto_wake: wake.is_some(),
            delivery: if wake.is_some() {
                api::Delivery::LocalWake
            } else {
                api::Delivery::Pull
            },
            cursor: cursor.to_string(),
        }))
    }

    pub(super) fn record_mcp_fact(&self, turn: &str, fact: Fact<'_>) -> Result<()> {
        if self.ledger().record(turn, fact)? {
            self.collaboration.events.send_modify(|_| {});
            self.signal_owner(OwnerEvent::Mcp);
        }
        Ok(())
    }

    pub(super) fn finish_mcp_turn(
        &mut self,
        state: api::TerminalState,
        messages: &[String],
        error: Option<&Error>,
    ) -> Result<()> {
        if let Some(bound) = &self.session.mcp_turn {
            if matches!(state, api::TerminalState::Failed) {
                let plan = self.plan_resume(bound, messages);
                let ids: BTreeSet<_> = messages.iter().collect();
                let diagnostics: Vec<_> = self
                    .session
                    .projected()
                    .into_iter()
                    .flat_map(|view| view.messages.iter())
                    .filter(|m| ids.contains(&m.id))
                    .flat_map(|m| m.blocks.iter())
                    .filter(|b| {
                        matches!(
                            b,
                            MessageBlock::RuntimeFailure { .. } | MessageBlock::Notice { .. }
                        )
                    })
                    .collect();
                self.record_mcp_fact(
                    &bound.id,
                    Fact::Failed {
                        plan: plan.as_ref(),
                        messages,
                        error,
                        diagnostics: &diagnostics,
                    },
                )?;
            } else {
                self.record_mcp_fact(&bound.id, Fact::Finished(state, messages))?;
            }
            if let Some(activity) = &bound.activity {
                self.session.finished_mcp_activity = Some((activity.clone(), bound.id.clone()));
            }
            self.session.mcp_turn = None;
        }
        Ok(())
    }

    pub(in crate::local) fn settle_mcp_without_native_terminal(&mut self) {
        if self
            .session
            .mcp_turn
            .as_ref()
            .is_some_and(|bound| bound.awaiting_acceptance)
        {
            return;
        }
        let state = if self.session.cancel_requested {
            api::TerminalState::Cancelled
        } else {
            api::TerminalState::Failed
        };
        let _ = self.finish_mcp_turn(state, &[], None);
    }

    pub(in crate::local) fn observe_mcp_turn(&mut self) {
        let Some((bound, view)) = self.session.mcp_turn.as_ref().zip(self.session.projected())
        else {
            return;
        };
        let Some(activity) = view.executions.current.as_ref() else {
            return;
        };
        let Some(record) = view
            .executions
            .records
            .iter()
            .find(|record| record.id == activity.execution_id)
        else {
            return;
        };
        if record.kind != ExecutionKind::UserTurn
            || bound.previous_activity.as_ref() == Some(&activity.id)
        {
            return;
        }
        if bound
            .activity
            .as_ref()
            .is_some_and(|known| known != &activity.id)
        {
            self.settle_mcp_without_native_terminal();
            return;
        }
        let activity_id = activity.id.clone();
        if activity.ended {
            let state = match record.outcome {
                Some(crate::TurnOutcome::Completed) => api::TerminalState::Completed,
                Some(crate::TurnOutcome::Cancelled) => api::TerminalState::Cancelled,
                Some(crate::TurnOutcome::Failed) => api::TerminalState::Failed,
                None if self.session.cancel_requested => api::TerminalState::Cancelled,
                None => api::TerminalState::Failed,
            };
            let messages = record.message_ids.clone();
            self.session.mcp_turn.as_mut().expect("tracked").activity = Some(activity_id);
            let _ = self.finish_mcp_turn(state, &messages, None);
            return;
        }
        let turn = bound.id.clone();
        let interactions: Vec<_> = view
            .pending_interactions
            .iter()
            .filter(|item| !bound.interactions.contains(&item.id))
            .map(|item| {
                (
                    item.id.clone(),
                    if delegated_questions(&self.session, item).is_some() {
                        api::Recipient::Initiator
                    } else {
                        api::Recipient::Human
                    },
                )
            })
            .collect();
        let mut observed = Vec::new();
        for (id, recipient) in interactions {
            if self
                .record_mcp_fact(&turn, Fact::Input(&id, recipient))
                .is_ok()
            {
                observed.push(id);
            }
        }
        let bound = self.session.mcp_turn.as_mut().expect("tracked");
        bound.activity = Some(activity_id);
        bound.interactions.extend(observed);
    }

    pub(in crate::local) fn deliver_mcp_wakes(&mut self) {
        let Some(device) = self.collaboration.device_id.clone() else {
            return;
        };
        if self.collaboration.ledger.is_none() || self.login_running() {
            return;
        }
        let home = self.session.key;
        let eligible: Vec<_> = std::iter::once(&self.session)
            .chain(&self.parked)
            .filter(|session| session.collaboration_ticket.is_some() && wake_idle(session))
            .filter_map(|session| Some((session.key, session.conversation_id()?.to_owned())))
            .collect();
        for (key, id) in eligible {
            let principal = format!("local:{id}");
            let Ok(events) = self.ledger().wake_events(&device, &principal, &id) else {
                continue;
            };
            if events.is_empty() {
                continue;
            }
            self.focus_key(key);
            if self.observe_current_external_turn() || !wake_idle(&self.session) {
                continue;
            }
            let Some(view) = self.session.projected() else {
                continue;
            };
            let runtime = view.context_runtime_id.clone();
            let source = self
                .session
                .logical_projection
                .as_ref()
                .map(|projection| projection.origin.runtime_id.clone())
                .unwrap_or_else(|| view.conversation.runtime_id.clone());
            let selection = None;
            for event in events {
                let text = match &event.kind {
                    api::EventKind::InputRequired {
                        interaction_ref,
                        recipient,
                    } => {
                        let Ok(Reference::Device {
                            object:
                                Object::Interaction {
                                    conversation,
                                    turn,
                                    interaction,
                                },
                            ..
                        }) = interaction_ref.parse::<Reference>()
                        else {
                            continue;
                        };
                        if !self.mcp_session(&conversation).is_some_and(|session| {
                            session
                                .mcp_turn
                                .as_ref()
                                .is_some_and(|bound| bound.id == turn)
                                && pending(session, &interaction).is_some()
                        }) {
                            let _ = self.ledger().handle_wake(&principal, event.sequence, true);
                            continue;
                        }
                        let action = match recipient {
                            api::Recipient::Initiator => {
                                "可自行决定是否用 velune_read 查看问题，获得答复权限时可用 velune_answer，或继续其他工作。"
                            }
                            api::Recipient::Human => {
                                "此交互由人处理。可自行决定是否用 velune_read 查看状态，或继续其他工作。"
                            }
                        };
                        format!(
                            "【Velune 协作通知】turn.input_required
{}
{interaction_ref}
{action}",
                            event.turn_ref
                        )
                    }
                    api::EventKind::Finished { terminal_state } => format!(
                        "【Velune 协作通知】turn.finished
{}
{}
可自行决定是否用 velune_read 查看，或继续其他工作。",
                        event.turn_ref,
                        terminal_state.as_str(),
                    ),
                };
                if self
                    .ledger()
                    .handle_wake(&principal, event.sequence, true)
                    .is_err()
                {
                    break;
                }
                let mut diagnostic = super::super::wake_diagnostics::WakeDiagnostic {
                    conversation_id_sha256: velune_telemetry::diagnostic_id(&id),
                    runtime_id: runtime.clone(),
                    source_id: velune_telemetry::diagnostic_id(&event.turn_ref),
                    sequence: event.sequence,
                    turn_operation_id: None,
                };
                diagnostic.emit("dispatching", "local_wake");
                let previous_turn = self
                    .session
                    .turn_observation
                    .as_ref()
                    .map(|op| op.operation_id.clone());
                let (result, ticket, _) = self.dispatch_send(|core| {
                    core.send_turn(crate::local::conversations::TurnRequest {
                        question_id: None,
                        submission_id: None,
                        cohub_source: velune_agent_runtime::cohub::CohubPromptSource::PublicApi,
                        source_runtime_id: source,
                        conversation_id: id,
                        runtime_id: runtime,
                        selection,
                        turn: crate::ComposedTurn {
                            ignore_daily_limit: false,
                            text,
                            effort: None,
                            permission_mode: None,
                            attachments: vec![],
                        },
                    })
                });
                diagnostic.turn_operation_id = self
                    .session
                    .turn_observation
                    .as_ref()
                    .filter(|op| Some(&op.operation_id) != previous_turn.as_ref())
                    .map(|op| op.operation_id.clone());
                if let Some(ticket) = ticket {
                    diagnostic.emit("pending", "awaiting_submission_receipt");
                    self.collaboration
                        .wake_diagnostics
                        .insert(ticket, diagnostic);
                } else if result.as_ref().is_ok_and(|result| {
                    matches!(
                        result.submission_receipt,
                        Some(crate::SubmissionReceipt::Queued { .. })
                    )
                }) {
                    diagnostic.emit("queued", "native_queue");
                } else {
                    diagnostic.complete(result.as_ref().map(|_| ()));
                }
                if result.is_err_and(|error| {
                    matches!(
                        error,
                        RuntimeError::Busy(_) | RuntimeError::OutstandingWork(_)
                    )
                }) {
                    let _ = self.ledger().handle_wake(&principal, event.sequence, false);
                }
                break;
            }
        }
        self.focus_key(home);
    }
}

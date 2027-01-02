use super::*;
use crate::local::conversations::TurnRequest;
use api::server::local::{FollowUp, Policy};

pub(super) fn steer_receipt(
    reference: &str,
    result: std::result::Result<(), RuntimeError>,
) -> Result {
    if let Err(error) = result
        && !error.delivery_accepted()
    {
        return Err(failure(error));
    }
    Ok(json!({"turn_ref":reference, "state":"steered"}))
}

impl CoreRuntime {
    pub(in crate::local::collaboration) fn mcp_follow_up(
        &mut self,
        caller: McpCaller,
        request: FollowUp,
        reply: Reply,
    ) {
        let home = self.session.key;
        let mut pending = None;
        let mut keys = Vec::new();
        let outcome = (|| {
            let device = self.mcp_device()?;
            let Object::Turn { conversation, turn } = target_on(&device, &request.turn_ref)? else {
                return Err(invalid("补充消息需要 turn_ref"));
            };
            caller.authorize(&conversation, Action::Send)?;
            if caller
                .local_session()
                .is_some_and(|local| local.conversation_id == conversation)
            {
                return Err(invalid("不能向当前调用会话补充消息"));
            }
            if request.text.trim().is_empty() || request.text.len() > 128 * 1024 {
                return Err(invalid("补充消息须有正文且不超过 128 KiB"));
            }
            let key = ledger::key("key", &request.idempotency_key)?;
            let fingerprint = digest(&("follow_up", &request))?;
            if let Admission::Prior(prior) = self.admit_mcp_receipt(
                &caller,
                &request.turn_ref,
                std::slice::from_ref(&key),
                None,
                &fingerprint,
            )? {
                return prior;
            }
            keys.push(key);
            let record = self.checked_turn(&conversation, &turn)?;
            self.active_mcp_session(&conversation, &turn, &record)?;
            if !self.focus_existing(&conversation) {
                return Err(closed("session_closed"));
            }
            let message = crate::ComposedTurn {
                ignore_daily_limit: false,
                text: self.mcp_message_text(&caller, request.text),
                effort: None,
                permission_mode: None,
                attachments: vec![],
            };
            match request.policy {
                Policy::Queued => self.mcp_queue_message(&caller, &device, &conversation, message),
                Policy::Steer => {
                    let (result, ticket, _) =
                        self.dispatch_send(|core| core.steer_turn(&message, None, None));
                    if let Some(ticket) = ticket {
                        pending = Some((ticket, request.turn_ref.clone()));
                    }
                    steer_receipt(&request.turn_ref, result.map(|_| ()))
                }
            }
        })();
        self.focus_key(home);
        if let Some((ticket, turn_ref)) = pending {
            self.collaboration.controls.insert(
                ticket,
                Control::Steer {
                    principal: caller.principal,
                    turn_ref,
                    keys,
                    reply,
                },
            );
            self.finish_mcp_controls();
        } else {
            let _ = reply.send(self.settle_mcp_receipt(&caller.principal, &keys, outcome));
        }
    }

    fn mcp_queue_message(
        &mut self,
        caller: &McpCaller,
        device: &str,
        conversation: &str,
        message: crate::ComposedTurn,
    ) -> Result {
        if self.is_cohub_context() {
            return Err(Error::new(Code::Unsupported, "Cohub 排队消息由服务端管理"));
        }
        self.require_queue_access().map_err(failure)?;
        let (runtime_id, source_runtime_id, selection) = self.mcp_existing_target(None)?;
        self.resolve_turn_request(&runtime_id, conversation, selection.as_ref(), &message)
            .map_err(failure)?;
        let id = ledger::identity()?;
        let wake = self.wake_conversation(caller);
        let delivery = if wake.is_some() {
            api::Delivery::LocalWake
        } else {
            api::Delivery::Pull
        };
        self.ledger().begin_turn(ledger::NewTurn {
            id: &id,
            conversation,
            principal: &caller.principal,
            notify: true,
            wake_conversation: wake,
            first_turn_runtime: None,
            state: "queued",
        })?;
        let position = self.session.send_queue.push_mcp(
            id.clone(),
            TurnRequest {
                question_id: None,
                submission_id: None,
                cohub_source: velune_agent_runtime::cohub::CohubPromptSource::PublicApi,
                source_runtime_id,
                conversation_id: conversation.into(),
                runtime_id,
                selection,
                turn: message,
            },
        );
        Ok(json!({
            "conversation_ref":conversation_ref(device,conversation), "turn_ref":turn_ref(device,conversation,&id),
            "state":"queued", "position":position, "delivery":delivery,
        }))
    }

    pub(in crate::local) fn start_mcp_queued(
        &mut self,
        id: &str,
    ) -> std::result::Result<(), RuntimeError> {
        if self.session.mcp_turn.is_some() {
            return Err(RuntimeError::busy());
        }
        self.ledger()
            .turn_state(id, "sending", &[])
            .map_err(|_| RuntimeError::invalid("排队轮次无法登记发送状态"))?;
        let target = self
            .session
            .projected()
            .and_then(|view| self.resume_target(&view.context_runtime_id));
        self.bind_mcp_turn(id, target);
        Ok(())
    }

    pub(in crate::local) fn settle_mcp_queued(&mut self, id: &str, accepted: bool, unknown: bool) {
        let result = (|| -> Result<()> {
            let record = self.ledger().turn(id)?;
            if record.state == "queued" && accepted {
                // The user folded the queued message into a live turn instead of starting a new one.
                return self
                    .record_mcp_fact(id, Fact::Finished(api::TerminalState::Cancelled, &[]));
            }
            if record.state != "sending" {
                return Ok(());
            }
            if accepted {
                if let Some(bound) = self
                    .session
                    .mcp_turn
                    .as_mut()
                    .filter(|bound| bound.id == id)
                {
                    bound.awaiting_acceptance = false;
                }
                return self.accept_mcp_turn(id);
            }
            if self
                .session
                .mcp_turn
                .as_ref()
                .is_some_and(|bound| bound.id == id)
            {
                self.session.mcp_turn = None;
            }
            self.ledger()
                .turn_state(id, if unknown { "outcome_unknown" } else { "queued" }, &[])
        })();
        if let Err(error) = result {
            tracing::warn!(%error, "MCP queue delivery could not be recorded");
        }
        self.collaboration.events.send_modify(|_| {});
    }

    pub(in crate::local) fn cancel_mcp_queued(
        &self,
        id: &str,
    ) -> std::result::Result<(), RuntimeError> {
        self.record_mcp_fact(id, Fact::Finished(api::TerminalState::Cancelled, &[]))
            .map_err(|_| RuntimeError::invalid("排队轮次无法登记取消状态"))
    }
}

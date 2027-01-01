use super::*;

mod interrupts;

pub enum CodexCommand {
    Send(crate::TurnInput),
    Resume {
        effort: Option<String>,
        permission_mode: Option<String>,
    },
    Steer(crate::TurnInput),
    Compact,
    Cancel,
    StopBackground,
    StopChild {
        conversation_id: String,
    },
    Reply {
        interaction_id: String,
        reply: RuntimeInteractionReply,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum CodexAdmissionError {
    #[error("Codex requires synchronous preparation at the initialization boundary")]
    NeedsPreparation,
    #[error("Codex 当前没有可停止的子 Agent 轮次")]
    NoInterruptTargets,
    #[error("{0}")]
    Rejected(#[from] Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexOperationTicket {
    pub session: String,
    pub generation: u64,
    pub sequence: u64,
    pub request_id: Value,
}

#[derive(Debug)]
pub struct CodexOperationReceipt {
    pub ticket: CodexOperationTicket,
    pub delivery: CodexDelivery,
    pub physical_write: Option<crate::WriteFact>,
}

#[derive(Debug)]
pub enum CodexDelivery {
    Accepted {
        thread_id: Option<String>,
        turn_id: Option<String>,
    },
    Written,
    Rejected {
        error: Value,
    },
    Indeterminate {
        detail: String,
    },
    Interrupts {
        children: Vec<CodexInterruptReceipt>,
    },
}

#[derive(Debug)]
pub struct CodexInterruptReceipt {
    pub thread_id: String,
    pub turn_id: String,
    pub request_id: Option<u64>,
    pub delivery: CodexInterruptDelivery,
}
#[derive(Debug)]
pub enum CodexInterruptDelivery {
    Accepted,
    Rejected { error: Value },
    Indeterminate { detail: String },
    NotDispatched,
}

const MAX_INTERRUPT_TARGETS: usize = 64;
const COMMAND_CAPACITY: usize = 16;
const REPLY_RESERVE: usize = 4;

#[derive(Default)]
pub(in crate::native) struct Commands {
    pub(in crate::native) enabled: bool,
    generation: u64,
    next: u64,
    pending: BTreeMap<u64, CommandOperation>,
    receipts: std::collections::VecDeque<CodexOperationReceipt>,
    retention: BTreeMap<u64, DataRetention>,
    late_retention: BTreeMap<u64, DataRetention>,
    early: crate::native::retention::RetainedRecords,
    failed_writes: BTreeMap<
        u64,
        (
            Retained<CodexOperationTicket>,
            crate::transport::WriteReceipt,
        ),
    >,
}
impl Commands {
    pub(in crate::native) fn next_deadline(&self) -> Option<std::time::Instant> {
        self.pending.values().map(|op| op.deadline).min()
    }
}

struct CommandOperation {
    ticket: CodexOperationTicket,
    deadline: std::time::Instant,
    kind: CommandOperationKind,
}
struct CommandRetention {
    command: DataRetention,
    public_ticket: DataRetention,
    late_write: DataRetention,
}
enum CommandOperationKind {
    Send {
        title: String,
        started: Option<String>,
        ended: bool,
        resuming: bool,
        effort: Option<String>,
        permission_mode: Option<String>,
    },
    Steer {
        turn: String,
    },
    Compact,
    Cancel {
        turn: String,
    },
    Reply {
        interaction_id: String,
        write: crate::transport::WriteReceipt,
    },
    Interrupts(Interrupts),
}
struct InterruptTarget {
    thread: String,
    turn: String,
}
struct Interrupts {
    waiting: std::collections::VecDeque<InterruptTarget>,
    pending: BTreeMap<u64, InterruptTarget>,
    settled: Vec<CodexInterruptReceipt>,
}
impl InterruptTarget {
    fn receipt(
        self,
        request_id: Option<u64>,
        delivery: CodexInterruptDelivery,
    ) -> CodexInterruptReceipt {
        CodexInterruptReceipt {
            thread_id: self.thread,
            turn_id: self.turn,
            request_id,
            delivery,
        }
    }
}
impl Interrupts {
    fn delivery(mut self, failure: &str) -> CodexDelivery {
        self.settled
            .extend(self.pending.into_iter().map(|(id, target)| {
                target.receipt(
                    Some(id),
                    CodexInterruptDelivery::Indeterminate {
                        detail: failure.into(),
                    },
                )
            }));
        self.settled.extend(
            self.waiting
                .into_iter()
                .map(|target| target.receipt(None, CodexInterruptDelivery::NotDispatched)),
        );
        CodexDelivery::Interrupts {
            children: self.settled,
        }
    }
}
impl Commands {
    fn retain(&mut self, sequence: u64, retention: DataRetention) {
        let old = self.retention.remove(&sequence).unwrap_or_default();
        self.retention.insert(sequence, old.merge(retention));
    }
    pub(in crate::native) fn pending(&self) -> bool {
        !self.pending.is_empty()
    }
    pub(in crate::native) fn starting_turn(&self) -> bool {
        self.pending
            .values()
            .any(|op| matches!(op.kind, CommandOperationKind::Send { .. }))
    }
    fn finish(&mut self, sequence: u64, delivery: CodexDelivery) {
        if let Some(op) = self.pending.remove(&sequence) {
            self.late_retention.remove(&sequence);
            self.receipts.push_back(CodexOperationReceipt {
                ticket: op.ticket,
                delivery,
                physical_write: None,
            });
        }
    }
    pub(in crate::native) fn invalidate(&mut self, detail: &str) {
        for (sequence, op) in std::mem::take(&mut self.pending) {
            let delivery = match op.kind {
                CommandOperationKind::Interrupts(group) => group.delivery(detail),
                CommandOperationKind::Reply { write, .. } => {
                    self.failed_writes.insert(
                        sequence,
                        (
                            Retained::from_parts(
                                op.ticket.clone(),
                                self.late_retention.remove(&sequence).unwrap_or_default(),
                            ),
                            write,
                        ),
                    );
                    CodexDelivery::Indeterminate {
                        detail: detail.into(),
                    }
                }
                _ => CodexDelivery::Indeterminate {
                    detail: detail.into(),
                },
            };
            self.late_retention.remove(&sequence);
            self.receipts.push_back(CodexOperationReceipt {
                ticket: op.ticket,
                delivery,
                physical_write: None,
            });
        }
        self.early = Default::default();
    }
    pub(in crate::native) fn next_generation(&mut self) -> Result<()> {
        self.invalidate("Codex connection replaced; mutation was not replayed");
        self.failed_writes.clear();
        self.generation = self
            .generation
            .checked_add(1)
            .ok_or_else(|| Error::new("Codex connection generation exhausted"))?;
        Ok(())
    }
}

impl NativeSession {
    pub fn enqueue_codex_submission_in_mode(
        &mut self,
        command: CodexCommand,
        plan: SendPlan,
        mode: Option<CodexCollaborationMode>,
        deadline: std::time::Instant,
    ) -> std::result::Result<Retained<CodexOperationTicket>, CodexAdmissionError> {
        let model = match plan {
            SendPlan::Write {
                live_changes: LiveChanges::CodexModel(model),
            } => CodexModelRequest::from_choice(model),
            SendPlan::Write { .. } => CodexModelRequest::Session,
            SendPlan::Hold { .. } => return Err(CodexAdmissionError::NeedsPreparation),
            plan => {
                let (effort, permission) = match &command {
                    CodexCommand::Send(input) => {
                        (input.effort.as_deref(), input.permission_mode.as_deref())
                    }
                    CodexCommand::Resume {
                        effort,
                        permission_mode,
                    } => (effort.as_deref(), permission_mode.as_deref()),
                    _ => (None, None),
                };
                self.apply_send_plan(plan, effort, permission, true)?;
                CodexModelRequest::Session
            }
        };
        self.enqueue_codex_command_with_model(command, model, mode, deadline)
    }

    fn enqueue_codex_command_with_model(
        &mut self,
        command: CodexCommand,
        model: CodexModelRequest,
        mode: Option<CodexCollaborationMode>,
        deadline: std::time::Instant,
    ) -> std::result::Result<Retained<CodexOperationTicket>, CodexAdmissionError> {
        use std::time::Instant;
        if self.config.kind != NativeKind::Codex166 {
            return Err(Error::new("Not a Codex session").into());
        }
        if self.failed
            || self.process_ended
            || (self.restart_needed()
                && matches!(command, CodexCommand::Send(_) | CodexCommand::Resume { .. }))
        {
            return Err(CodexAdmissionError::NeedsPreparation);
        }
        if let Err(error) = self
            .codex_harvest_commands()
            .and_then(|()| self.rpc.check_failure())
        {
            self.fail_connection(&error);
            return Err(error.into());
        }
        let is_reply = matches!(
            command,
            CodexCommand::Reply { .. }
                | CodexCommand::Cancel
                | CodexCommand::StopBackground
                | CodexCommand::StopChild { .. }
        );
        let count = self.codex.commands.pending.len() + self.codex.commands.receipts.len();
        if count
            >= if is_reply {
                COMMAND_CAPACITY
            } else {
                COMMAND_CAPACITY - REPLY_RESERVE
            }
        {
            return Err(
                Error::with_code("Codex command/receipt capacity full", "queue_full").into(),
            );
        }
        if deadline <= Instant::now() {
            return Err(Error::with_code(
                "Codex command deadline already expired; not dispatched",
                "timeout",
            )
            .into());
        }
        let sequence = self
            .codex
            .commands
            .next
            .checked_add(1)
            .ok_or_else(|| Error::new("Codex operation sequence exhausted"))?;
        let command_retention = self
            .data
            .try_clone(crate::native::retention::command_data_owner)?;
        let retention = CommandRetention {
            public_ticket: command_retention.try_clone().map_err(retention_error)?,
            late_write: command_retention.try_clone().map_err(retention_error)?,
            command: command_retention,
        };
        let (method, params, kind) = match command {
            CodexCommand::Send(input) => self.codex_admit_turn(&input, false, &model, mode)?,
            CodexCommand::Resume {
                effort,
                permission_mode,
            } => {
                if self.side {
                    return Err(Error::new("Side contexts cannot resume").into());
                }
                self.codex_admit_turn(
                    &crate::TurnInput {
                        text: String::new(),
                        images: vec![],
                        effort,
                        permission_mode,
                    },
                    true,
                    &model,
                    mode,
                )?
            }
            CodexCommand::Steer(input) => {
                if !self.can_steer() || self.turn_id.is_none() {
                    return Err(Error::new("Codex has no steerable turn").into());
                }
                if input.text.trim().is_empty() && input.images.is_empty() {
                    return Err(Error::new("Empty message").into());
                }
                self.require_codex_steer_permission(&input)?;
                (
                    "turn/steer",
                    json!({"threadId":self.native_id,"expectedTurnId":self.turn_id,"input":codex_input(&input)}),
                    CommandOperationKind::Steer {
                        turn: self.turn_id.clone().expect("validated steer turn"),
                    },
                )
            }
            CodexCommand::Compact => {
                let thread = self
                    .native_id
                    .as_deref()
                    .ok_or_else(|| Error::new("Codex 没有活动会话"))?;
                (
                    "thread/compact/start",
                    json!({"threadId":thread}),
                    CommandOperationKind::Compact,
                )
            }
            CodexCommand::Cancel => {
                let turn = self
                    .turn_id
                    .clone()
                    .filter(|_| self.turn_running())
                    .ok_or_else(|| Error::new("Codex has no identified running turn"))?;
                (
                    "turn/interrupt",
                    json!({"threadId":self.native_id,"turnId":turn}),
                    CommandOperationKind::Cancel { turn },
                )
            }
            CodexCommand::StopBackground | CodexCommand::StopChild { .. } => {
                let child = match command {
                    CodexCommand::StopChild { conversation_id } => {
                        let runtime = &self
                            .snapshot
                            .as_ref()
                            .ok_or_else(|| Error::new("Codex has no snapshot"))?
                            .conversation
                            .runtime_id;
                        let thread = conversation_id
                            .strip_prefix(&format!("{runtime}:"))
                            .filter(|id| Some(*id) != self.native_id.as_deref())
                            .ok_or_else(|| {
                                Error::new("Child identity does not belong to this execution")
                            })?;
                        if !self.codex.activity.threads.contains_key(thread) {
                            return Err(Error::new(
                                "Child no longer belongs to this live work ledger",
                            )
                            .into());
                        }
                        Some(thread.to_owned())
                    }
                    _ if self.has_active_background_terminals() => {
                        return Err(Error::new("请在后台任务面板中停止 Codex 后台终端").into());
                    }
                    _ => None,
                };
                let targets = self
                    .codex_interrupt_targets()
                    .filter(|(thread, _)| child.as_deref().is_none_or(|id| id == *thread))
                    .map(|(thread, turn)| InterruptTarget {
                        thread: thread.to_owned(),
                        turn: turn.to_owned(),
                    })
                    .take(MAX_INTERRUPT_TARGETS + 1)
                    .collect::<std::collections::VecDeque<_>>();
                if targets.is_empty() {
                    return Err(CodexAdmissionError::NoInterruptTargets);
                }
                if targets.len() > MAX_INTERRUPT_TARGETS {
                    return Err(Error::with_code(
                        "Codex interrupt target capacity full; nothing dispatched",
                        "queue_full",
                    )
                    .into());
                }
                self.rpc.defer_cleanup();
                self.codex.commands.enabled = true;
                return Ok(self.codex_install_retained_operation(
                    retention,
                    sequence,
                    Value::Null,
                    deadline,
                    CommandOperationKind::Interrupts(Interrupts {
                        waiting: targets,
                        pending: BTreeMap::new(),
                        settled: vec![],
                    }),
                ));
            }
            CodexCommand::Reply {
                interaction_id,
                reply,
            } => {
                if self.codex.commands.pending.values().any(|op| {
                    matches!(&op.kind,
                    CommandOperationKind::Reply { interaction_id: id, .. } if *id == interaction_id)
                }) {
                    return Err(Error::new("Reply already admitted; do not replay").into());
                }
                let pending = self
                    .interactions
                    .get(&interaction_id)
                    .ok_or_else(|| Error::new("Interaction expired"))?;
                let result = Self::codex_reply_result(pending, reply)?;
                let id = pending.id.clone();
                self.rpc.defer_cleanup();
                self.codex.commands.enabled = true;
                let dispatch_deadline = self.codex_dispatch_deadline(deadline);
                let write = self
                    .rpc
                    .enqueue_reply_receipt(&id, &result, dispatch_deadline)?;
                return Ok(self.codex_install_retained_operation(
                    retention,
                    sequence,
                    id,
                    deadline,
                    CommandOperationKind::Reply {
                        interaction_id,
                        write,
                    },
                ));
            }
        };
        self.rpc.defer_cleanup();
        self.codex.commands.enabled = true;
        if !is_reply && !self.rpc.command_write_available() {
            return Err(Error::with_code(
                "Codex ordinary writer capacity full; not dispatched",
                "queue_full",
            )
            .into());
        }
        let class = if is_reply {
            crate::transport::WriteClass::ProtocolReplyCancel
        } else {
            crate::transport::WriteClass::Ordinary
        };
        if let Err(error) = self
            .codex_harvest_commands()
            .and_then(|()| self.rpc.check_failure())
        {
            self.fail_connection(&error);
            return Err(error.into());
        }
        if std::time::Instant::now() >= deadline {
            return Err(Error::with_code(
                "Codex dispatch deadline expired; not dispatched",
                "timeout",
            )
            .into());
        }
        let dispatch_deadline = self.codex_dispatch_deadline(deadline);
        let request =
            self.rpc
                .enqueue_request_with_class(method, &params, class, dispatch_deadline)?;
        if let CommandOperationKind::Send {
            effort,
            permission_mode,
            ..
        } = &kind
        {
            self.codex.retry = crate::native::codex_retry::Retry {
                model,
                effort: effort.clone(),
                permission_mode: permission_mode.clone(),
                ..Default::default()
            };
        }
        Ok(self.codex_install_retained_operation(
            retention,
            sequence,
            json!(request),
            deadline,
            kind,
        ))
    }

    pub(super) fn codex_compat_submission(
        &mut self,
        command: CodexCommand,
        model: CodexModelRequest,
        mode: Option<CodexCollaborationMode>,
    ) -> Result<()> {
        let deadline = std::time::Instant::now() + rpc::CONTROL_TIMEOUT;
        let ticket = self
            .enqueue_codex_command_with_model(command, model, mode, deadline)
            .map_err(|error| Error::with_code(error.to_string(), "submission_not_sent"))?;
        loop {
            let polled = self.poll();
            if let Some(receipt) = self.codex_take_receipt(&ticket) {
                return match &receipt.delivery {
                    CodexDelivery::Accepted { .. } => Ok(()),
                    CodexDelivery::Rejected { error } => Err(Error::with_code(
                        format!("Codex 拒绝输入：{error}"),
                        "submission_rejected",
                    )),
                    delivery => Err(Error::with_code(
                        format!("Codex 输入接纳未知：{delivery:?}"),
                        "submission_indeterminate",
                    )),
                };
            }
            polled?;
            self.rpc.wait_for_poll(deadline)?;
        }
    }

    fn codex_admit_turn(
        &self,
        input: &crate::TurnInput,
        resuming: bool,
        model: &CodexModelRequest,
        mode: Option<CodexCollaborationMode>,
    ) -> Result<(&'static str, Value, CommandOperationKind)> {
        self.ensure_idle()?;
        if !resuming && input.text.trim().is_empty() && input.images.is_empty() {
            return Err(Error::new("Empty message"));
        }
        let mut params = self.codex_turn_params(input, model, resuming)?;
        if let Some(mode) = mode {
            let model = params["model"]
                .as_str()
                .or_else(|| {
                    self.native_selection
                        .as_ref()
                        .map(|model| model.id.as_str())
                })
                .ok_or_else(|| Error::new("选择 Codex 协作模式需要已知模型"))?;
            let mode = match mode {
                CodexCollaborationMode::Default => "default",
                CodexCollaborationMode::Plan => "plan",
            };
            params["collaborationMode"] = json!({
                "mode": mode,
                "settings": {"model": model, "reasoning_effort": input.effort, "developer_instructions": null}
            });
        }
        Ok((
            "turn/start",
            params,
            CommandOperationKind::Send {
                title: crate::conversation::attachment_list::strip(&input.text)
                    .chars()
                    .take(640)
                    .collect(),
                started: None,
                ended: false,
                resuming,
                effort: input.effort.clone(),
                permission_mode: input.permission_mode.clone(),
            },
        ))
    }

    fn codex_install_retained_operation(
        &mut self,
        retention: CommandRetention,
        sequence: u64,
        request_id: Value,
        deadline: std::time::Instant,
        kind: CommandOperationKind,
    ) -> Retained<CodexOperationTicket> {
        self.codex.commands.retain(sequence, retention.command);
        self.codex
            .commands
            .late_retention
            .insert(sequence, retention.late_write);
        let ticket = self.codex_install_operation(sequence, request_id, deadline, kind);
        Retained::from_parts(ticket, retention.public_ticket)
    }

    fn codex_install_operation(
        &mut self,
        sequence: u64,
        request_id: Value,
        deadline: std::time::Instant,
        kind: CommandOperationKind,
    ) -> CodexOperationTicket {
        let ticket = CodexOperationTicket {
            session: self.epoch.clone(),
            generation: self.codex.commands.generation,
            sequence,
            request_id,
        };
        self.codex.commands.next = sequence;
        self.codex.commands.pending.insert(
            sequence,
            CommandOperation {
                ticket: ticket.clone(),
                deadline,
                kind,
            },
        );
        self.rpc.readiness.notify();
        ticket
    }

    fn codex_begin_command_turn(&mut self, turn: &str, resuming: bool) {
        self.data.replace(DataOwner::Turn);
        self.codex.turn_error = None;
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.executions.begin(ExecutionKind::UserTurn, resuming);
            snapshot.follow_up.can_resume = false;
        }
        self.codex_bind_turn(turn);
        self.running();
    }
}

mod delivery;

#[cfg(all(test, unix))]
mod tests;

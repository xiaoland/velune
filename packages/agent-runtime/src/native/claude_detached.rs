use super::*;
use crate::execution::{DetachedSessionHandle, DetachedSessionState};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Default)]
pub(super) struct State {
    pub(super) host_mcp_requested: bool,
    pub(super) replaying: bool,
    handle: Option<DetachedSessionHandle>,
    accepted_input: Option<String>,
    initialization_id: Option<String>,
    interrupt_id: Option<String>,
    live_settings: BTreeMap<String, Value>,
    cleanup: Option<Receiver<crate::execution::Result<crate::execution::DetachedSessionStatus>>>,
}

impl State {
    pub(super) fn launch(
        &mut self,
        config: &NativeConfig,
        session: &SessionLaunch<'_>,
    ) -> Result<rpc::RpcClient> {
        let mut command = NativeSession::claude_command(config, Some(session))?;
        command.env_remove("VELUNE_GATEWAY_TOKEN");
        let generation = claude::claude_uuid()?;
        let connection = config.execution.launch_detached(
            claude::prepare_session(config, command, Some(session)),
            config.os_home.as_deref(),
            &config.environment_settings,
            session.native_id,
            &generation,
            Some(&config.resources_directory),
        )?;
        self.handle = Some(connection.handle.clone());
        self.accepted_input = None;
        Ok(rpc::RpcClient::spawn_detached(connection, &generation))
    }
}

impl NativeSession {
    pub fn attach_detached(
        config: NativeConfig,
        handle: &DetachedSessionHandle,
        source: Retained<ConversationSnapshot>,
        selection: Option<Retained<(Option<String>, String)>>,
        launched_effort: Option<String>,
    ) -> Result<Option<Self>> {
        let expected_id = format!("{}:{}", source.context_runtime_id, handle.session_id);
        if config.kind != NativeKind::ClaudeCode
            || source.conversation.id != expected_id
            || handle.resource_dir.as_deref() != Some(config.resources_directory.as_path())
        {
            return Err(Error::with_code(
                "Claude 分离会话身份不一致",
                "detached_identity",
            ));
        }
        let Some(connection) = config.execution.attach_detached(handle, 0)? else {
            return Ok(None);
        };
        if connection.status.status == DetachedSessionState::Finished
            && connection.status.terminal_reason.as_deref() != Some("pending_task_notification")
        {
            return Ok(None);
        }
        let actual_version = crate::version::check_version_at(
            config.kind.runtime_kind(),
            &config.binary,
            config.node_binary.as_deref(),
            &config.execution,
            config.os_home.as_deref(),
            &config.environment_settings,
        )?;
        let host_mcp_requested = !config.mcp_servers.is_empty();
        let mcp = crate::mcp::Prepared::new(&[], &config.execution, config.os_home.as_deref())?;
        let default_cwd = source
            .conversation
            .cwd
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(|| config.agent_dir.clone());
        let connection_id = claude::claude_uuid()?;
        let rpc = rpc::RpcClient::spawn_detached(connection, &connection_id);
        let mut session = Self::with_rpc(config, default_cwd, rpc, false, None, mcp)?;
        let (mut snapshot, retention) = source.into_parts();
        snapshot
            .pending_interactions
            .retain(|interaction| !interaction.requires_live_reply());
        snapshot.run_state = RunState::Idle;
        snapshot.actions.can_send = true;
        snapshot.actions.can_switch = true;
        snapshot.actions.can_cancel = false;
        snapshot.executions.current = None;
        session.set_native_thread(
            &handle.session_id,
            &snapshot.context_runtime_id,
            &snapshot.messages,
        );
        session.snapshot = Some(snapshot);
        session.diagnostic_process("started", "detached_connection");
        session.install_history_data(retention);
        if let Some(selection) = selection {
            session.select_native_model(selection)?;
            session.restart_required = false;
        }
        session.claude_set_version_capabilities(&actual_version);
        session.claude.bound_session_id = Some(handle.session_id.clone());
        session.claude.launched_effort = launched_effort;
        session
            .claude
            .applied_effort
            .clone_from(&session.claude.launched_effort);
        session.claude.effort_confirmed = true;
        session.claude.applied_model = session
            .native_selection
            .as_ref()
            .map(|model| model.id.clone());
        session.claude.start = claude::ClaudeStart::Resume;
        session.detached.host_mcp_requested = host_mcp_requested;
        session.detached.handle = Some(handle.clone());
        session.detached.replaying = true;
        let deadline = std::time::Instant::now() + rpc::CONTROL_TIMEOUT;
        while session.detached.replaying {
            let record = session.rpc.receive("replay_detached", deadline)?;
            session.claude_receive_record(record)?;
        }
        if session.claude_later_stopping() {
            session.claude_cancel()?;
        }
        for (_, request) in std::mem::take(&mut session.detached.live_settings) {
            match request["subtype"].as_str() {
                Some("set_model") => session.claude.model_unconfirmed = true,
                Some("set_permission_mode") => session.claude.permission_unconfirmed = true,
                Some("apply_flag_settings") => session.claude.effort_confirmed = false,
                _ => {}
            }
        }
        if let Some(snapshot) = &mut session.snapshot {
            snapshot
                .executions
                .confirm(&snapshot.message_identity_confirmations);
            snapshot.executions.retain(&snapshot.messages);
        }
        Ok(Some(session))
    }

    pub fn detached_handle(&self) -> Option<&DetachedSessionHandle> {
        self.detached.handle.as_ref()
    }

    pub fn survives_host_exit(&self) -> bool {
        self.detached.handle.is_some()
            && (!self.turn_running()
                || self.claude.detached_input_id.as_ref() == self.detached.accepted_input.as_ref()
                    && self.detached.accepted_input.is_some())
    }

    pub fn detach(&mut self) -> Result<()> {
        if self.detached.handle.is_none() {
            return self.shutdown();
        }
        self.rpc.shutdown();
        self.process_ended = true;
        Ok(())
    }

    pub(super) fn can_launch_detached(&self) -> bool {
        self.config.kind == NativeKind::ClaudeCode
            && self.config.execution.supports_detached_sessions()
            && !self.side
            && self.config.gateway.is_none()
            && !self.detached.host_mcp_requested
    }

    pub(super) fn cancel_detached_process(&mut self) -> Result<()> {
        self.terminate_detached_process()?;
        self.rpc.shutdown();
        self.process_ended = true;
        self.clear_requests();
        if self.turn_running() {
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.executions.finish(Some(TurnOutcome::Cancelled));
            }
            self.settle(RunState::Idle);
        }
        Ok(())
    }

    pub(super) fn terminate_detached_process(&mut self) -> Result<()> {
        let Some(handle) = self.detached.handle.as_ref() else {
            return Ok(());
        };
        let outcome = if let Some(cleanup) = self.detached.cleanup.take() {
            match cleanup.recv_timeout(rpc::CONTROL_TIMEOUT) {
                Ok(Ok(status)) => confirm_termination(status),
                Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    confirm_termination(self.config.execution.terminate_detached(handle)?)
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.detached.cleanup = Some(cleanup);
                    Err(Error::with_code("等待客机会话结束超时", "timeout"))
                }
            }
        } else {
            confirm_termination(self.config.execution.terminate_detached(handle)?)
        };
        outcome?;
        self.detached.handle = None;
        self.detached.cleanup = None;
        Ok(())
    }

    pub(super) fn start_detached_cleanup(&mut self) -> bool {
        let Some(handle) = self.detached.handle.clone() else {
            return false;
        };
        if self.detached.cleanup.is_none() {
            let execution = self.config.execution.clone();
            let (sender, receiver) = mpsc::sync_channel(1);
            self.detached.cleanup = Some(receiver);
            let readiness = self.rpc.readiness.clone();
            let terminate = move || {
                let _ = readiness.publish(&sender, execution.terminate_detached(&handle));
            };
            if crate::reaping::collecting() {
                crate::reaping::defer(terminate);
            } else {
                std::thread::spawn(terminate);
            }
        }
        true
    }

    pub(super) fn detached_cleanup_pending(&self) -> bool {
        self.detached.cleanup.is_some()
    }

    pub(super) fn poll_detached_cleanup(&mut self) -> Result<bool> {
        let Some(cleanup) = self.detached.cleanup.as_ref() else {
            return Ok(false);
        };
        let result = match cleanup.try_recv() {
            Ok(result) => result?,
            Err(TryRecvError::Empty) => return Ok(true),
            Err(TryRecvError::Disconnected) => {
                return Err(Error::with_code("客机清理服务已关闭", "detached_transport"));
            }
        };
        confirm_termination(result)?;
        self.detached.handle = None;
        self.detached.cleanup = None;
        self.rpc.shutdown();
        self.claude_settle_task_inventory();
        self.process_ended = true;
        Ok(true)
    }

    pub(super) fn confirm_detached_input(&mut self, id: &str) {
        self.detached.accepted_input = Some(id.into());
    }

    pub(super) fn claude_route_detached_record(&mut self, record: &mut Value) -> Result<bool> {
        if self.detached_handle().is_some() {
            match record["type"].as_str() {
                Some("velune_detached_input") => {
                    self.claude_detached_input(record["frame"].take())?;
                    return Ok(true);
                }
                Some("velune_detached_replay_complete") => {
                    self.detached.replaying = false;
                    return Ok(true);
                }
                Some("velune_detached_exit") => {
                    self.claude_detached_exit(record)?;
                    return Ok(true);
                }
                Some("control_response") if self.detached.replaying => {
                    self.claude_replay_control_response(record);
                }
                _ => {}
            }
        }
        Ok(false)
    }

    pub(super) fn claude_detached_input(&mut self, frame: Value) -> Result<()> {
        match frame["type"].as_str() {
            Some("control_response") if self.detached.replaying => {
                self.claude_expire_request(&frame["response"]["request_id"]);
            }
            Some("control_request") if self.detached.replaying => {
                let id = frame["request_id"].as_str().map(str::to_owned);
                match frame["request"]["subtype"].as_str() {
                    Some("initialize") if frame["request"].get("hooks").is_some() => {
                        self.detached.initialization_id = id;
                    }
                    Some("interrupt") => {
                        if frame["request"]["cancel_queued"] == true {
                            self.claude_mark_later_stop();
                        }
                        self.detached.interrupt_id = id;
                    }
                    Some(
                        "set_model"
                        | "set_permission_mode"
                        | "apply_flag_settings"
                        | "get_settings"
                        | "cancel_async_message",
                    ) => {
                        if let Some(id) = id {
                            self.detached
                                .live_settings
                                .insert(id, frame["request"].clone());
                        }
                    }
                    _ => {}
                }
            }
            Some("user") if frame["session_id"].as_str() == self.native_id.as_deref() => {
                let Some(id) = frame["uuid"].as_str() else {
                    return Ok(());
                };
                if self.detached.replaying {
                    if frame["priority"] == "later"
                        && self.claude_replay_later(
                            id,
                            &frame["message"]["content"],
                            crate::activity::record_unix_ms(&frame),
                        )
                    {
                        return Ok(());
                    }
                    if frame["priority"] == "later" && self.claude.result_is_terminal {
                        self.claude_finish_received_result()?;
                    }
                    self.claude_replay_user_input(
                        id,
                        &frame["message"]["content"],
                        crate::activity::record_unix_ms(&frame),
                    );
                }
                if self.claude.detached_input_id.as_deref() == Some(id) {
                    self.detached.accepted_input = Some(id.into());
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn claude_replay_control_response(&mut self, record: &mut Value) {
        let response = &mut record["response"];
        let Some(id) = response["request_id"].as_str() else {
            return;
        };
        let request_id = id.to_owned();
        let success = response["subtype"] == "success";
        let initializing = self
            .detached
            .initialization_id
            .take_if(|pending| pending == id)
            .is_some();
        let interrupting = self
            .detached
            .interrupt_id
            .take_if(|pending| pending == id)
            .is_some();
        if initializing && success {
            self.claude.session_state =
                claude::SessionState::from_record(&response["response"]["session_state"]);
            self.claude_store_model_catalog(&mut response["response"]);
        }
        if let Some(request) = self.detached.live_settings.remove(&request_id)
            && success
        {
            let settings = &response["response"];
            match request["subtype"].as_str() {
                Some("cancel_async_message") => {
                    if let Some(id) = request["message_uuid"].as_str() {
                        self.claude_later_cancel_receipt(id, settings);
                    }
                }
                Some("set_model") => {
                    self.claude.model_unconfirmed =
                        settings["model"].as_str().is_none_or(str::is_empty);
                    if !self.claude.model_unconfirmed
                        && let Some(model) = request["model"].as_str()
                    {
                        self.claude_confirm_model(model);
                    }
                }
                Some("set_permission_mode") => {
                    let mode = settings["mode"]
                        .as_str()
                        .and_then(claude::claude_permission_mode);
                    self.claude.permission_unconfirmed = mode
                        != request["mode"]
                            .as_str()
                            .and_then(claude::claude_permission_mode);
                    if !self.claude.permission_unconfirmed {
                        self.claude.permission_mode = mode.map(str::to_owned);
                    }
                }
                Some("apply_flag_settings") => {
                    self.claude.applied_effort = request["settings"]["effortLevel"]
                        .as_str()
                        .map(str::to_owned);
                    self.claude.effort_confirmed = false;
                }
                Some("get_settings") => {
                    self.claude.effort_confirmed = send_plan::claude_effort_matches(
                        settings,
                        self.claude.applied_effort.as_deref(),
                    );
                }
                _ => {}
            }
        }
        if interrupting && success {
            if self.claude_later_stopping() {
                self.claude_interrupt_receipt(&response["response"]);
            }
            if self.turn_running() {
                self.stopping(false);
            }
        }
    }

    pub(super) fn claude_detached_exit(&mut self, record: &Value) -> Result<()> {
        let code = record["exit_code"]
            .as_i64()
            .map_or_else(|| "未知".into(), |code| code.to_string());
        let replay_limit = record["terminal_reason"] == "replay_limit";
        self.claude.task_refresh = None;
        self.claude.task_refresh_issue = None;
        self.claude.task_issue = Some(if replay_limit {
            "客机回放记录已达上限，Claude Code 轮次已停止。".into()
        } else {
            format!("客机 Claude Code 已退出（退出码 {code}）。")
        });
        if record["terminal_reason"] == "pending_task_notification" {
            self.claude_wakeup_exit_notice(&format!("退出码 {code}"));
        } else {
            self.claude_pending_wakeup_notice(&format!("退出码 {code}"));
        }
        self.process_ended = true;
        self.rpc.shutdown();
        self.detached.handle = None;
        self.detached.cleanup = None;
        self.clear_requests();
        if self.turn_running() {
            if self.claude.result_is_terminal {
                self.claude_finish_received_result()?;
            } else {
                self.failed = true;
                self.settle(RunState::Failed);
                if replay_limit {
                    self.notice("客机回放记录已达上限，Claude Code 轮次已停止。");
                } else {
                    self.notice(&format!(
                        "客机 Claude Code 已退出（退出码 {code}），未收到轮次结果。"
                    ));
                }
            }
        }
        Ok(())
    }
}

fn confirm_termination(status: crate::execution::DetachedSessionStatus) -> Result<()> {
    if matches!(
        status.status,
        DetachedSessionState::Finished
            | DetachedSessionState::Missing
            | DetachedSessionState::Terminated
    ) {
        Ok(())
    } else {
        Err(Error::with_code(
            "客机未确认会话已停止",
            "detached_transport",
        ))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn record(session: &mut NativeSession, record: Value) {
        session
            .claude_receive_record(Retained::from_parts(record, Default::default()))
            .unwrap();
    }

    fn user(id: &str, text: &str) -> Value {
        json!({"type":"velune_detached_input","frame":{
            "type":"user","uuid":id,"session_id":"parent","message":{"content":[{"type":"text","text":text}]}
        }})
    }

    fn approval(id: &str) -> Value {
        json!({"type":"control_request","request_id":id,
            "request":{"subtype":"can_use_tool","tool_name":"Bash","input":{}}})
    }

    fn replay_session() -> super::super::claude_protocol_tests::Fixture {
        let mut fixture = super::super::claude_protocol_tests::Fixture::connect("replay");
        let session = &mut fixture.session;
        session.detached.handle = Some(DetachedSessionHandle {
            target: crate::execution::ExecutionTarget::Local,
            id: "detached".into(),
            generation: "generation".into(),
            guest_id: "guest".into(),
            session_id: "parent".into(),
            resource_dir: None,
        });
        session.detached.replaying = true;
        fixture
    }

    #[test]
    fn detached_replay_retains_only_unanswered_approvals() {
        let mut fixture = replay_session();
        let session = &mut fixture.session;
        record(session, user("first", "first input"));
        record(session, approval("answered"));
        record(
            session,
            json!({"type":"velune_detached_input","frame":{
                "type":"control_response","response":{"subtype":"success","request_id":"answered"}
            }}),
        );
        record(session, approval("cancelled"));
        record(
            session,
            json!({"type":"control_cancel_request","request_id":"cancelled"}),
        );
        record(session, approval("pending"));
        record(session, json!({"type":"velune_detached_replay_complete"}));
        assert!(session.turn_running());
        assert!(session.survives_host_exit());
        assert_eq!(session.interactions.len(), 1);
        let pending = session.interactions.values().next().unwrap();
        assert_eq!(pending.id, "pending");
        assert_eq!(session.snapshot().unwrap().messages[0].id, "first");
        assert_eq!(session.snapshot().unwrap().pending_interactions.len(), 1);
        assert!(!session.detached.replaying);
        session.detached.handle = None;
    }

    #[test]
    fn detached_replay_matches_native_history_by_record_uuid() {
        let mut fixture = replay_session();
        let session = &mut fixture.session;
        session.message(Message {
            id: "durable-answer".into(),
            role: MessageRole::Assistant,
            blocks: vec![MessageBlock::Text {
                text: "answer from native history".into(),
            }],
            completed: true,
            timestamp_unix_ms: Some(42),
            timestamp_is_observed: false,
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
        });
        record(session, user("first", "prompt"));
        record(
            session,
            json!({"type":"stream_event","event":{
                "type":"message_start","message":{"id":"sdk-answer"}
            }}),
        );
        record(
            session,
            json!({"type":"stream_event","event":{
                "type":"content_block_delta","delta":{"type":"text_delta","text":"partial answer"}
            }}),
        );
        record(
            session,
            json!({"type":"assistant","uuid":"durable-answer","message":{
                "id":"sdk-answer","content":[{"type":"text","text":"answer from stream"}]
            }}),
        );
        let messages = &session.snapshot().unwrap().messages;
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].timestamp_unix_ms, Some(42));
        assert!(messages.iter().all(|message| message.id != "sdk-answer"));
        record(
            session,
            json!({"type":"result", "subtype":"success", "user_message_uuids":["first"]}),
        );
        record(
            session,
            json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
        );
        let snapshot = session.snapshot().unwrap();
        let ends = snapshot.execution_ends();
        let completed = ends
            .get("first")
            .expect("the durable answer replaces the SDK stream");
        assert_eq!(completed.record.outcome, Some(TurnOutcome::Completed));
        assert_eq!(completed.record.message_ids, ["first", "durable-answer"]);
        session.detached.handle = None;
    }

    #[test]
    fn detached_replay_preserves_input_order_and_sent_image_bytes() {
        let mut fixture = replay_session();
        let mut input = user("first", "describe");
        input["frame"]["message"]["content"].as_array_mut().unwrap().insert(0,
            json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"YWJj"}}));
        record(&mut fixture.session, input);
        fixture.session.detached.handle = None;
        let snapshot = fixture.session.snapshot().unwrap();
        let replay = snapshot.messages.iter().find(|m| m.id == "first").unwrap();
        let mut live = replay.clone();
        live.blocks[0] = MessageBlock::Image {
            media_type: Some("image/png".into()),
            source: ImageSource::sent_file("already-deleted.png".into(), b"abc"),
        };
        assert!(live.same_input_content(replay));
        live.blocks.swap(0, 1);
        assert!(live.same_input_content(replay));
        assert!(
            !live
                .input_content_evidence()
                .matches(&replay.input_content_evidence(), false)
        );
        live.blocks.swap(0, 1);
        live.blocks[0] = MessageBlock::Image {
            media_type: Some("image/png".into()),
            source: ImageSource::sent_file("already-deleted.png".into(), b"def"),
        };
        assert!(!live.same_input_content(replay));
    }

    #[test]
    fn detached_replay_projects_completed_turn_and_next_active_input() {
        let mut fixture = replay_session();
        let session = &mut fixture.session;
        record(session, user("first", "first input"));
        record(
            session,
            json!({"type":"assistant","message":{"id":"answer",
            "content":[{"type":"text","text":"offline answer"}]}}),
        );
        record(
            session,
            json!({"type":"result","subtype":"success","user_message_uuid":"first"}),
        );
        record(
            session,
            json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
        );
        assert!(!session.turn_running());
        assert!(!session.process_ended);
        record(session, user("next", "next input"));
        record(session, user("steer", "steering input"));
        record(session, json!({"type":"velune_detached_replay_complete"}));
        let snapshot = session.snapshot().unwrap();
        assert_eq!(snapshot.run_state, RunState::Running);
        assert_eq!(snapshot.executions.records.len(), 2);
        assert_eq!(
            snapshot.executions.records[0].outcome,
            Some(TurnOutcome::Completed)
        );
        assert_eq!(
            snapshot
                .messages
                .iter()
                .map(|message| message.id.as_str())
                .collect::<Vec<_>>(),
            ["first", "answer", "next", "steer"]
        );
        assert!(
            snapshot
                .messages
                .iter()
                .all(|m| m.timestamp_unix_ms.is_none())
        );
        assert_eq!(session.turn_id.as_deref(), Some("next"));
        assert!(session.survives_host_exit());
        session.detached.handle = None;
    }

    #[test]
    fn detached_receipts_do_not_let_the_previous_result_consume_queued_input() {
        for shared in [true, false] {
            let mut fixture = replay_session();
            let session = &mut fixture.session;
            record(session, user("a", "text"));
            record(session, user("b", "text"));
            assert!(session.snapshot().unwrap().executions.record("b").is_none());
            let inputs = if shared {
                json!(["a", "b"])
            } else {
                json!(["a"])
            };
            record(
                session,
                json!({"type":"result","subtype":"success","user_message_uuids":inputs}),
            );
            if !shared {
                record(
                    session,
                    json!({"type":"command_lifecycle","state":"started","command_uuid":"b"}),
                );
                assert!(session.turn_running());
                record(
                    session,
                    json!({"type":"result","subtype":"error","user_message_uuids":["b"]}),
                );
            }
            record(
                session,
                json!({"type":"system","subtype":"session_state_changed","state":"idle"}),
            );
            record(session, json!({"type":"velune_detached_replay_complete"}));
            let snapshot = session.snapshot().unwrap();
            assert_eq!(
                snapshot
                    .messages
                    .iter()
                    .filter(|m| m.role == MessageRole::User)
                    .count(),
                2
            );
            let first = snapshot.executions.record("a").unwrap();
            let second = snapshot.executions.record("b").unwrap();
            assert_eq!(first.id == second.id, shared);
            assert_eq!(first.outcome, Some(TurnOutcome::Completed));
            assert_eq!(
                second.outcome,
                Some(if shared {
                    TurnOutcome::Completed
                } else {
                    TurnOutcome::Failed
                })
            );
            assert_eq!(snapshot.messages[1].delivery, MessageDelivery::Confirmed);
            session.detached.handle = None;
        }
    }
}

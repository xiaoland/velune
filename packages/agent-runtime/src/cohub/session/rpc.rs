use super::*;

impl CohubSession {
    fn stderr_detail(&self) -> String {
        let (state, ready) = &*self.stderr;
        let mut state = match state.lock() {
            Ok(state) => state,
            Err(_) => return String::new(),
        };
        if !state.done {
            let (updated, _) = ready
                .wait_timeout_while(state, Duration::from_millis(80), |state| !state.done)
                .unwrap_or_else(|error| error.into_inner());
            state = updated;
        }
        let mut detail = String::from_utf8_lossy(&state.bytes).trim().to_owned();
        if state.truncated {
            detail.push_str("\n[Cohub RPC stderr 已截断]");
        }
        detail
    }

    pub(super) fn terminate(&mut self, cause: Option<String>) -> Error {
        if let Some(error) = &self.terminal_error {
            return Error::new(error.clone());
        }
        self.stdin.take();
        self.child.stop();
        let stderr = self.stderr_detail();
        let detail = match (cause, stderr.is_empty()) {
            (Some(cause), true) => cause,
            (Some(cause), false) => format!("{cause}；{stderr}"),
            (None, true) => "Cohub RPC 连接已关闭".into(),
            (None, false) => format!("Cohub RPC 连接已关闭；{stderr}"),
        };
        self.terminal_error = Some(detail.clone());
        Error::new(detail)
    }

    pub(super) fn request_with_timeout(
        &mut self,
        command: Value,
        timeout: Duration,
    ) -> Result<Value> {
        self.request(command, timeout, None)
    }

    pub(super) fn begin_request(
        &mut self,
        command: &mut Value,
        timeout: Duration,
    ) -> Result<Request> {
        if let Some(error) = &self.terminal_error {
            return Err(Error::new(error.clone()));
        }
        let id = format!("cohub-{}", self.next_id);
        self.next_id += 1;
        command["id"] = Value::String(id.clone());
        let deadline = Instant::now() + timeout;
        let input = self
            .stdin
            .as_ref()
            .ok_or_else(|| Error::new("Cohub RPC 输入已关闭"))?;
        let frame = input
            .encode_json(
                command,
                WriteClass::Ordinary,
                transport::writer_policy_limit(),
                deadline,
            )
            .map_err(|error| Self::enqueue_error(error, "Cohub RPC 请求编码失败"))?;
        let write = input
            .try_enqueue(frame, WriteClass::Ordinary, deadline)
            .map_err(|rejected| {
                Self::enqueue_error(rejected.into_error(), "Cohub RPC 输入未写入")
            })?;
        Ok(Request { id, write })
    }

    fn enqueue_error(error: std::io::Error, message: &str) -> Error {
        let detail = format!("{message}：{error}");
        if error.kind() == std::io::ErrorKind::WouldBlock {
            Error::with_code(detail, "cohub_writer_full")
        } else {
            Error::new(detail)
        }
    }

    pub(super) fn request(
        &mut self,
        mut command: Value,
        timeout: Duration,
        cancelled: Option<&AtomicBool>,
    ) -> Result<Value> {
        let request = self.begin_request(&mut command, timeout)?;
        let deadline = request.write.deadline();
        request.write.wait_for_progress(deadline);
        Self::write_status(&request)
            .map_err(|error| self.terminate(Some(error.to_string())))?
            .expect("Cohub write settled at deadline");
        self.read_response(&request, |incoming| {
            loop {
                if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                    return Err(Error::new("Cohub 会话观察已关闭"));
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                let wait = if cancelled.is_some() {
                    remaining.min(Duration::from_millis(50))
                } else {
                    remaining
                };
                match incoming.recv_timeout(wait) {
                    Ok(frame) => return Ok(Some(frame)),
                    Err(RecvTimeoutError::Disconnected) => return Ok(Some(Incoming::Closed)),
                    Err(RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                        return Ok(None);
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        })?
        .ok_or_else(|| self.terminate(Some("Cohub RPC 等待响应超时".into())))
    }

    pub(super) fn write_status(request: &Request) -> Result<Option<()>> {
        let Some(outcome) = request.write.try_outcome() else {
            return Ok(None);
        };
        let (detail, code) = match outcome {
            WriteOutcome::Written(completion) if completion.met_deadline() => return Ok(Some(())),
            WriteOutcome::NotWritten(error) => (error.to_string(), "submission_not_sent"),
            WriteOutcome::Indeterminate(error) => (error.to_string(), "submission_indeterminate"),
            WriteOutcome::Written(_) | WriteOutcome::ObservationTimeout { .. } => {
                ("写出超时".into(), "submission_indeterminate")
            }
        };
        Err(Error::with_code(
            format!("Cohub RPC 发送失败：{detail}"),
            code,
        ))
    }

    fn read_response(
        &mut self,
        request: &Request,
        mut read: impl FnMut(&Receiver<Incoming>) -> Result<Option<Incoming>>,
    ) -> Result<Option<Value>> {
        while let Some(frame) = read(&self.incoming)? {
            let record = self.incoming_record(frame)?;
            if record["type"] == "response" && record["id"].as_str() == Some(&request.id) {
                return Self::response_data(record, false).map(Some);
            }
            self.route_record(record, true, false)?;
        }
        Ok(None)
    }

    fn response_data(mut record: Value, submits_input: bool) -> Result<Value> {
        if record["ok"] == true {
            return Ok(record["data"].take());
        }
        let code = match record["code"].as_str() {
            Some("not_authenticated") => "not_authenticated",
            Some("auth_expired") => "auth_expired",
            Some("unsupported_command") => "unsupported_command",
            Some("invalid_json") => "invalid_json",
            Some("prompt_not_sent") => "prompt_not_sent",
            Some("stop_target_changed") => "stop_target_changed",
            _ if submits_input => "submission_indeterminate",
            _ => "rpc_failed",
        };
        let msg = record["error"].as_str().unwrap_or("Cohub 请求失败");
        Err(Error::with_code(msg, code))
    }

    pub(super) fn incoming_record(&mut self, frame: Incoming) -> Result<Value> {
        match frame {
            Incoming::Record(record) => Ok(record),
            Incoming::Error(detail) => Err(self.terminate(Some(detail))),
            Incoming::Closed => Err(self.terminate(None)),
        }
    }

    pub(super) fn route_record(
        &mut self,
        record: Value,
        defer_events: bool,
        retiring: bool,
    ) -> Result<()> {
        if record["type"] == "response" {
            self.route_prompt_response(record, retiring);
        } else if record["type"] == "event" {
            if defer_events || !self.pending_prompts.is_empty() {
                // The new identity is usable before the deferred transcript is projected.
                if self.reported_native_id().is_none() {
                    let update = match record["event"].as_str() {
                        Some("snapshot") => record.get("snapshot"),
                        Some("stream_update") => record.get("update"),
                        _ => None,
                    };
                    self.deferred_native_id = update
                        .and_then(|update| update["nativeId"].as_str())
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                }
                self.pending
                    .push(record)
                    .map_err(|error| self.terminate(Some(error.to_string())))?;
            } else {
                self.apply_pending_events()?;
                self.apply_rpc_event(record)?;
            }
        }
        Ok(())
    }

    fn route_prompt_response(&mut self, record: Value, retiring: bool) {
        let Some(index) = self
            .pending_prompts
            .iter()
            .position(|prompt| record["id"].as_str() == Some(&prompt.request.id))
        else {
            return;
        };
        let prompt = self
            .pending_prompts
            .remove(index)
            .expect("matched Cohub prompt");
        if index == 0 {
            self.set_prompt_deadline();
        }
        let response = Self::response_data(record, prompt.after_staging.is_none());
        let result = match (prompt.after_staging, response) {
            (Some((mut command, count)), Ok(data)) if !retiring => {
                if data
                    .as_array()
                    .is_some_and(|entries| entries.len() == count)
                {
                    command["stagedFiles"] = data;
                    self.queued_prompts.push_front(PromptInput {
                        ticket: prompt.ticket,
                        direct: prompt.direct,
                        command,
                        files: Vec::new(),
                    });
                    self.dispatch_prompts();
                    return;
                }
                Err(Error::with_code(
                    "Cohub 未返回完整的附件落盘回执",
                    "prompt_not_sent",
                ))
            }
            (Some(_), result) => Err(Error::with_code(
                result
                    .err()
                    .map_or_else(|| "Cohub 连接已退役".into(), |error| error.to_string()),
                "prompt_not_sent",
            )),
            (None, Ok(data)) => self.accept_prompt(data),
            (None, Err(error)) => Err(error),
        };
        let failed = result.is_err();
        self.complete_prompt(prompt.ticket, prompt.direct, result);
        if failed && let Err(error) = self.apply_pending_events() {
            self.terminate(Some(error.to_string()));
        }
        if !retiring {
            self.dispatch_prompts();
        }
    }

    pub(super) fn drain_frames(&mut self, retiring: bool) -> Result<()> {
        if let Some(error) = &self.terminal_error {
            return Err(Error::new(error.clone()));
        }
        loop {
            let frame = match self.incoming.try_recv() {
                Ok(frame) => frame,
                Err(mpsc::TryRecvError::Disconnected) => Incoming::Closed,
                Err(mpsc::TryRecvError::Empty) => break,
            };
            let record = self.incoming_record(frame)?;
            self.route_record(record, false, retiring)?;
        }
        if self.pending_prompts.is_empty() {
            self.apply_pending_events()?;
        }
        Ok(())
    }

    pub(super) fn drain_events(&mut self) -> Result<()> {
        self.apply_pending_events()?;
        self.drain_frames(false)
    }
}

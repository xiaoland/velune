use super::*;

fn claude_start_failure(record: &Value) -> Error {
    let reason = record["errors"]
        .as_array()
        .and_then(|errors| errors.first())
        .and_then(Value::as_str)
        .or_else(|| record["result"].as_str())
        .unwrap_or("Claude Code 启动失败");
    let missing = reason.contains("No conversation found")
        || reason.contains("does not match any session title");
    Error::with_code(
        format!("Claude Code 无法启动会话：{reason}"),
        if missing {
            "session_not_found"
        } else {
            "internal"
        },
    )
}

impl RpcClient {
    pub(crate) fn write(&mut self, value: &Value) -> Result<()> {
        self.write_until(value, Instant::now() + CONTROL_TIMEOUT)
    }

    pub(crate) fn write_with_class(&mut self, value: &Value, class: WriteClass) -> Result<()> {
        self.write_until_class(value, class, Instant::now() + CONTROL_TIMEOUT)
    }

    fn write_until(&mut self, value: &impl serde::Serialize, deadline: Instant) -> Result<()> {
        self.write_until_class(value, WriteClass::Ordinary, deadline)
    }

    pub(super) fn write_until_class(
        &mut self,
        value: &impl serde::Serialize,
        class: WriteClass,
        deadline: Instant,
    ) -> Result<()> {
        let receipt = self.enqueue_owned_frame(value, class, deadline)?;
        if let Err(error) = receipt.wait() {
            self.transport_failed();
            return Err(self.with_stderr(Error::with_code(
                format!("运行时请求发送未确认：{error}"),
                if error.kind() == std::io::ErrorKind::TimedOut {
                    "timeout"
                } else {
                    "transport"
                },
            )));
        }
        Ok(())
    }

    pub(super) fn defer(&mut self, record: Retained<Value>) -> Result<()> {
        let (record, ownership) = record.into_parts();
        let mut permit = ownership
            .into_record()
            .map_err(|error| Error::with_code(error.to_string(), "transport"))?;
        permit
            .transfer_to_queue()
            .map_err(|error| Error::with_code(error.to_string(), "transport"))?;
        if let Err(error) = self.queued.push(record) {
            self.shutdown();
            return Err(Error::with_code(
                format!("运行时通知缓冲已满；连接已停止，未自动重发：{error}"),
                "transport",
            ));
        }
        self.deferred_permits.push_back(permit);
        Ok(())
    }

    pub(crate) fn claude_control(&mut self, request: Value) -> Result<Retained<Value>> {
        self.claude_control_with_class(request, WriteClass::Ordinary)
    }

    pub(crate) fn claude_control_with_class(
        &mut self,
        request: Value,
        class: WriteClass,
    ) -> Result<Retained<Value>> {
        let method = request["subtype"].as_str().unwrap_or("control_request");
        observe_request(method, || {
            let deadline = Instant::now() + CONTROL_TIMEOUT;
            let id = self.begin_claude_control(&request, class, deadline)?;
            loop {
                let record = self.wait_for_record(method, deadline)?;
                if record["type"] == "control_response" && record["response"]["request_id"] == id {
                    if record["response"]["subtype"] != "success" {
                        let native = record["response"]["error"].as_str().unwrap_or_default();
                        let native: String = native.chars().take(512).collect();
                        return Err(Error::new(format!("Claude 拒绝控制请求：{native}")));
                    }
                    return Ok(record.map(|mut value| value["response"]["response"].take()));
                }
                if method == "initialize"
                    && record["type"] == "result"
                    && record["is_error"] == true
                {
                    // Claude answers a failed start (e.g. an unknown --resume id) with a result and exits.
                    return Err(claude_start_failure(&record));
                }
                self.defer(record)?;
            }
        })
    }

    pub(in crate::native) fn wait_detached_input(
        &mut self,
        expected: &Value,
        pointer: &str,
    ) -> Result<()> {
        let deadline = Instant::now() + CONTROL_TIMEOUT;
        loop {
            let record = self.wait_for_record("detached_input", deadline)?;
            let accepted = record["type"] == "velune_detached_input"
                && record["frame"]["type"] == expected["type"]
                && record["frame"].pointer(pointer) == expected.pointer(pointer);
            self.defer(record)?;
            if accepted {
                return Ok(());
            }
        }
    }

    pub(crate) fn begin_claude_control(
        &mut self,
        request: &Value,
        class: WriteClass,
        deadline: Instant,
    ) -> Result<String> {
        let (id, frame) = self.claude_control_frame(request)?;
        self.write_until_class(&frame, class, deadline)?;
        Ok(id)
    }

    pub(in crate::native) fn enqueue_claude_interrupt(&mut self, deadline: Instant) -> Result<()> {
        let (_, frame) = self.claude_control_frame(&json!({"subtype": "interrupt"}))?;
        self.enqueue_claude_frame_receipt(
            &frame,
            WriteClass::ProtocolReplyCancel,
            deadline,
            crate::transport::writer_policy_limit(),
        )?;
        Ok(())
    }

    fn claude_control_frame(&mut self, request: &Value) -> Result<(String, Value)> {
        let id = format!("{}-{}", self.claude_request_prefix, self.next);
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| Error::new("运行时请求序号耗尽"))?;
        let frame = json!({"type":"control_request","request_id":id,"request":request});
        Ok((id, frame))
    }

    pub(super) fn enqueue_claude_setting(
        &mut self,
        request: &Value,
        deadline: Instant,
    ) -> Result<String> {
        let sequence = self.reserve_request_id()?;
        let id = format!("{}-{sequence}", self.claude_request_prefix);
        self.enqueue_frame(
            "Claude settings",
            &json!({"type":"control_request","request_id":id,"request":request}),
            WriteClass::Ordinary,
            deadline,
        )?;
        Ok(id)
    }

    pub(crate) fn enqueue_request(
        &mut self,
        method: &'static str,
        params: &Value,
        deadline: Instant,
    ) -> Result<u64> {
        self.enqueue_request_with_class(method, params, WriteClass::Ordinary, deadline)
    }

    pub(crate) fn enqueue_request_with_class(
        &mut self,
        method: &'static str,
        params: &Value,
        class: WriteClass,
        deadline: Instant,
    ) -> Result<u64> {
        let id = self.reserve_request_id()?;
        self.enqueue_frame(
            method,
            &RequestFrame {
                jsonrpc: "2.0",
                id: Some(id),
                method,
                params,
            },
            class,
            deadline,
        )?;
        Ok(id)
    }

    pub(crate) fn enqueue_claude_frame_receipt(
        &self,
        frame: &Value,
        class: WriteClass,
        deadline: Instant,
        available_bytes: usize,
    ) -> Result<(crate::transport::WriteReceipt, usize)> {
        let frame = self
            .encode_frame(
                frame,
                class,
                available_bytes.min(crate::transport::writer_policy_limit()),
                deadline,
            )
            .map_err(admission_error)?;
        let retained = frame.bytes.capacity();
        let receipt = self
            .try_enqueue_owned_frame(frame, class, deadline)
            .map_err(|rejected| admission_error(rejected.into_error()))?;
        Ok((receipt, retained))
    }

    pub(in crate::native) fn enqueue_claude_task_stop(&mut self, frame: &Value) -> Result<()> {
        self.enqueue_frame(
            "stop_task",
            frame,
            WriteClass::ProtocolReplyCancel,
            Instant::now() + CONTROL_TIMEOUT,
        )
    }

    pub(crate) fn enqueue_claude_automatic_reply(&mut self, frame: &Value) -> Result<()> {
        self.enqueue_automatic_reply(frame)
    }

    pub(crate) fn command_write_available(&self) -> bool {
        self.writes.len() < PENDING_WRITES - 4
    }

    pub(crate) fn enqueue_notification_with_class(
        &mut self,
        method: &'static str,
        params: &Value,
        class: WriteClass,
        deadline: Instant,
    ) -> Result<()> {
        self.enqueue_frame(
            method,
            &RequestFrame {
                jsonrpc: "2.0",
                id: None,
                method,
                params,
            },
            class,
            deadline,
        )
    }

    pub(crate) fn enqueue_rejection(&mut self, id: &Value, message: &str) -> Result<()> {
        self.enqueue_automatic_reply(&RejectionFrame {
            jsonrpc: "2.0",
            id,
            error: Rejection {
                code: -32601,
                message,
            },
        })
    }

    pub(crate) fn enqueue_response(&mut self, id: &Value, result: &Value) -> Result<()> {
        self.enqueue_automatic_reply(&ResponseFrame {
            jsonrpc: "2.0",
            id,
            result,
        })
    }

    fn enqueue_automatic_reply(&mut self, frame: &impl serde::Serialize) -> Result<()> {
        self.enqueue_frame(
            "protocol/reply",
            frame,
            WriteClass::ProtocolReplyCancel,
            Instant::now() + CONTROL_TIMEOUT,
        )
    }

    pub(crate) fn defer_cleanup(&mut self) {
        self.defer_cleanup = true;
    }

    fn transport_failed(&mut self) {
        if !self.defer_cleanup {
            self.shutdown();
        }
    }

    pub(crate) fn enqueue_reply_receipt(
        &mut self,
        id: &Value,
        result: &Value,
        deadline: Instant,
    ) -> Result<crate::transport::WriteReceipt> {
        self.enqueue_owned_frame(
            &ResponseFrame {
                jsonrpc: "2.0",
                id,
                result,
            },
            WriteClass::ProtocolReplyCancel,
            deadline,
        )
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.input.is_none()
    }

    pub(crate) fn has_pending_writes(&self) -> bool {
        !self.writes.is_empty()
    }

    fn enqueue_frame(
        &mut self,
        method: &'static str,
        frame: &impl serde::Serialize,
        class: WriteClass,
        deadline: Instant,
    ) -> Result<()> {
        if !self.defer_cleanup {
            self.reap_writes()?;
        }
        if self.writes.len() >= PENDING_WRITES {
            return Err(Error::with_code(
                "运行时写入回执队列已满；请求尚未派发",
                "queue_full",
            ));
        }
        let receipt = self.enqueue_owned_frame(frame, class, deadline)?;
        self.writes.push((method, receipt));
        Ok(())
    }

    fn enqueue_owned_frame(
        &self,
        frame: &impl serde::Serialize,
        class: WriteClass,
        deadline: Instant,
    ) -> Result<crate::transport::WriteReceipt> {
        let frame = self
            .encode_frame(
                frame,
                class,
                crate::transport::writer_policy_limit(),
                deadline,
            )
            .map_err(admission_error)?;
        self.try_enqueue_owned_frame(frame, class, deadline)
            .map_err(|rejected| admission_error(rejected.into_error()))
    }

    fn encode_frame(
        &self,
        frame: &impl serde::Serialize,
        class: WriteClass,
        allocation_limit: usize,
        deadline: Instant,
    ) -> std::io::Result<OwnedFrame> {
        self.write_input()?
            .encode_json(frame, class, allocation_limit, deadline)
    }

    #[allow(
        clippy::result_large_err,
        reason = "Admission failure must return the original frame and its lifetime to the caller"
    )]
    pub(super) fn try_enqueue_owned_frame(
        &self,
        frame: OwnedFrame,
        class: WriteClass,
        deadline: Instant,
    ) -> std::result::Result<WriteReceipt, NotAdmitted> {
        let mut frame = frame;
        frame.retain_lifetime(self.read_account.clone());
        match self.write_input() {
            Ok(input) => input.try_enqueue(frame, class, deadline),
            Err(error) => Err(NotAdmitted::new(frame, class, deadline, error)),
        }
    }

    fn write_input(&self) -> std::io::Result<&crate::transport::PipeWriter> {
        if let Some(error) = &self.failed {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                error.to_string(),
            ));
        }
        self.input
            .as_ref()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "运行时输入已关闭"))
    }

    pub(crate) fn next_write_deadline(&self) -> Option<Instant> {
        self.writes.iter().map(|(_, write)| write.deadline()).min()
    }

    pub(super) fn reap_writes(&mut self) -> Result<()> {
        use crate::transport::WriteOutcome;
        let mut index = 0;
        while index < self.writes.len() {
            let Some(outcome) = self.writes[index].1.try_outcome() else {
                index += 1;
                continue;
            };
            if matches!(outcome, WriteOutcome::Written(c) if c.met_deadline()) {
                self.writes.remove(index);
                continue;
            }
            let method = self.writes[index].0;
            let (detail, code) = match outcome {
                WriteOutcome::Written(c) => (format!("physically Written late: {c:?}"), "timeout"),
                WriteOutcome::NotWritten(error) => {
                    (format!("known not written: {error}"), "transport")
                }
                WriteOutcome::Indeterminate(error) => (
                    format!("physical write indeterminate: {error}"),
                    "transport",
                ),
                WriteOutcome::ObservationTimeout { .. } => (
                    "outcome not yet observed; receipt retained".into(),
                    "timeout",
                ),
            };
            self.transport_failed();
            return Err(self.with_stderr(Error::with_code(
                format!("Runtime {method}: {detail}; not replayed"),
                code,
            )));
        }
        Ok(())
    }
}

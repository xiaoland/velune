use super::*;

impl CohubSession {
    pub fn cancel_observed_turn(&mut self, turn_id: &str) -> Result<()> {
        self.request_with_timeout(
            json!({ "type": "cancel", "turnId": turn_id }),
            RESPONSE_TIMEOUT,
        )?;
        self.drain_events()
    }

    pub fn steer_queued_turn(&mut self, id: &str) -> Result<()> {
        self.edit_queued_turn("steer_turn", id)
    }

    pub fn cancel_queued_turn(&mut self, id: &str) -> Result<()> {
        self.edit_queued_turn("cancel_turn", id)
    }

    fn edit_queued_turn(&mut self, method: &str, id: &str) -> Result<()> {
        self.request_with_timeout(json!({ "type": method, "turnId": id }), RESPONSE_TIMEOUT)?;
        self.drain_events()
    }

    pub fn begin_prompt(
        &mut self,
        kind: CohubPromptKind<'_>,
        source: CohubPromptSource,
        input: &TurnInput,
        files: &[PathBuf],
        client_message_id: Option<&str>,
    ) -> Result<CohubPromptTicket> {
        if let Some(error) = &self.terminal_error {
            return Err(Error::new(error.clone()));
        }
        let direct = matches!(kind, CohubPromptKind::Direct);
        let steer = matches!(kind, CohubPromptKind::Steer);
        let model = match kind {
            CohubPromptKind::Direct => self.model_selection.clone(),
            CohubPromptKind::Queue { model } => model.map(str::to_owned),
            CohubPromptKind::Steer => None,
        };
        let source = match source {
            CohubPromptSource::Human => Some("desktop"),
            CohubPromptSource::PublicApi => None,
        };
        let command = json!({
            "type": if steer { "steer" } else { "send" },
            "source": source,
            "text": input.text,
            "images": input.images.iter().map(|image| json!({
                "path": image.path,
                "mediaType": image.kind.media_type(),
            })).collect::<Vec<_>>(),
            "stagedFiles": Value::Null,
            "model": model,
            "effort": input.effort,
            "harness": self.turn_agent.as_ref().filter(|_| !steer).map(|(_, harness)| harness),
            "approvalMode": input.permission_mode,
            "clientMessageId": client_message_id,
            "expectedSpaceId": self.prompt_scope.0,
            "expectedRuntimeId": self.prompt_scope.1,
        });
        if direct {
            self.projection.request(TurnSettings {
                runtime_id: Some(
                    self.turn_agent
                        .as_ref()
                        .map_or_else(|| self.runtime_id.clone(), |(id, _)| id.clone()),
                ),
                model,
                effort: input.effort.clone(),
                permission_mode: input.permission_mode.clone(),
                model_provider: None,
                model_selection: None,
            });
        }
        let ticket = CohubPromptTicket(self.next_prompt_ticket);
        self.next_prompt_ticket += 1;
        self.queued_prompts.push_back(PromptInput {
            ticket,
            direct,
            command,
            files: files.to_vec(),
        });
        self.dispatch_prompts();
        self.readiness.notify();
        Ok(ticket)
    }

    pub(super) fn dispatch_prompts(&mut self) {
        // A staged prompt is the last frame admitted until its attachment
        // receipt allows us to write the corresponding send or steer.
        while !self.connection_failed()
            && !self.staging_prompt()
            && let Some(mut prompt) = self.queued_prompts.pop_front()
        {
            let staging = !prompt.files.is_empty();
            let request = if staging {
                self.begin_request(
                    &mut json!({ "type": "stage_files", "files": prompt.files }),
                    STAGE_FILES_TIMEOUT,
                )
            } else {
                self.begin_request(&mut prompt.command, RESPONSE_TIMEOUT)
            };
            match request {
                Ok(request) => {
                    self.pending_prompts.push_back(PendingPrompt {
                        ticket: prompt.ticket,
                        direct: prompt.direct,
                        request,
                        after_staging: staging.then_some((prompt.command, prompt.files.len())),
                    });
                    if self.pending_prompts.len() == 1 {
                        self.set_prompt_deadline();
                    }
                }
                Err(error) if error.code() == "cohub_writer_full" => {
                    self.queued_prompts.push_front(prompt);
                    break;
                }
                Err(error) => self.complete_prompt(
                    prompt.ticket,
                    prompt.direct,
                    Err(Error::with_code(error.to_string(), "prompt_not_sent")),
                ),
            }
        }
    }

    fn staging_prompt(&self) -> bool {
        self.pending_prompts
            .back()
            .is_some_and(|prompt| prompt.after_staging.is_some())
    }

    pub(super) fn set_prompt_deadline(&mut self) {
        // The helper reads its stdin serially. Give each request its own
        // response budget once it reaches the front of that stream.
        self.prompt_deadline = self
            .pending_prompts
            .front()
            .map(|prompt| Instant::now() + prompt.timeout());
    }

    pub(super) fn check_prompt_progress(&mut self) -> Result<()> {
        if let Some(prompt) = self.pending_prompts.front() {
            Self::write_status(&prompt.request)
                .map_err(|error| self.terminate(Some(error.to_string())))?;
        }
        if self
            .prompt_deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err(self.terminate(Some("Cohub RPC 等待响应超时".into())));
        }
        Ok(())
    }

    pub(super) fn complete_prompt(
        &mut self,
        ticket: CohubPromptTicket,
        direct: bool,
        result: Result<CohubPromptReceipt>,
    ) {
        if direct
            && result
                .as_ref()
                .is_err_and(|error| error.code() != "submission_accepted_refresh_failed")
        {
            self.projection.withdraw_request();
        }
        self.prompt_results.push((ticket, result));
    }

    pub(super) fn fail_pending_prompts(&mut self, error: &Error) {
        while let Some(prompt) = self.pending_prompts.pop_front() {
            let code = if prompt.after_staging.is_some() {
                "prompt_not_sent"
            } else if matches!(
                prompt.request.write.try_outcome(),
                Some(WriteOutcome::NotWritten(_))
            ) {
                "submission_not_sent"
            } else {
                "submission_indeterminate"
            };
            self.complete_prompt(
                prompt.ticket,
                prompt.direct,
                Err(Error::with_code(error.to_string(), code)),
            );
        }
        self.prompt_deadline = None;
        while let Some(prompt) = self.queued_prompts.pop_front() {
            self.complete_prompt(
                prompt.ticket,
                prompt.direct,
                Err(Error::with_code(error.to_string(), "prompt_not_sent")),
            );
        }
    }

    pub fn take_prompt_results(
        &mut self,
        retiring: bool,
    ) -> Vec<(CohubPromptTicket, Result<CohubPromptReceipt>)> {
        if retiring {
            let error = self
                .drain_frames(true)
                .err()
                .unwrap_or_else(|| Error::new("Cohub 连接已退役"));
            self.fail_pending_prompts(&error);
        }
        std::mem::take(&mut self.prompt_results)
    }

    pub(super) fn dispatch_before_cancel(&mut self) -> Result<()> {
        self.dispatch_prompts();
        while self.staging_prompt() || !self.queued_prompts.is_empty() {
            self.check_prompt_progress()?;
            let deadline = self
                .next_poll_deadline()
                .ok_or_else(|| Error::new("Cohub 输入尚未写入，未派发停止"))?;
            let frame = match self
                .incoming
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(frame) => frame,
                Err(RecvTimeoutError::Disconnected) => Incoming::Closed,
                Err(RecvTimeoutError::Timeout) => continue,
            };
            let record = self.incoming_record(frame)?;
            self.route_record(record, true, false)?;
        }
        Ok(())
    }

    pub(super) fn accept_prompt(&mut self, data: Value) -> Result<CohubPromptReceipt> {
        let Some(turn_id) = data["turnId"].as_str().filter(|id| !id.is_empty()) else {
            let error = self.terminate(Some("Cohub 未返回轮次身份".into()));
            return Err(Error::with_code(
                error.to_string(),
                "submission_indeterminate",
            ));
        };
        // A valid ACK remains acceptance evidence even if an earlier event fails to project.
        let before_ack = self.apply_pending_events();
        if let Some(id) = data["spaceId"].as_str() {
            self.space_id = Some(id.to_owned());
        }
        if let Some(id) = data["sessionId"].as_str() {
            self.session_id = Some(id.to_owned());
        }
        if let Some(id) = data["nativeId"]
            .as_str()
            .filter(|id| self.native_id.as_deref() != Some(id))
        {
            self.native_id = Some(id.to_owned());
            let public_id = format!("{}:{id}", self.runtime_id);
            if let Some(summary) = &mut self.conversation {
                summary.id.clone_from(&public_id);
            }
            if let Some(snapshot) = &mut self.snapshot {
                self.revision = self.revision.wrapping_add(1);
                snapshot.revision = self.revision;
                snapshot.conversation.id = public_id;
                snapshot.resource_id = Some(id.to_owned());
            }
        }
        // A queued ACK can arrive after its input was merged and the target
        // finished. Look up the input, which may not own the execution ID.
        let already_settled = self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .executions
                .record(&format!("cohub-user:{turn_id}"))
                .is_some_and(|work| work.outcome.is_some())
        });
        if !self.turn_running && !already_settled && data["turnRunning"].as_bool().unwrap_or(true) {
            self.turn_running = true;
            if let Some(snapshot) = &mut self.snapshot {
                self.revision = self.revision.wrapping_add(1);
                snapshot.revision = self.revision;
                snapshot.run_state = RunState::Running;
                snapshot.actions.can_send = false;
                snapshot.actions.can_cancel = true;
            }
        }
        if let Err(error) = before_ack {
            let cause = self.terminate(Some(error.to_string()));
            return Err(Error::with_code(
                cause.to_string(),
                "submission_accepted_refresh_failed",
            ));
        }
        let queue_id = format!("cohub-queued:{turn_id}");
        let queued = self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .follow_up
                .queue
                .iter()
                .any(|entry| entry.id == queue_id)
        });
        Ok(CohubPromptReceipt {
            turn_id: turn_id.to_owned(),
            queued,
        })
    }
}

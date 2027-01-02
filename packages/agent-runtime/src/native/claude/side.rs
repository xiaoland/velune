use super::*;

impl NativeSession {
    pub(in crate::native) fn claude_open_side(
        &mut self,
        id: &str,
        cwd: Option<&Path>,
        runtime_id: &str,
    ) -> Result<()> {
        self.replace_snapshot(id, cwd, runtime_id, Vec::new());
        self.claude.start = ClaudeStart::Side;
        self.claude.side_history.clear();
        self.claude.side_question = None;
        Ok(())
    }
    pub(super) fn claude_side_send(&mut self, input: &crate::TurnInput) -> Result<()> {
        if !input.images.is_empty() {
            return Err(Error::new("Claude Code 侧聊不接受图片"));
        }
        self.claude.steer_sequence = self
            .claude
            .steer_sequence
            .checked_add(1)
            .ok_or_else(|| Error::new("Claude message sequence exhausted"))?;
        let request_id = format!("velune-side-{}-{}", self.epoch, self.claude.steer_sequence);
        self.rpc.write(
            &json!({"type":"control_request","request_id":request_id,"request":{
            "subtype":"side_question","question":input.text,"history":self.claude.side_history}}),
        )?;
        self.claude.side_question = Some(SideQuestion {
            request_id,
            question: input.text.clone(),
        });
        self.claude.failure_message_id = None;
        self.turn_id = Some(format!(
            "{}:{}",
            self.epoch,
            self.snapshot.as_ref().map_or(0, |s| s.revision)
        ));
        self.message(Message {
            turn_settings: None,
            turn_usage: None,
            branch_point: None,
            agent_source: None,
            phase: None,
            delivery: Default::default(),
            completed: true,
            id: format!("{}:user", self.turn_id.as_deref().unwrap_or_default()),
            role: MessageRole::User,
            timestamp_unix_ms: None,
            timestamp_is_observed: false,
            blocks: vec![MessageBlock::Text {
                text: input.text.clone(),
            }],
        });
        self.running();
        Ok(())
    }
    pub(super) fn claude_side_record(&mut self, record: &Value) -> Result<()> {
        let response = &record["response"];
        let Some(pending) = self.claude.side_question.take_if(|pending| {
            record["type"] == "control_response" && response["request_id"] == pending.request_id
        }) else {
            return Ok(());
        };
        let answer = response["response"]["response"]
            .as_str()
            .filter(|_| response["subtype"] == "success");
        match answer {
            Some(answer) => {
                self.message(Message {
                    turn_settings: None,
                    turn_usage: None,
                    branch_point: None,
                    agent_source: None,
                    phase: None,
                    delivery: Default::default(),
                    completed: true,
                    id: format!("{}:answer", self.turn_id.as_deref().unwrap_or_default()),
                    role: MessageRole::Assistant,
                    timestamp_unix_ms: None,
                    timestamp_is_observed: false,
                    blocks: vec![MessageBlock::Text {
                        text: answer.into(),
                    }],
                });
                self.data.retain(DataOwner::SideHistory);
                self.claude
                    .side_history
                    .push(json!({"question": pending.question, "response": answer}));
                self.claude_finish_received_outcome(TurnOutcome::Completed);
                self.finish_turn(RunState::Idle)
            }
            None => {
                let text = match response["error"]
                    .as_str()
                    .filter(|detail| !detail.is_empty())
                {
                    Some(detail) => format!("Claude Code 未回答侧聊问题：{detail}"),
                    None => "Claude Code 未返回侧聊回答".into(),
                };
                self.claude_error(vec![MessageBlock::Notice { text }]);
                self.claude_finish_received_outcome(TurnOutcome::Failed);
                self.finish_turn(RunState::Failed)
            }
        }
    }
}

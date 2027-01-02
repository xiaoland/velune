//! A queued command can be absorbed between tool steps or start after the
//! foreground result. Its receipt, echo and result need not all arrive.
use super::*;

/// Claude stamps the first assistant and stream frames as well as the result.
/// The singular id identifies one send, not necessarily the first one.
struct InputStamp<'a> {
    command: Option<&'a str>,
    consumed: Option<&'a [Value]>,
}

impl<'a> InputStamp<'a> {
    fn read(record: &'a Value) -> Option<Self> {
        let command = match &record["user_message_uuid"] {
            Value::Null => None,
            value => Some(value.as_str().filter(|id| !id.is_empty())?),
        };
        let consumed = match &record["user_message_uuids"] {
            Value::Null => None,
            value => {
                let ids = value.as_array()?;
                if ids.is_empty()
                    || ids.iter().any(|id| id.as_str().is_none_or(str::is_empty))
                    || command.is_some_and(|command| !ids.iter().any(|id| id == command))
                {
                    return None;
                }
                Some(ids.as_slice())
            }
        };
        Some(Self { command, consumed })
    }

    fn ids(&self) -> impl Iterator<Item = &'a str> {
        self.consumed
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .chain(self.command.filter(|_| self.consumed.is_none()))
    }

    fn includes(&self, current: &str) -> bool {
        self.ids().any(|id| id == current)
    }
}

impl NativeSession {
    pub(super) fn claude_accept_steer(&mut self, id: &str) -> Result<()> {
        if !self.claude.steers.contains(id) {
            return Ok(());
        }
        if self.claude.result_is_terminal {
            self.claude_finish_received_result()?;
        }
        if !self.turn_running() {
            self.claude_begin_input(id);
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.executions.begin(ExecutionKind::UserTurn, false);
            }
            self.running();
        }
        self.claude_attach_steer(id, true);
        Ok(())
    }

    fn claude_attach_steer(&mut self, id: &str, started: bool) {
        let Some(snapshot) = &mut self.snapshot else {
            return;
        };
        let Some(index) = snapshot.messages.iter().position(|m| m.id == id) else {
            return;
        };
        let Some(record) = snapshot.executions.active_record_mut() else {
            return;
        };
        if record.message_ids.iter().any(|member| member == id) {
            return;
        }
        // Outputs that arrived while the input waited precede its start.
        // An already persisted position, or a combined result without a
        // start, must not move the input past its own answer.
        if started && !self.detached.replaying {
            let input = snapshot.messages.remove(index);
            let position = snapshot
                .messages
                .iter()
                .rposition(|m| {
                    !self.claude.steers.contains(&m.id) || record.message_ids.contains(&m.id)
                })
                .map_or(0, |last| last + 1);
            snapshot.messages.insert(position, input);
            record.message_ids.push(id.into());
        } else {
            let next = snapshot.messages[index + 1..]
                .iter()
                .find_map(|m| record.message_ids.iter().position(|member| member == &m.id))
                .unwrap_or(record.message_ids.len());
            record.message_ids.insert(next, id.into());
        }
        record.confirm_native_membership();
        snapshot.revision += 1;
    }

    /// Consume positive evidence before the first output mutates stream state.
    /// In particular, a reply can arrive without a lifecycle event or echo.
    pub(super) fn claude_reply_stamp(&mut self, record: &Value) -> Result<()> {
        if let Some(inputs) = InputStamp::read(record)
            && inputs.ids().next().is_some()
        {
            self.claude_bind_inputs(&inputs, record["origin"]["kind"] == "task-notification")?;
        }
        Ok(())
    }

    fn claude_bind_inputs(&mut self, inputs: &InputStamp<'_>, callback: bool) -> Result<bool> {
        let matches_current = self
            .claude
            .foreground
            .as_ref()
            .is_some_and(|command| inputs.includes(&command.id));
        if !matches_current && !callback && (!self.turn_running() || self.claude.result_is_terminal)
        {
            if let Some(id) = inputs.ids().find(|id| self.claude_later_holds(Some(id))) {
                self.claude_start_later(id)?;
            } else if let Some(id) = inputs.ids().find(|id| self.claude.steers.contains(*id)) {
                self.claude_accept_steer(id)?;
            }
        }
        if !self.turn_running()
            || self
                .claude
                .foreground
                .as_ref()
                .is_some_and(|command| !inputs.includes(&command.id))
            || (callback && !matches_current)
        {
            return Ok(false);
        }
        for id in inputs.ids() {
            self.claude_confirm_input(id);
            if self.claude.steers.contains(id) {
                self.claude_attach_steer(id, false);
            }
        }
        Ok(true)
    }

    /// A callback can share a result with a known foreground command. It
    /// must never start a queued command or conclude unrelated foreground work.
    pub(super) fn claude_result_membership(&mut self, record: &Value) -> Result<bool> {
        let Some(inputs) = InputStamp::read(record) else {
            return Ok(false);
        };
        let callback = record["origin"]["kind"] == "task-notification";
        let correlated = inputs.ids().next().is_some();
        if correlated {
            if !self.claude_bind_inputs(&inputs, callback)? {
                return Ok(false);
            }
            if let Some(command) = self.claude.foreground.as_mut() {
                command.result_confirmed = true;
            }
            for id in inputs.ids() {
                self.claude.steers.remove(id);
            }
        } else if !self.turn_running() || (callback && self.claude.foreground.is_some()) {
            return Ok(false);
        }
        if let Some(active) = self
            .snapshot
            .as_mut()
            .and_then(|s| s.executions.active_record_mut())
        {
            if correlated {
                active.confirm_native_membership();
            }
            // At the SDK's 64-entry cap absence is not evidence of exclusion.
            if inputs.consumed.is_some_and(|ids| ids.len() < 64) {
                active
                    .message_ids
                    .retain(|id| !self.claude.steers.contains(id));
            } else {
                for id in &active.message_ids {
                    self.claude.steers.remove(id);
                }
            }
        }
        Ok(true)
    }
}

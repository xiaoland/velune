use super::*;
use std::borrow::Cow;

impl CoreRuntime {
    pub(super) fn mcp_read_ref(
        &self,
        caller: &McpCaller,
        device: &str,
        raw: &str,
        action: Action,
    ) -> Result<Reference> {
        if raw.starts_with("agents://") {
            let candidates = self
                .mcp_agent_matches(caller, raw, None, action)?
                .into_iter()
                .map(|item| conversation_ref(device, &item.id))
                .collect();
            return api::unique_match(candidates)?.parse();
        }
        raw.parse()
    }

    pub(super) fn mcp_snapshot<'a>(
        &'a self,
        id: &str,
        history: Option<&'a ConversationSnapshot>,
    ) -> Result<Cow<'a, ConversationSnapshot>> {
        if let Some(history) = history.filter(|snapshot| snapshot.conversation.id == id) {
            return Ok(Cow::Borrowed(history));
        }
        self.mcp_session(id)
            .ok_or_else(missing)?
            .native_transcript_snapshot()
            .map(Cow::Owned)
            .ok_or_else(|| Error::new(Code::Unavailable, "会话消息尚未准备完成"))
    }

    pub(crate) fn prepare_mcp_history(
        &mut self,
        caller: &McpCaller,
        request: &mut Request,
    ) -> Result<Option<Box<conversation_history::ConversationHistoryRequest>>> {
        let read_only = matches!(request, Request::Read(_));
        if !read_only
            && !matches!(
                request,
                Request::Conversation(
                    api::Conversation::Fork { .. } | api::Conversation::EditMessage { .. }
                )
            )
        {
            return Ok(None);
        }
        caller.authorize_request(request)?;
        let device = self.mcp_device()?;
        if request.device()?.is_some_and(|id| id != device) {
            return Err(Error::new(Code::NotFound, "该引用属于其他设备"));
        }
        let (id, action, message, full_messages) = match request {
            Request::Read(read)
                if matches!(read.view, None | Some(View::Summary | View::Messages)) =>
            {
                let parsed = self.mcp_read_ref(caller, &device, &read.reference, Action::Read)?;
                let Reference::Device { ref object, .. } = parsed else {
                    return Ok(None);
                };
                let (id, message) = match object {
                    Object::Conversation(id) => (id.clone(), None),
                    Object::Message {
                        conversation,
                        message,
                    } => (conversation.clone(), Some(message.clone())),
                    _ => return Ok(None),
                };
                read.reference = parsed.to_string();
                (id, Action::Read, message, read.view == Some(View::Messages))
            }
            Request::Conversation(operation) if !read_only => {
                caller.device_scope()?;
                let Object::Conversation(id) = target_on(&device, operation.reference())? else {
                    return Ok(None);
                };
                let message = match operation {
                    api::Conversation::Fork { message_id, .. }
                    | api::Conversation::EditMessage { message_id, .. } => message_id.clone(),
                    _ => unreachable!("history mutation route"),
                };
                (id, Action::Send, Some(message), false)
            }
            _ => return Ok(None),
        };
        caller.authorize(&id, action)?;
        if self.mcp_session(&id).is_some_and(|session| {
            if session
                .history_window
                .as_ref()
                .is_none_or(|window| window.older.is_none())
            {
                return true;
            }
            !full_messages
                && message.as_ref().is_none_or(|id| {
                    session
                        .native_transcript_snapshot()
                        .is_some_and(|snapshot| {
                            snapshot.messages.iter().any(|message| &message.id == id)
                        })
                })
        }) {
            return Ok(None);
        }
        let source = self.mcp_indexed_conversation(&id)?.ok_or_else(missing)?;
        match self
            .prepare_cold_conversation_read(&source.summary.runtime_id, &id)
            .map_err(failure)?
        {
            conversation_history::ConversationRead::Load(read) => Ok(Some(read)),
            _ => unreachable!("cold history is a worker request"),
        }
    }

    pub(crate) fn finish_mcp_history(
        &mut self,
        caller: McpCaller,
        request: Request,
        revision: Option<u64>,
        loaded: conversation_history::LoadedConversationHistory,
    ) -> Result {
        if matches!(request, Request::Read(_)) {
            let (mut history, projection, _) =
                self.finish_loaded_history(loaded).map_err(failure)?;
            *history.snapshot = self.decorate_snapshot_with(*history.snapshot, projection.as_ref());
            if let Some(live) = self
                .mcp_session(&history.conversation.id)
                .filter(|session| session.history_window.is_some())
                .and_then(Session::native_transcript_snapshot)
                && let Some(first) = live.messages.first()
                && let Some(start) = history
                    .messages
                    .iter()
                    .position(|message| message.id == first.id)
            {
                let mut prefix = std::mem::take(&mut history.messages);
                prefix.truncate(start);
                prefix.extend_from_slice(&live.messages);
                *history.snapshot = live;
                history.messages = prefix;
            }
            return self.run_mcp_with_history(caller, request, revision, None, Some(&history));
        }
        self.install_mcp_mutation_history(loaded)?;
        self.run_mcp(caller, request, revision, None)
    }

    pub(crate) fn install_mcp_mutation_history(
        &mut self,
        loaded: conversation_history::LoadedConversationHistory,
    ) -> Result<()> {
        let home = self.session.key;
        self.focus_conversation(loaded.id());
        let prepared = if self.session.history_window.is_some() {
            self.finish_conversation_refresh(loaded).map(|_| ())
        } else {
            self.finish_submission_history(loaded)
        };
        self.focus_key(home);
        prepared.map_err(failure)
    }

    pub(super) fn mcp_session(&self, id: &str) -> Option<&Session> {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .find(|session| session.presents(id))
    }
}

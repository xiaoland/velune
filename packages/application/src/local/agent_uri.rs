use super::organization::ListedSource;
use super::*;
use crate::AgentUriResolution;
use velune_application_api::{AgentUriUnavailableReason, HistoryReadStage, LocalConversation};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct AgentUri {
    pub family: UriFamily,
    pub session: Option<String>,
    pub child: Option<String>,
    pub query: Option<String>,
    pub limit: usize,
}

pub(crate) fn uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

/// Whether `id` is this conversation's whole ID, with or without its agent. Part of an ID
/// never counts, because short hex runs occur in most of them.
pub(super) fn names_conversation(summary: &ConversationSummary, id: &str) -> bool {
    if summary.id.eq_ignore_ascii_case(id) {
        return true;
    }
    let native = summary
        .id
        .strip_prefix(&summary.runtime_id)
        .and_then(|rest| rest.strip_prefix(':'));
    native.is_some_and(|native| {
        native.eq_ignore_ascii_case(id)
            || history::pi_session_id(native)
                .is_some_and(|session| session.eq_ignore_ascii_case(id))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UriFamily {
    Codex,
    Claude,
    Pi,
}

impl UriFamily {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "codex" => Some(Self::Codex),
            "claude" => Some(Self::Claude),
            "pi" => Some(Self::Pi),
            _ => None,
        }
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Pi => "pi",
        }
    }

    pub(super) fn of(kind: RuntimeKind) -> Option<Self> {
        match kind {
            RuntimeKind::Codex166 => Some(Self::Codex),
            RuntimeKind::ClaudeCode => Some(Self::Claude),
            RuntimeKind::Pi => Some(Self::Pi),
            RuntimeKind::DeepSeek | RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::Cohub => {
                None
            }
        }
    }

    fn child(self, raw: &str) -> Option<String> {
        match self {
            Self::Codex => uuid(raw).then(|| raw.to_ascii_lowercase()),
            Self::Claude => (raw.len() <= 128
                && raw
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
            .then(|| raw.strip_prefix("agent-").unwrap_or(raw).to_string()),
            Self::Pi => None,
        }
    }
}

impl AgentUri {
    pub(super) fn parse(input: &str) -> Result<Self, RuntimeError> {
        let target = input
            .strip_prefix("agents://")
            .ok_or_else(|| RuntimeError::invalid("需要 agents:// 会话地址"))?;
        if input.len() > 4096 || input.chars().any(char::is_control) || target.contains('#') {
            return Err(RuntimeError::invalid("agents:// 地址无效"));
        }
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let parts: Vec<_> = path.split('/').collect();
        let Some(family) = parts.first().copied().and_then(UriFamily::parse) else {
            return Err(RuntimeError::unsupported("Velune 地址入口目前支持 codex、claude、pi；其他代理、路径与角色查询请使用官方 xurl CLI".into()));
        };
        if parts.len() > 3 || parts.iter().any(|part| part.is_empty()) {
            return Err(RuntimeError::invalid(
                "会话地址应为 agents://代理类型/会话ID[/子会话ID]",
            ));
        }
        let mut result = Self {
            family,
            session: None,
            child: None,
            query: None,
            limit: 10,
        };
        if let Some(id) = parts.get(1) {
            if !uuid(id) {
                return Err(RuntimeError::invalid(
                    "会话 ID 必须是原生 UUID；角色查询请使用 xurl CLI",
                ));
            }
            result.session = Some(id.to_ascii_lowercase());
        }
        if let Some(child) = parts.get(2) {
            let Some(child) = family.child(child) else {
                return Err(RuntimeError::invalid(
                    "此子会话地址不受支持；Pi 条目地址请使用 xurl CLI",
                ));
            };
            result.child = Some(child);
            if result.child.as_deref() == Some("") {
                return Err(RuntimeError::invalid("子会话 ID 不能为空"));
            }
        }
        if !query.is_empty() && result.session.is_some() {
            return Err(RuntimeError::invalid("打开会话不接受查询或 CLI 执行参数"));
        }
        let bytes = query.as_bytes();
        for (i, b) in bytes.iter().enumerate() {
            if *b == b'%'
                && (i + 2 >= bytes.len()
                    || !bytes[i + 1].is_ascii_hexdigit()
                    || !bytes[i + 2].is_ascii_hexdigit())
            {
                return Err(RuntimeError::invalid("地址查询的百分号编码无效"));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            if !seen.insert(key.to_string()) {
                return Err(RuntimeError::invalid("地址包含重复查询参数"));
            }
            match key.as_ref() {
                "q" => result.query = Some(value.to_lowercase()),
                "limit" => {
                    result.limit = value
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (1..=100).contains(n))
                        .ok_or_else(|| RuntimeError::invalid("limit 必须在 1 到 100 之间"))?
                }
                _ => {
                    return Err(RuntimeError::invalid(
                        "Velune 查询只接受 q（标题）和 limit；完整搜索请使用 xurl CLI",
                    ));
                }
            }
        }
        Ok(result)
    }
}

impl CoreRuntime {
    pub(super) fn agents_uri(
        &self,
        summary: &ConversationSummary,
    ) -> Result<String, AgentUriUnavailableReason> {
        use AgentUriUnavailableReason::{
            LinkedConversation, MissingNativeId, SideChat, UnsupportedRuntime,
        };
        match LocalConversation::of(&summary.id) {
            Some(LocalConversation::SideChat) => return Err(SideChat),
            Some(LocalConversation::Draft) => return Err(MissingNativeId),
            None => {}
        }
        if self
            .conversation_links
            .iter()
            .any(|link| link.id == summary.id)
        {
            return Err(LinkedConversation);
        }
        let runtime = self
            .resolve_runtime_address(&summary.runtime_id)
            .configured_instance()
            .map_err(|_| UnsupportedRuntime)?;
        let family = UriFamily::of(runtime.type_id).ok_or(UnsupportedRuntime)?;
        let prefix = format!("{}:", runtime.id);
        let native = summary.id.strip_prefix(&prefix).ok_or(MissingNativeId)?;
        let id = match family {
            // Pi records with an absent or ambiguous SDK ID are addressed by file path.
            UriFamily::Pi => history::pi_session_id(native)
                .ok_or(MissingNativeId)?
                .into(),
            UriFamily::Codex => match summary
                .parent_conversation_id
                .as_deref()
                .and_then(|id| id.strip_prefix(&prefix))
            {
                Some(parent) => format!("{parent}/{native}"),
                None => native.into(),
            },
            UriFamily::Claude => native.replace("/agent-", "/"),
        };
        let uri = format!("agents://{}/{id}", family.name());
        AgentUri::parse(&uri).map_err(|_| MissingNativeId)?;
        Ok(uri)
    }

    pub(crate) fn resolve_agent_uri(
        &self,
        input: &str,
        runtime_id: Option<&str>,
    ) -> Result<AgentUriResolution, RuntimeError> {
        let started = std::time::Instant::now();
        let uri = AgentUri::parse(input);
        tracing::info!(target: "velune_application", event = "agent_uri_resolution", phase = "parse",
            ok = uri.is_ok(), elapsed_us = started.elapsed().as_micros() as u64);
        let uri = uri?;
        let started = std::time::Instant::now();
        let candidates = match runtime_id {
            Some(id) => {
                std::slice::from_ref(self.resolve_runtime_address(id).configured_instance()?)
            }
            None => &self.runtime_instances,
        };
        let runtimes: Vec<_> = candidates
            .iter()
            .filter(|r| r.enabled && UriFamily::of(r.type_id) == Some(uri.family))
            .collect();
        tracing::info!(target: "velune_application", event = "agent_uri_resolution", phase = "select_runtimes",
            runtimes = runtimes.len(), elapsed_us = started.elapsed().as_micros() as u64);
        if runtimes.is_empty() {
            return Err(RuntimeError::invalid("当前设备没有匹配且已启用的代理"));
        }
        let mut result = AgentUriResolution {
            conversations: Vec::new(),
            failures: Vec::new(),
        };
        for runtime in runtimes {
            let source_key = match self.runtime_source_key(runtime) {
                Ok(source) => source,
                Err(error) => {
                    result.failures.push(error.history_failure(
                        runtime.id.clone(),
                        HistoryReadStage::Lookup,
                        None,
                    ));
                    continue;
                }
            };
            let started = std::time::Instant::now();
            let resolved = self.resolve_agent_uri_in(&uri, runtime, &source_key);
            tracing::info!(target: "velune_application", event = "agent_uri_resolution", phase = "find_conversation",
                runtime_type = %runtime.type_id, ok = resolved.is_ok(), elapsed_ms = started.elapsed().as_millis() as u64);
            match resolved {
                Ok(sources) if source_key.is_current(self) => {
                    for source in sources {
                        self.reached.borrow_mut().insert(
                            source.summary.id.clone(),
                            browsing::CachedSource {
                                source: source_key.clone(),
                                value: source.clone(),
                            },
                        );
                        let listed = if self.conversation_link(&source.summary.id).is_some() {
                            match self.resolve_listed_conversation(&source.summary.id) {
                                Ok(Some(logical)) => self.listed(&logical),
                                Ok(None) => continue,
                                Err(error) => {
                                    result.failures.push(error.history_failure(
                                        runtime.id.clone(),
                                        HistoryReadStage::Lookup,
                                        Some(source.summary.id.clone()),
                                    ));
                                    continue;
                                }
                            }
                        } else {
                            self.listed(&source)
                        };
                        if !result
                            .conversations
                            .iter()
                            .any(|existing| existing.conversation.id == listed.conversation.id)
                        {
                            result.conversations.push(listed);
                        }
                    }
                }
                Ok(_) => {
                    result.failures.push(
                        RuntimeError::invalid("运行时历史来源已改变，请刷新后重试")
                            .history_failure(runtime.id.clone(), HistoryReadStage::Lookup, None),
                    )
                }
                Err(error) => result.failures.push(error.history_failure(
                    runtime.id.clone(),
                    HistoryReadStage::Lookup,
                    None,
                )),
            }
        }
        result
            .conversations
            .sort_by_key(|item| std::cmp::Reverse(item.conversation.updated_at_unix_ms));
        if uri.session.is_none() {
            result.conversations.truncate(uri.limit);
        }
        Ok(result)
    }

    fn resolve_agent_uri_in(
        &self,
        uri: &AgentUri,
        runtime: &RuntimeInstance,
        source: &runtime_source::RuntimeSourceKey,
    ) -> Result<Vec<ListedSource>, RuntimeError> {
        let exact_codex = uri
            .session
            .as_deref()
            .filter(|_| uri.family == UriFamily::Codex)
            .map(|session| {
                let native = uri.child.as_deref().unwrap_or(session);
                let id = format!("{}:{native}", runtime.id);
                let parent = uri
                    .child
                    .as_ref()
                    .map(|_| format!("{}:{session}", runtime.id));
                (id, parent)
            });
        let live = |id: &str| {
            std::iter::once(&self.session)
                .chain(&self.parked)
                .filter(|session| session.side.is_none() && session.active_state.live().is_some())
                .filter_map(|session| Some((session, session.projected()?)))
                .find(|(_, view)| {
                    view.conversation.id == id && view.conversation.runtime_id == runtime.id
                })
        };
        let matches_parent = |summary: &ConversationSummary, parent: Option<&str>| {
            parent.is_none_or(|parent| summary.parent_conversation_id.as_deref() == Some(parent))
        };
        if let Some((id, parent)) = &exact_codex
            && let Some((session, view)) = live(id)
            && matches_parent(&view.conversation, parent.as_deref())
            && session.execution().is_some_and(|execution| {
                self.session_execution_source(execution)
                    .as_ref()
                    .is_ok_and(|key| key == source)
            })
        {
            tracing::info!(target: "velune_application", event = "agent_uri_resolution",
                phase = "live_conversation");
            return Ok(vec![ListedSource {
                summary: view.conversation.clone().into(),
                archived_natively: false,
                provisional: false,
            }]);
        }
        if let Some((id, parent)) = &exact_codex
            && self
                .cached_index(runtime)
                .is_some_and(|entries| entries.iter().any(|entry| entry.id == *id))
            && let Some(summary) = self
                .listed_summary(runtime, id)
                .filter(|summary| matches_parent(summary, parent.as_deref()))
        {
            tracing::info!(target: "velune_application", event = "agent_uri_resolution",
                    phase = "indexed_conversation");
            return Ok(vec![ListedSource {
                summary,
                archived_natively: false,
                provisional: false,
            }]);
        }
        let started = std::time::Instant::now();
        let indexed = self.index_history(runtime);
        tracing::info!(target: "velune_application", event = "agent_uri_resolution", phase = "index_history",
            runtime_type = %runtime.type_id, ok = indexed.is_ok(), elapsed_ms = started.elapsed().as_millis() as u64);
        indexed?;
        let listed = |id: &str| {
            self.listed_summary(runtime, id)
                .or_else(|| live(id).map(|(_, view)| view.conversation.clone().into()))
        };
        if let Some((id, parent)) = exact_codex {
            let found = match listed(&id) {
                Some(summary) => Some((summary, false)),
                None => browsing::shared_summaries(history::list_archived(
                    &self.history_config(runtime)?,
                    &runtime.id,
                )?)
                .into_iter()
                .find(|summary| summary.id == id)
                .map(|summary| (summary, true)),
            };
            return Ok(found
                .into_iter()
                .filter(|(summary, _)| matches_parent(summary, parent.as_deref()))
                .map(|(summary, archived_natively)| ListedSource {
                    summary,
                    archived_natively,
                    provisional: false,
                })
                .collect());
        }
        let entries = self.indexed(runtime);
        let ids: Vec<String> = if let Some(session) = &uri.session {
            if uri.family == UriFamily::Pi {
                entries
                    .iter()
                    .filter(|entry| {
                        entry
                            .hint
                            .session_id
                            .as_deref()
                            .is_some_and(|id| id.eq_ignore_ascii_case(session))
                    })
                    .map(|entry| entry.id.clone())
                    .collect()
            } else {
                vec![format!(
                    "{}:{session}{}",
                    runtime.id,
                    uri.child
                        .as_ref()
                        .map(|id| format!("/agent-{id}"))
                        .unwrap_or_default()
                )]
            }
        } else {
            entries.iter().map(|entry| entry.id.clone()).collect()
        };
        self.read_indexed(runtime, &ids)?;
        Ok(ids
            .into_iter()
            .filter_map(|id| listed(&id))
            .filter(|summary| {
                uri.query
                    .as_ref()
                    .is_none_or(|q| summary.title.display_text().to_lowercase().contains(q))
            })
            .map(|summary| ListedSource {
                summary,
                archived_natively: false,
                provisional: false,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses_do_not_carry_execution_or_filesystem_arguments() {
        let id = "019c871c-b1f9-7f60-9c4f-87ed09f13592";
        assert_eq!(
            AgentUri::parse(&format!("agents://claude/{id}/agent-a12"))
                .unwrap()
                .child
                .as_deref(),
            Some("a12")
        );
        let query = AgentUri::parse("agents://codex?q=hello+world&limit=3").unwrap();
        assert_eq!(query.query.as_deref(), Some("hello world"));
        assert_eq!(query.limit, 3);
        for address in [
            format!("agents://codex/{id}?model=x"),
            format!("agents://claude/{id}/.."),
            "agents://codex/../../file".into(),
            "agents://codex?q=%xx".into(),
            "agents://codex?limit=0".into(),
            "agents://codex?limit=1&limit=2".into(),
            "agents://codex?cd=/tmp".into(),
            "agents://codex#x".into(),
        ] {
            assert!(AgentUri::parse(&address).is_err(), "{address}");
        }
    }
}

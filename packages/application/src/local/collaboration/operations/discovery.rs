use super::*;

impl CoreRuntime {
    pub(super) fn runtime_fact(
        &self,
        caller: &McpCaller,
        device: &str,
        runtime: &RuntimeInstance,
        revision: Option<u64>,
    ) -> Value {
        let same_access_path = self.same_access_path(caller, runtime);
        json!({
            "ref": reference(device, Object::Runtime(runtime.id.clone())),
            "runtime_id": runtime.id, "name": runtime.name, "type": runtime.type_id.id(),
            "revision": revision.map(|revision| revision.to_string()),
            "enabled": runtime.enabled, "same_access_path": same_access_path,
            "location": if !caller.is_remote() { Some(self.collaboration_location(runtime)) } else { None },
            "xurl": same_access_path.then(|| self.xurl_invocation(runtime)).flatten(),
        })
    }

    pub(super) fn conversation_fact(
        &self,
        device: &str,
        item: &ConversationSummary,
        archived: bool,
    ) -> Value {
        json!({
            "ref": conversation_ref(device, &item.id),
            "runtime_ref": reference(device, Object::Runtime(item.runtime_id.clone())),
            "runtime_id": item.runtime_id, "title": item.title.display_text(),
            "cwd": item.cwd, "updated_at_unix_ms": item.updated_at_unix_ms,
            "archived": archived, "agents_uri": self.agents_uri(item).ok(),
        })
    }

    pub(super) fn mcp_find(
        &mut self,
        caller: &McpCaller,
        device: &str,
        request: api::Find,
        revision: Option<u64>,
        remote: Option<&dyn crate::RemoteConfigBridge>,
    ) -> Result {
        let filters = request.filters.unwrap_or_default();
        let text = filters.text.as_deref().map(str::to_lowercase);
        if request.kind == api::FindKind::BackgroundTasks {
            return self.mcp_find_background(
                caller,
                device,
                request.parent.as_deref(),
                &filters,
                request.cursor.as_deref(),
                request.limit,
            );
        }
        let parent_runtime = match request.parent {
            Some(parent) => match target_on(device, &parent)? {
                Object::Runtime(id) if request.kind == api::FindKind::Conversations => Some(id),
                _ => return Err(invalid("parent 须指向所查询会话的运行时或后台任务的会话")),
            },
            None => None,
        };
        if let (Some(parent), Some(runtime)) = (&parent_runtime, &filters.runtime_id)
            && parent != runtime
        {
            return Err(invalid("parent 和 runtime_id 指向不同运行时"));
        }
        let runtime_id = filters.runtime_id.as_deref().or(parent_runtime.as_deref());
        let matches_text = |value: &str| {
            text.as_ref()
                .is_none_or(|text| value.to_lowercase().contains(text))
        };
        let mut values = Vec::new();
        let mut partial = None;
        match request.kind {
            api::FindKind::Devices => {
                let mut devices = vec![(device.to_owned(), String::new())];
                if caller.can_route()
                    && let Some(remote) = remote
                {
                    devices.extend(remote.mcp_devices());
                }
                for (id, name) in devices {
                    if request.device.as_ref().is_some_and(|wanted| *wanted != id)
                        || !(matches_text(&id) || matches_text(&name))
                    {
                        continue;
                    }
                    let mut item = json!({"device_id":id});
                    if !name.is_empty() {
                        item["name"] = json!(name);
                    }
                    values.push(item);
                }
            }
            api::FindKind::Runtimes => {
                if !caller.scope.permits_configuration() {
                    caller.device_scope()?;
                }
                for runtime in &self.runtime_instances {
                    if (runtime.enabled || caller.scope.permits_configuration())
                        && matches_text(&runtime.name)
                        && runtime_id.is_none_or(|id| id == runtime.id)
                    {
                        values.push(self.runtime_fact(caller, device, runtime, revision));
                    }
                }
            }
            api::FindKind::Routes => {
                values.extend(self.mcp_routes(device, revision).into_iter().filter(|r| {
                    r["name"].as_str().is_some_and(matches_text)
                        || r["id"].as_str().is_some_and(matches_text)
                }));
            }
            api::FindKind::Providers => {
                values.extend(
                    self.mcp_providers(device, revision)
                        .into_iter()
                        .filter(|provider| provider["name"].as_str().is_some_and(matches_text)),
                );
            }
            api::FindKind::Config | api::FindKind::Settings => {
                for section in crate::local::mcp_configuration::SECTIONS
                    .iter()
                    .filter(|section| matches_text(section))
                {
                    values.push(json!({
                        "ref": reference(device, Object::Config((*section).into())),
                        "section": section,
                        "revision": revision.map(|r| r.to_string()),
                        "value": self.mcp_section(section)?,
                    }));
                }
                for section in api::RemoteSettingsSection::ALL
                    .into_iter()
                    .filter(|section| matches_text(section.name()))
                {
                    use crate::local::mcp_configuration::remote_section;
                    let value = match remote_section(remote, device, section) {
                        Ok(value) => value,
                        Err(error) if error.code == Code::Unavailable => json!({
                            "ref": reference(device, Object::Config(section.name().into())),
                            "section": section.name(), "available": false,
                        }),
                        Err(error) => return Err(error),
                    };
                    values.push(value);
                }
            }
            api::FindKind::Conversations => {
                let (mut items, gaps) =
                    self.mcp_list_conversations(caller, &filters, runtime_id)?;
                partial = gaps;
                items.retain(|item| {
                    filters
                        .archived
                        .is_none_or(|archived| item.archived == archived)
                        && filters
                            .cwd
                            .as_ref()
                            .is_none_or(|cwd| item.conversation.cwd.as_ref() == Some(cwd))
                        && filters
                            .project
                            .as_ref()
                            .is_none_or(|project| item.project.as_ref() == Some(project))
                        && runtime_id.is_none_or(|id| item.conversation.runtime_id == id)
                        && matches_text(item.conversation.title.display_text())
                });
                items.sort_by(|a, b| {
                    b.conversation
                        .updated_at_unix_ms
                        .cmp(&a.conversation.updated_at_unix_ms)
                        .then_with(|| a.conversation.id.cmp(&b.conversation.id))
                });
                for item in items {
                    values.push(self.mcp_listed_fact(device, &item)?);
                }
            }
            api::FindKind::Schedules => {
                for task in self.scheduled_tasks.tasks().map_err(failure)? {
                    if matches_text(&task.name) {
                        values.push(Self::mcp_schedule_fact(device, &task));
                    }
                }
            }
            api::FindKind::BackgroundTasks => unreachable!("handled before parent validation"),
        }
        let mut result = page(values, request.cursor.as_deref(), request.limit)?;
        if let Some(gaps) = partial {
            result["partial"] = json!(true);
            result["history_gaps"] = gaps;
        }
        if matches!(
            request.kind,
            api::FindKind::Runtimes
                | api::FindKind::Routes
                | api::FindKind::Providers
                | api::FindKind::Config
                | api::FindKind::Settings
        ) {
            result["revision"] = json!(revision.map(|revision| revision.to_string()));
        }
        Ok(result)
    }

    pub(super) fn mcp_agent_matches(
        &self,
        caller: &McpCaller,
        uri: &str,
        runtime: Option<&str>,
        action: Action,
    ) -> Result<Vec<ConversationSummary>> {
        if matches!(caller.scope, Scope::Sessions(_)) {
            return Ok(self
                .mcp_scoped_agent_matches(caller, uri, runtime, action)?
                .into_iter()
                .map(|item| item.conversation)
                .collect());
        }
        let matches = self.resolve_agent_uri(uri, runtime).map_err(failure)?;
        if !matches.failures.is_empty() && caller.scope.permits_device_sessions() {
            return Err(management::incomplete_history(&matches.failures, &[]));
        }
        Ok(matches
            .conversations
            .into_iter()
            .map(|item| item.conversation)
            .filter(|item| caller.permits(&item.id, action))
            .collect())
    }

    pub(super) fn mcp_scoped_agent_matches(
        &self,
        caller: &McpCaller,
        raw: &str,
        runtime: Option<&str>,
        action: Action,
    ) -> Result<Vec<ListedConversation>> {
        use crate::local::agent_uri::{AgentUri, UriFamily};
        let Scope::Sessions(sessions) = &caller.scope else {
            return Ok(Vec::new());
        };
        let uri = AgentUri::parse(raw).map_err(failure)?;
        let mut matches = Vec::new();
        for id in sessions.keys().filter(|id| caller.permits(id, action)) {
            let Some((owner, native)) = id.split_once(':') else {
                continue;
            };
            if runtime.is_some_and(|id| id != owner) {
                continue;
            }
            let Ok(owner) = self.resolve_runtime_address(owner).configured_instance() else {
                continue;
            };
            if UriFamily::of(owner.type_id) != Some(uri.family) {
                continue;
            }
            if let Some(session) = &uri.session {
                let plausible = match uri.family {
                    UriFamily::Codex => {
                        native.eq_ignore_ascii_case(uri.child.as_ref().unwrap_or(session))
                    }
                    UriFamily::Claude => native
                        .split('/')
                        .next()
                        .is_some_and(|id| id.eq_ignore_ascii_case(session)),
                    UriFamily::Pi => true,
                };
                if !plausible {
                    continue;
                }
            }
            let Some(source) = self.mcp_indexed_conversation(id)? else {
                continue;
            };
            let listed = self.listed(&source);
            let address = listed
                .agents_uri
                .as_deref()
                .and_then(|address| AgentUri::parse(address).ok());
            if let Some(address) = address
                && (uri.session.is_none()
                    || (address.session == uri.session && address.child == uri.child))
                && uri.query.as_ref().is_none_or(|needle| {
                    listed
                        .conversation
                        .title
                        .display_text()
                        .to_lowercase()
                        .contains(needle)
                })
            {
                matches.push(listed);
            }
        }
        matches.sort_by_key(|item| std::cmp::Reverse(item.conversation.updated_at_unix_ms));
        if uri.session.is_none() {
            matches.truncate(uri.limit);
        }
        Ok(matches)
    }
}

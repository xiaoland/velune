use super::*;

impl CoreRuntime {
    pub(super) fn mcp_read(
        &mut self,
        caller: &McpCaller,
        device: &str,
        request: api::Read,
        revision: Option<u64>,
        remote: Option<&dyn crate::RemoteConfigBridge>,
        history: Option<&ConversationSnapshot>,
    ) -> Result {
        api::page_limit(request.limit)?;
        let parsed = self.mcp_read_ref(caller, device, &request.reference, Action::Read)?;
        let canonical = parsed.to_string();
        let Reference::Device { object, .. } = parsed else {
            let after = api::inbox_sequence(request.cursor.as_deref())?;
            let page = self.ledger().inbox(
                &caller.principal,
                &caller.scope,
                device,
                after,
                api::page_limit(request.limit)?,
            )?;
            return Ok(json!(page));
        };
        if let Some(id) = object.conversation() {
            caller.authorize(id, Action::Read)?;
        } else if !matches!(object, Object::Attachment(_) | Object::BackgroundTask(_))
            && !caller.scope.permits_configuration()
        {
            caller.device_scope()?;
        }
        let mut result = match object {
            Object::Attachment(id) if matches!(request.view, None | Some(View::Summary)) => {
                self.mcp_read_attachment(caller, device, &id)?
            }
            Object::Schedule(id) if matches!(request.view, None | Some(View::Summary)) => {
                self.mcp_read_schedule(caller, device, &id)?
            }
            Object::ScheduleRun { schedule, run }
                if matches!(request.view, None | Some(View::Summary)) =>
            {
                self.mcp_read_schedule_run(device, &schedule, &run)?
            }
            Object::BackgroundTask(id)
                if matches!(request.view, None | Some(View::Summary | View::Output)) =>
            {
                self.mcp_read_background(
                    caller,
                    device,
                    &id,
                    request.view,
                    request.cursor.as_deref(),
                )?
            }

            Object::Runtime(id)
                if matches!(request.view, None | Some(View::Summary | View::Effective)) =>
            {
                let runtime = self
                    .resolve_runtime_address(&id)
                    .configured_instance()
                    .map_err(|_| Error::new(Code::NotFound, "没有这个运行时"))?;
                let mut fact = self.runtime_fact(caller, device, runtime, revision);
                if request.view == Some(View::Effective) {
                    let mut effective = self.mcp_effective_runtime(&id)?;
                    effective["first_turn"] = match self.ledger().first_success(&id)? {
                        Some((turn, conversation)) if caller.scope.permits_device_sessions() => {
                            json!({
                                "state":"completed",
                                "turn_ref":turn_ref(device, &conversation, &turn),
                            })
                        }
                        Some(_) => json!({"state":"completed"}),
                        None => json!({"state":"unverified"}),
                    };
                    if let (Some(fact), Some(effective)) =
                        (fact.as_object_mut(), effective.as_object())
                    {
                        fact.extend(effective.clone());
                    }
                }
                if caller.scope.permits_device_sessions() {
                    fact["submission_token"] =
                        json!(self.ledger().token(&caller.principal, &canonical)?);
                }
                fact
            }
            Object::Route(key)
                if matches!(request.view, None | Some(View::Summary | View::Effective)) =>
            {
                let mut fact = self
                    .mcp_routes(device, revision)
                    .into_iter()
                    .find(|v| v["ref"] == canonical)
                    .ok_or_else(crate::local::mcp_configuration::missing)?;
                if request.view == Some(View::Effective) {
                    self.mcp_route_decisions(device, &key, &mut fact)?;
                }
                fact
            }
            Object::Provider(key)
                if matches!(request.view, None | Some(View::Summary | View::Effective)) =>
            {
                let mut fact = self
                    .mcp_providers(device, revision)
                    .into_iter()
                    .find(|provider| provider["ref"] == canonical)
                    .ok_or_else(crate::local::mcp_configuration::missing)?;
                if request.view == Some(View::Effective) {
                    let (gateway, provider) =
                        crate::local::mcp_configuration::provider_identity(&key);
                    let quota = self
                        .provider_quota(gateway.into(), provider.into(), false)
                        .map_err(mcp_failure)?;
                    fact["quota"] = json!(quota.observation);
                    self.mcp_funding(&key, &mut fact)?;
                }
                fact
            }
            Object::Config(section)
                if matches!(request.view, None | Some(View::Summary | View::Effective)) =>
            {
                if let Some(section) = api::RemoteSettingsSection::parse(&section) {
                    crate::local::mcp_configuration::remote_section(remote, device, section)?
                } else {
                    json!({"ref": canonical, "section": section, "value": self.mcp_section(&section)?,
                        "revision": revision.map(|r| r.to_string())})
                }
            }
            Object::Conversation(id)
                if matches!(request.view, None | Some(View::Summary | View::Messages)) =>
            {
                let snapshot = self.mcp_snapshot(&id, history)?;
                if request.view == Some(View::Messages) {
                    page(
                        snapshot
                            .messages
                            .iter()
                            .map(|message| message_fact(device, &id, message))
                            .collect(),
                        request.cursor.as_deref(),
                        request.limit,
                    )?
                } else {
                    let listed = self
                        .mcp_indexed_conversation(&id)?
                        .map(|source| self.listed(&source));
                    let mut fact = match &listed {
                        Some(listed) => self.mcp_listed_fact(device, listed)?,
                        None => self.conversation_fact(device, &snapshot.conversation, false),
                    };
                    fact["ref"] = json!(canonical);
                    fact["run_state"] = json!(snapshot.run_state);
                    fact["snapshot_revision"] = json!(snapshot.revision);
                    fact["edit_revision"] = json!(self.edit_revision(&snapshot));
                    if let Some(bound) = self
                        .mcp_session(&id)
                        .and_then(|session| session.mcp_turn.as_ref())
                    {
                        fact["turn_ref"] = json!(turn_ref(device, &id, &bound.id));
                    }
                    if caller.permits(&id, Action::Send) {
                        fact["submission_token"] =
                            json!(self.ledger().token(&caller.principal, &canonical)?);
                    }
                    fact
                }
            }
            Object::Message {
                conversation,
                message,
            } if matches!(request.view, None | Some(View::Summary | View::Messages)) => {
                let snapshot = self.mcp_snapshot(&conversation, history)?;
                let message = snapshot
                    .messages
                    .iter()
                    .find(|m| m.id == message)
                    .ok_or_else(|| Error::new(Code::NotFound, "没有这条消息"))?;
                let mut fact = message_fact(device, &conversation, message);
                fact["edit_revision"] = json!(self.edit_revision(&snapshot));
                fact
            }
            Object::Turn { conversation, turn }
                if matches!(request.view, None | Some(View::Summary | View::Turn)) =>
            {
                self.mcp_turn_fact(caller, device, &conversation, &turn)?
            }
            Object::Interaction {
                conversation,
                turn,
                interaction,
            } if matches!(request.view, None | Some(View::Summary | View::Interaction)) => {
                let record = self.checked_turn(&conversation, &turn)?;
                if let Some((_, state)) = self.ledger().answer(&turn, &interaction)? {
                    json!({"state": state, "turn_ref": turn_ref(device, &conversation, &turn)})
                } else {
                    let session = self.active_mcp_session(&conversation, &turn, &record)?;
                    let item = pending(session, &interaction)
                        .ok_or_else(|| closed("interaction_expired"))?;
                    interaction_fact(caller, device, &record, session, &turn, item)
                }
            }
            _ => return Err(unsupported()),
        };
        result["ref"] = json!(canonical);
        Ok(result)
    }

    pub(super) fn checked_turn(&self, conversation: &str, id: &str) -> Result<Turn> {
        let record = self.ledger().turn(id)?;
        if record.conversation != conversation {
            return Err(Error::new(Code::NotFound, "该轮次不属于此会话"));
        }
        Ok(record)
    }

    pub(super) fn active_mcp_session(
        &self,
        conversation: &str,
        turn: &str,
        record: &Turn,
    ) -> Result<&Session> {
        if record.state != "accepted" {
            return Err(closed(&record.state));
        }
        self.mcp_session(conversation)
            .filter(|session| {
                session.mcp_turn.as_ref().is_some_and(|bound| {
                    bound.id == turn
                        && bound.activity.is_some()
                        && session
                            .projected()
                            .and_then(|view| view.executions.current.as_ref())
                            .is_some_and(|activity| {
                                !activity.ended && bound.activity.as_ref() == Some(&activity.id)
                            })
                })
            })
            .ok_or_else(|| closed("turn_no_longer_active"))
    }

    pub(in crate::local::collaboration) fn mcp_find_turns(
        &mut self,
        caller: &McpCaller,
        query: api::server::local::Turns,
    ) -> Result {
        let limit = api::page_limit(query.limit)?;
        let device = self.mcp_device()?;
        let turns = self.ledger().initiated_turns(
            &caller.principal,
            query.cursor.as_deref(),
            query.history,
            limit + 1,
        )?;
        let next = (turns.len() > limit).then(|| &turns[limit - 1].id);
        let mut items = Vec::new();
        for turn in turns.iter().take(limit) {
            let conversation = &turn.conversation;
            caller.authorize(conversation, Action::Read)?;
            let mut item = json!({
                "conversation_ref": conversation_ref(&device, conversation),
                "turn_ref": turn_ref(&device, conversation, &turn.id),
                "state": turn.state,
            });
            if let Some(view) = self.mcp_session(conversation).and_then(Session::projected) {
                item["title"] = json!(view.conversation.title.display_text());
                item["cwd"] = json!(view.conversation.cwd);
            }
            if turn.state == "failed" {
                self.describe_resume(&mut item, &device, conversation, &turn.id)?;
            }
            items.push(item);
        }
        Ok(json!({"items": items, "next_cursor": next}))
    }

    pub(in crate::local::collaboration) fn mcp_track(
        &mut self,
        caller: &McpCaller,
        target: &TrackTarget,
    ) -> Result {
        let device = self.mcp_device()?;
        let by_key;
        let refs: &[Reference] = match target {
            TrackTarget::Turns(refs) => refs,
            TrackTarget::Key { key, .. } => {
                by_key = self.ledger().receipt_turn(&caller.principal, key)?;
                std::slice::from_ref(&by_key)
            }
        };
        let mut ready = Vec::new();
        let mut turns = Vec::new();
        for reference in refs {
            let Reference::Device {
                device: target,
                object: Object::Turn { conversation, turn },
            } = reference
            else {
                return Err(invalid("跟进需要 turn_ref"));
            };
            if target != &device {
                return Err(Error::new(Code::NotFound, "该引用属于其他设备"));
            }
            caller.authorize(conversation, Action::Read)?;
            let mut fact = self.mcp_turn_fact(caller, &device, conversation, turn)?;
            fact["ref"] = json!(reference.to_string());
            if !matches!(
                fact["state"].as_str(),
                Some("queued" | "accepted" | "sending" | "stop_requested")
            ) || !fact["queue_paused"].is_null()
                || fact["interactions"]
                    .as_array()
                    .is_some_and(|items| !items.is_empty())
            {
                ready.push(reference.to_string());
            }
            turns.push(fact);
        }
        let mut result = json!({"ready":ready,"turns":turns});
        if matches!(caller.context, CallerContext::Peer) {
            result["poll"] = json!(true);
        }
        Ok(result)
    }

    fn mcp_turn_fact(
        &self,
        caller: &McpCaller,
        device: &str,
        conversation: &str,
        turn: &str,
    ) -> Result {
        let record = self.checked_turn(conversation, turn)?;
        let (interactions, message_ids) = if let Ok(session) =
            self.active_mcp_session(conversation, turn, &record)
        {
            let view = session.projected().expect("validated active session");
            let mut questions = Vec::new();
            for item in &view.pending_interactions {
                // A reply can be accepted before the native snapshot drops
                // its question. Never offer that question a second time.
                let answer = self.ledger().answer(turn, &item.id)?;
                if matches!(
                    answer.as_ref().map(|(_, state)| state.as_str()),
                    Some("answering" | "answered")
                ) {
                    continue;
                }
                let mut question = interaction_fact(caller, device, &record, session, turn, item);
                if let Some((_, state)) = answer {
                    // An uncertain delivery needs attention, not a second submission.
                    question["state"] = json!(state);
                    question["questions"] = Value::Null;
                    question["recipient"] = json!("human");
                }
                questions.push(question);
            }
            (questions, activity_messages(view))
        } else {
            (Vec::new(), record.message_ids)
        };
        let mut fact = json!({
            "turn_id": turn, "state": record.state, "conversation_ref": conversation_ref(device, conversation),
            "interactions": interactions, "revision": record.revision,
        });
        if !caller.is_remote()
            && !message_ids.is_empty()
            && let Some(session) = self.mcp_session(conversation)
            && let Some(view) = session.projected()
        {
            let ids: BTreeSet<_> = message_ids.iter().collect();
            let mut messages = view
                .messages
                .iter()
                .rev()
                .filter(|message| ids.contains(&message.id));
            if record.state == "failed"
                && let Some(reset) = messages
                    .clone()
                    .filter(|message| message.role == crate::conversation::MessageRole::User)
                    .filter_map(|message| message.turn_usage.as_ref())
                    .flat_map(|usage| &usage.rate_limits)
                    .filter(|limit| limit.used_percent == 100)
                    .filter_map(|limit| limit.resets_at_unix_ms)
                    .max()
            {
                fact["rate_limit_reset_unix_ms"] = json!(reset);
            }
            if let Some(settings) = messages.clone().find_map(|message| {
                let requested = session
                    .transcript_projection
                    .requested()
                    .get(&message.id)
                    .or_else(|| self.saved_turn_request(&view.conversation, &message.id));
                crate::conversation::TurnSettings::effective(
                    message.turn_settings.as_ref(),
                    requested,
                )
            }) {
                fact["turn_settings"] = json!({
                    "model":settings.model_selection.as_ref().map(crate::ModelSelection::catalog_id),
                    "model_name":settings.model, "effort":settings.effort, "permission_mode":settings.permission_mode
                });
            }
            if let Some(message) =
                messages.find(|message| message.role == crate::conversation::MessageRole::Assistant)
            {
                fact["latest_assistant_message"] = message_fact(device, conversation, message);
            }
        }
        let messages: Vec<_> = message_ids
            .into_iter()
            .map(|message| {
                reference(
                    device,
                    Object::Message {
                        conversation: conversation.into(),
                        message,
                    },
                )
            })
            .collect();
        fact["message_refs"] = json!(messages);
        if record.state == "failed" && !caller.is_remote() {
            self.describe_resume(&mut fact, device, conversation, turn)?;
            self.ledger().describe_failure(turn, &mut fact)?;
        }
        if record.state == "queued"
            && let Some((position, paused)) = self
                .mcp_session(conversation)
                .and_then(|session| session.send_queue.mcp_position(turn))
        {
            fact["position"] = json!(position);
            fact["queue_paused"] = json!(paused);
        }
        Ok(fact)
    }
}

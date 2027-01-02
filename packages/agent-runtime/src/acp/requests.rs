use super::*;

impl Client {
    pub(super) fn request<T: serde::de::DeserializeOwned>(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<crate::creation::Retained<T>> {
        observe_request(method, || self.request_response(method, params))
    }

    fn request_response<T: serde::de::DeserializeOwned>(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<crate::creation::Retained<T>> {
        let deadline = Instant::now() + request_timeout(method);
        let id = self
            .rpc
            .begin_until(method, params, deadline)
            .inspect_err(|_| self.fail())?;
        loop {
            let record = self
                .rpc
                .receive(method, deadline)
                .inspect_err(|_| self.fail())?;
            if record["jsonrpc"] != "2.0" {
                self.fail();
                return Err(Error::new("ACP 返回的 JSON-RPC 版本无效"));
            }
            if record.get("method").is_none() && record["id"].as_u64() == Some(id) {
                if let Some(error) = record.get("error") {
                    let error = match rpc_error(error) {
                        Ok(error) => error,
                        Err(error) => {
                            self.fail();
                            error
                        }
                    };
                    return Err(error);
                }
                let outcome = record.try_map(|mut record| {
                    record
                        .get_mut("result")
                        .filter(|value| value.is_object())
                        .map(Value::take)
                        .ok_or_else(|| Error::new("ACP 响应缺少对象结果"))
                        .and_then(|value| {
                            serde_json::from_value(value).map_err(|error| {
                                Error::new(format!("ACP {method} 响应无效：{error}"))
                            })
                        })
                });
                if outcome.is_err() {
                    self.fail();
                }
                return outcome;
            }
            if let Err(error) = self.handle(record) {
                self.fail();
                return Err(error);
            }
        }
    }

    pub(super) fn handle(&mut self, record: crate::creation::Retained<Value>) -> Result<()> {
        if record["method"] == "session/update" && self.establishing {
            let (value, ownership) = record.into_parts();
            self.initial_updates.push(value).map_err(|error| {
                Error::with_code(
                    format!("ACP initial update buffer full: {error}"),
                    "transport",
                )
            })?;
            self._initial_update_data.push_back(ownership);
            return Ok(());
        }
        let projects_content = record["method"] == "session/update"
            && record["params"]["sessionId"].as_str() == self.native_id.as_deref()
            && self.native_id.is_some();
        let prompt_error = record["id"].as_u64().is_some_and(|id| {
            Some(id) == self.prompt_id || self.steering.as_ref().is_some_and(|s| s.request == id)
        }) && record.get("error").is_some();
        let request_id = record.get("id").cloned();
        let (value, ownership) = record.into_parts();
        let result = self.handle_value(value);
        if (projects_content || prompt_error) && self.snapshot.is_some() {
            self._snapshot_data
                .push(crate::creation::Retained::from_parts((), ownership));
        } else if let Some(rpc_id) = request_id {
            let key = self
                .permissions
                .iter()
                .find(|(_, entry)| entry.rpc_id == rpc_id)
                .map(|(id, _)| id.clone())
                .or_else(|| {
                    self.elicitations
                        .iter()
                        .find(|(_, entry)| entry.rpc_id == rpc_id)
                        .map(|(id, _)| id.clone())
                });
            if let Some(key) = key {
                self._interaction_data
                    .insert(key, crate::creation::Retained::from_parts((), ownership));
            }
        }
        self._interaction_data.retain(|id, _| {
            self.permissions.contains_key(id)
                || self.elicitations.contains_key(id)
                || self.snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot
                        .pending_interactions
                        .iter()
                        .any(|entry| entry.id == *id)
                })
        });
        result
    }

    fn handle_value(&mut self, record: Value) -> Result<()> {
        if record["jsonrpc"] != "2.0" {
            return Err(Error::new("ACP 返回的 JSON-RPC 版本无效"));
        }
        if let Some(method) = record["method"].as_str() {
            let params = &record["params"];
            if method == "session/update" {
                if params["sessionId"].as_str() == self.native_id.as_deref()
                    && self.native_id.is_some()
                {
                    self.update(&params["update"])?;
                    PromptConfirmation::update(&mut self.prompt_confirmation, &params["update"]);
                }
            } else if method == "session/request_permission" {
                let id = record
                    .get("id")
                    .ok_or_else(|| Error::new("ACP 权限请求缺少身份"))?;
                self.ensure_agent_request_id_available(id)?;
                if !self.turn_running()
                    || self
                        .snapshot
                        .as_ref()
                        .is_some_and(|snapshot| snapshot.run_state == RunState::Stopping)
                    || params["sessionId"].as_str() != self.native_id.as_deref()
                {
                    self.rpc
                        .respond(id, &json!({"outcome":{"outcome":"cancelled"}}))?;
                } else {
                    self.permission(id, params)?;
                }
            } else if method == "elicitation/create" {
                let id = record
                    .get("id")
                    .ok_or_else(|| Error::new("ACP 提问缺少身份"))?;
                self.elicitation(id, params)?;
            } else if method == "$/cancel_request" {
                let expired: Vec<_> = self
                    .permissions
                    .iter()
                    .filter(|(_, permission)| permission.rpc_id == params["requestId"])
                    .map(|(id, _)| id.clone())
                    .chain(
                        self.elicitations
                            .iter()
                            .filter(|(_, elicitation)| elicitation.rpc_id == params["requestId"])
                            .map(|(id, _)| id.clone()),
                    )
                    .collect();
                for id in expired {
                    self.reply(&id, RuntimeInteractionReply::Cancel)?;
                }
            } else if let Some(id) = record.get("id") {
                self.rpc.reject(id, "Unsupported client capability")?;
            }
            return Ok(());
        }
        if self
            .steering
            .as_ref()
            .is_some_and(|s| Some(s.request) == record["id"].as_u64())
        {
            return self.settle_steering(&record);
        }
        if self.prompt_id.is_some() && self.prompt_id == record["id"].as_u64() {
            self.prompt_id = None;
            let limit = record
                .get("error")
                .and_then(|error| self.config.adapter.rate_limit(error));
            let end = PromptConfirmation::settle(
                &mut self.prompt_confirmation,
                &record,
                "ACP Agent",
                limit.as_ref().and_then(|v| v.resets_at_unix_ms),
            )?;
            if let Some(id) = &end.rejected_message_id {
                self.withdraw_input(id);
            }
            self.cancel_permissions()?;
            if end.rejected_message_id.is_none()
                && let Some(limit) = limit
            {
                self.record_rate_limit(limit);
            }
            if let Some((failure, detail)) = &end.failure {
                self.failure(*failure, detail.clone());
            } else if let Some(detail) = &end.notice {
                self.notice(detail);
            }
            // A mid-turn prompt has its own acknowledgement, sometimes
            // immediately after the original RPC. Never infer success from
            // the foreground result or resubmit input on a missing reply.
            if let Some(pending) = &mut self.steering {
                pending.original = Some((Instant::now() + CONTROL_TIMEOUT, end));
            } else {
                let state = end.finish(self.snapshot.as_mut());
                self.finish(state);
            }
        }
        Ok(())
    }

    pub(super) fn cancel_permissions(&mut self) -> Result<()> {
        for permission in std::mem::take(&mut self.permissions).into_values() {
            self.rpc.respond(
                &permission.rpc_id,
                &json!({"outcome":{"outcome":"cancelled"}}),
            )?;
        }
        for elicitation in std::mem::take(&mut self.elicitations).into_values() {
            self.rpc
                .respond(&elicitation.rpc_id, &json!({"action":"cancel"}))?;
        }
        if let Some(snapshot) = &mut self.snapshot {
            snapshot.pending_interactions.clear();
            snapshot.revision += 1;
        }
        Ok(())
    }

    fn interaction_capacity_full(&self) -> bool {
        self.permissions.len() + self.elicitations.len() >= 32
    }

    fn ensure_agent_request_id_available(&self, rpc_id: &Value) -> Result<()> {
        if self
            .permissions
            .values()
            .any(|pending| pending.rpc_id == *rpc_id)
            || self
                .elicitations
                .values()
                .any(|pending| pending.rpc_id == *rpc_id)
        {
            return Err(Error::new("ACP Agent 请求身份重复"));
        }
        Ok(())
    }

    pub(super) fn elicitation(&mut self, rpc_id: &Value, params: &Value) -> Result<()> {
        self.ensure_agent_request_id_available(rpc_id)?;
        if self.interaction_capacity_full() {
            self.notice("待处理的 ACP 提问过多，已取消新的提问。");
            return self.rpc.respond(rpc_id, &json!({"action":"cancel"}));
        }
        let parsed = serde_json::from_value::<wire::CreateElicitationRequest>(params.clone());
        let valid_scope = parsed.as_ref().is_ok_and(|request| match request.scope() {
            wire::ElicitationScope::Session(scope) => {
                self.native_id.as_deref() == Some(scope.session_id.0.as_ref())
                    && self
                        .snapshot
                        .as_ref()
                        .is_some_and(|snapshot| snapshot.run_state != RunState::Stopping)
            }
            _ => false,
        });
        if !valid_scope {
            return self
                .rpc
                .reject(rpc_id, "Unsupported or inactive elicitation scope");
        }
        let questions = match crate::elicitation::questions(params) {
            Ok(questions) => questions,
            Err(error) => return self.rpc.reject(rpc_id, &error.to_string()),
        };
        let id = self.next_id("elicitation");
        self.elicitations.insert(
            id.clone(),
            Elicitation {
                rpc_id: rpc_id.clone(),
                params: params.clone(),
            },
        );
        let snapshot = self
            .snapshot
            .as_mut()
            .expect("validated elicitation session");
        snapshot.pending_interactions.push(RuntimeInteraction {
            source: None,
            tool_id: None,
            id,
            kind: InteractionKind::UserInput { questions },
        });
        snapshot.revision += 1;
        Ok(())
    }

    pub(super) fn permission(&mut self, rpc_id: &Value, params: &Value) -> Result<()> {
        self.ensure_agent_request_id_available(rpc_id)?;
        if self.interaction_capacity_full() {
            self.notice("待处理的 ACP 权限请求过多，已取消新的请求。");
            return self
                .rpc
                .respond(rpc_id, &json!({"outcome":{"outcome":"cancelled"}}));
        }
        let _: wire::RequestId = serde_json::from_value(rpc_id.clone())
            .map_err(|error| Error::new(format!("ACP 请求身份无效：{error}")))?;
        let params: wire::RequestPermissionRequest = serde_json::from_value(params.clone())
            .map_err(|error| Error::new(format!("ACP 权限请求无效：{error}")))?;
        let mut seen = std::collections::BTreeSet::new();
        let options = params
            .options
            .into_iter()
            .map(project_permission_option)
            // Repeated option ids are ambiguous: keep the first of each.
            .filter(|option| seen.insert(option.id.clone()))
            .collect::<Vec<_>>();
        if options.is_empty() {
            self.notice("ACP 权限请求没有可选项，已取消。");
            return self
                .rpc
                .respond(rpc_id, &json!({"outcome":{"outcome":"cancelled"}}));
        }
        let id = self.next_id("permission");
        self.permissions.insert(
            id.clone(),
            Permission {
                rpc_id: rpc_id.clone(),
                options: options.iter().map(|option| option.id.clone()).collect(),
            },
        );
        let snapshot = self
            .snapshot
            .as_mut()
            .expect("permission belongs to active prompt");
        snapshot.pending_interactions.push(RuntimeInteraction {
            source: None,
            tool_id: None,
            id,
            kind: InteractionKind::Approval {
                mode: Default::default(),
                title: "运行时请求权限".into(),
                detail: params
                    .tool_call
                    .fields
                    .title
                    .unwrap_or_else(|| "请决定是否允许工具操作".into()),
                options,
            },
        });
        snapshot.revision += 1;
        Ok(())
    }
}

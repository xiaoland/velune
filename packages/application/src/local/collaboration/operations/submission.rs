use super::*;

impl CoreRuntime {
    pub(crate) fn submit_mcp(&mut self, caller: McpCaller, submit: api::Submit, reply: Reply) {
        let home = self.session.key;
        let result = (|| {
            let request = Request::Submit(submit);
            caller.authorize_request(&request)?;
            let device = self.mcp_device()?;
            if request.device()?.is_some_and(|id| id != device) {
                return Err(Error::new(Code::NotFound, "该引用属于其他设备"));
            }
            let Request::Submit(submit) = request else {
                unreachable!()
            };
            self.mcp_submit(&caller, &device, submit)
        })();
        self.focus_key(home);
        self.finish_mcp_dispatch(caller, reply, result);
        self.finish_mcp_controls();
    }

    pub(super) fn finish_mcp_dispatch(
        &mut self,
        caller: McpCaller,
        reply: Reply,
        result: Result<SubmissionDispatch>,
    ) {
        match result {
            Ok(SubmissionDispatch::Reading {
                request,
                device,
                submit,
                keys,
            }) => {
                let interrupted = match &request {
                    SubmissionRead::Models(read) => Some(read.fail(crate::Failure::new(
                        crate::FailureClass::Unavailable,
                        "派工准备已中断",
                    ))),
                    SubmissionRead::History(_) => None,
                };
                let worker = crate::local::owner_events::Background::spawn(
                    "velune-mcp-submission",
                    self.owner_waker(OwnerEvent::Mcp),
                    move || match request {
                        SubmissionRead::History(read) => {
                            SubmissionData::History(Box::new(read.load()))
                        }
                        SubmissionRead::Models(read) => {
                            SubmissionData::Models(Box::new(read.load()))
                        }
                    },
                );
                match worker {
                    Ok(worker) => self.collaboration.submission_reads.push(McpSubmissionRead {
                        worker,
                        interrupted,
                        caller,
                        reply,
                        device,
                        submit,
                        keys,
                    }),
                    Err(error) => {
                        if let Some(loaded) = interrupted {
                            let _ = self.finish_observed_catalog(loaded);
                        }
                        let error = Error::new(Code::Unavailable, format!("派工准备失败：{error}"));
                        let _ = reply.send(self.settle_mcp_receipt(
                            &caller.principal,
                            &keys,
                            Err(error),
                        ));
                    }
                }
            }
            Ok(SubmissionDispatch::Pending {
                ticket,
                submission,
                keys,
            }) => {
                self.collaboration.controls.insert(
                    ticket,
                    Control::Submit {
                        submission,
                        principal: caller.principal,
                        keys,
                        reply,
                    },
                );
            }
            Ok(SubmissionDispatch::Settled(result)) => {
                let _ = reply.send(result);
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    fn mcp_submit(
        &mut self,
        caller: &McpCaller,
        device: &str,
        mut submit: api::Submit,
    ) -> Result<SubmissionDispatch> {
        match &mut submit.target {
            api::Target::New { runtime_ref, .. } => {
                caller.device_scope()?;
                if !matches!(target_on(device, runtime_ref)?, Object::Runtime(_)) {
                    return Err(invalid("新会话需要 runtime_ref"));
                }
                *runtime_ref = runtime_ref.parse::<Reference>()?.to_string();
            }
            api::Target::Existing { conversation_ref } => {
                let parsed = self.mcp_read_ref(caller, device, conversation_ref, Action::Send)?;
                match &parsed {
                    Reference::Device {
                        object: Object::Conversation(id),
                        ..
                    } => {
                        caller.authorize(id, Action::Send)?;
                        if caller
                            .local_session()
                            .is_some_and(|local| &local.conversation_id == id)
                        {
                            return Err(invalid("不能向当前调用会话发起另一轮"));
                        }
                    }
                    _ => return Err(invalid("续发需要 conversation_ref")),
                }
                *conversation_ref = parsed.to_string();
            }
        }
        if matches!(caller.scope, Scope::Sessions(_)) && submit.options.is_some() {
            return Err(unauthorized());
        }
        let key = submit.idempotency_key.take();
        let token = submit.submission_token.take();
        let fingerprint = digest(&Request::Submit(submit.clone()))?;
        let target = submit.target.reference().to_owned();
        let keys = receipt_keys(key.as_deref(), token.as_deref())?;
        if let Admission::Prior(prior) =
            self.admit_mcp_receipt(caller, &target, &keys, token.as_deref(), &fingerprint)?
        {
            return Ok(SubmissionDispatch::Settled(prior));
        }
        // A cold native catalog can require starting a CLI. Admit the request
        // before probing and keep the owner available while the agent answers.
        if let api::Target::New { runtime_ref, .. } = &submit.target
            && let Some(named) = submit.options.as_ref().and_then(|o| o.model.as_deref())
        {
            let Object::Runtime(id) = target_on(device, runtime_ref)? else {
                unreachable!("authorized runtime")
            };
            let selection = match self.prepare_runtime_catalog(&id, None, None, None) {
                Ok(model_selection::RuntimeCatalog::Load(read))
                    if self.collaboration.submission_reads.len() < 8 =>
                {
                    return Ok(SubmissionDispatch::Reading {
                        request: SubmissionRead::Models(read),
                        device: device.into(),
                        submit,
                        keys,
                    });
                }
                Ok(model_selection::RuntimeCatalog::Load(read)) => {
                    let _ = self.finish_observed_catalog(read.fail(crate::Failure::new(
                        crate::FailureClass::Unavailable,
                        "派工准备队列已满",
                    )));
                    Err(busy())
                }
                Ok(model_selection::RuntimeCatalog::Ready(models)) => {
                    let (models, _retention) = models.into_parts();
                    self.match_mcp_model(&id, named, &models)
                }
                Err(error) => Err(failure(error)),
            };
            return Ok(match selection {
                Ok(model) => self.dispatch_mcp_turn(caller, device, submit, keys, Some(model)),
                Err(error) => SubmissionDispatch::Settled(self.settle_mcp_receipt(
                    &caller.principal,
                    &keys,
                    Err(error),
                )),
            });
        }
        if let api::Target::Existing { conversation_ref } = &submit.target {
            let Object::Conversation(id) = target_on(device, conversation_ref)? else {
                unreachable!("authorized conversation target");
            };
            if !self.focus_existing(&id) {
                let prepared = (|| {
                    let runtime_id = self
                        .conversation_links
                        .iter()
                        .find(|link| link.id == id)
                        .and_then(|link| link.segments.first())
                        .map(|segment| segment.runtime_instance_id.clone())
                        .or_else(|| {
                            self.runtime_instances
                                .iter()
                                .filter(|runtime| {
                                    id.strip_prefix(&runtime.id)
                                        .is_some_and(|tail| tail.starts_with(':'))
                                })
                                .max_by_key(|runtime| runtime.id.len())
                                .map(|runtime| runtime.id.clone())
                        })
                        .ok_or_else(missing)?;
                    self.focus_conversation(&id);
                    self.prepare_submission_history(&runtime_id, &id)
                        .map_err(failure)
                })();
                match prepared {
                    Ok(conversation_history::ConversationRead::Present) => {}
                    Ok(conversation_history::ConversationRead::Load(request))
                        if self.collaboration.submission_reads.len() < 8 =>
                    {
                        return Ok(SubmissionDispatch::Reading {
                            request: SubmissionRead::History(request),
                            device: device.into(),
                            submit,
                            keys,
                        });
                    }
                    other => {
                        let error = other.err().unwrap_or_else(busy);
                        return Ok(SubmissionDispatch::Settled(self.settle_mcp_receipt(
                            &caller.principal,
                            &keys,
                            Err(error),
                        )));
                    }
                }
            }
        }
        Ok(self.dispatch_mcp_turn(caller, device, submit, keys, None))
    }

    pub(super) fn dispatch_mcp_turn(
        &mut self,
        caller: &McpCaller,
        device: &str,
        submit: api::Submit,
        keys: Vec<String>,
        model: Option<crate::ModelSelection>,
    ) -> SubmissionDispatch {
        let result = match self.mcp_send(caller, device, submit, model) {
            Ok((submission, Some(ticket))) => {
                return SubmissionDispatch::Pending {
                    ticket,
                    submission,
                    keys,
                };
            }
            Ok((submission, None)) => Ok(submission.accepted),
            Err(error) => Err(error),
        };
        SubmissionDispatch::Settled(self.settle_mcp_receipt(&caller.principal, &keys, result))
    }

    pub(super) fn admit_mcp_receipt(
        &mut self,
        caller: &McpCaller,
        target: &str,
        keys: &[String],
        token: Option<&str>,
        fingerprint: &[u8],
    ) -> Result<Admission> {
        if keys.is_empty() {
            return Ok(Admission::New);
        }
        self.collaboration.ledger.as_mut().expect("opened").admit(
            &caller.principal,
            keys,
            fingerprint,
            token.map(|token| (token, target)),
        )
    }

    pub(super) fn mcp_idempotent(
        &mut self,
        caller: &McpCaller,
        target: &str,
        key: Option<String>,
        token: Option<String>,
        fingerprint: &[u8],
        effect: impl FnOnce(&mut Self) -> Result,
    ) -> Result {
        let keys = receipt_keys(key.as_deref(), token.as_deref())?;
        if let Admission::Prior(prior) =
            self.admit_mcp_receipt(caller, target, &keys, token.as_deref(), fingerprint)?
        {
            return prior;
        }
        let result = effect(self);
        self.settle_mcp_receipt(&caller.principal, &keys, result)
    }

    pub(super) fn settle_mcp_receipt(
        &mut self,
        principal: &str,
        keys: &[String],
        result: Result,
    ) -> Result {
        if !keys.is_empty() {
            self.collaboration
                .ledger
                .as_mut()
                .expect("opened")
                .settle(principal, keys, &result)
                .map_err(|_| ledger::unknown())?;
        }
        result
    }
}

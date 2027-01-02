use super::*;
use velune_application_api::{ApplicationReply, ExecutionContext, Revision};

impl VeluneRemoteEndpoint {
    pub(super) fn application(
        &self,
        controller: Arc<Controller>,
        view_id: String,
        transcripts: Arc<VeluneTranscriptCache>,
    ) -> Result<Arc<VeluneApplication>, BindingError> {
        validate_client_view_id(&view_id)?;
        let info = controller.connection_info()?;
        let remote = Arc::new(RemoteApplication {
            owner: self.owner.clone(),
            controller,
            view: ClientViewId(view_id),
            transcripts,
            state: Mutex::new(RemoteState {
                descriptor: info.descriptor,
                expected: None,
                observed: None,
                user_epoch: 0,
                connection_epoch: info.epoch,
                closed: false,
            }),
        });
        let initial = remote.request_reply(Command::ReadComposerOwner)?;
        remote.state()?.expected = Some(initial.revision);
        Ok(remote_proxy(remote))
    }
}
fn remote_proxy(remote: Arc<RemoteApplication>) -> Arc<VeluneApplication> {
    let diagnostics = diagnostics::Diagnostics::with_telemetry(remote.owner.telemetry.clone());
    let client_view = remote.view.clone();
    VeluneApplication::owning_handle(Backend::Remote(remote), client_view, diagnostics)
}

pub(crate) struct RemoteApplication {
    owner: Arc<ServiceOwner>,
    view: ClientViewId,
    transcripts: Arc<VeluneTranscriptCache>,
    controller: Arc<Controller>,
    state: Mutex<RemoteState>,
}
struct RemoteState {
    descriptor: EndpointDescriptor,
    expected: Option<Revision>,
    observed: Option<Revision>,
    user_epoch: u64,
    connection_epoch: u64,
    closed: bool,
}
struct RequestContext {
    execution: ExecutionContext,
    user_epoch: u64,
    connection_epoch: u64,
    incarnation: String,
}
impl RemoteApplication {
    pub(crate) fn with_client_view(&self, view_id: String) -> Result<Arc<Self>, BindingError> {
        self.context()?;
        let state = self.state()?;
        Ok(Arc::new(Self {
            owner: self.owner.clone(),
            controller: self.controller.clone(),
            view: ClientViewId(view_id),
            transcripts: VeluneTranscriptCache::new(),
            state: Mutex::new(RemoteState {
                descriptor: state.descriptor.clone(),
                expected: state.expected,
                observed: state.observed,
                user_epoch: state.user_epoch,
                connection_epoch: state.connection_epoch,
                closed: false,
            }),
        }))
    }
    fn state(&self) -> Result<MutexGuard<'_, RemoteState>, BindingError> {
        self.state.lock().map_err(|_| BindingError::unavailable())
    }
    fn context(&self) -> Result<RequestContext, BindingError> {
        let info = self.controller.connection_info()?;
        let mut state = self.state()?;
        if state.closed {
            return Err(BindingError::closed());
        }
        if state.descriptor.incarnation != info.descriptor.incarnation {
            state.expected = None;
            state.observed = None;
            state.user_epoch = state.user_epoch.wrapping_add(1);
        }
        state.descriptor = info.descriptor;
        state.connection_epoch = info.epoch;
        Ok(RequestContext {
            execution: ExecutionContext {
                expected_revision: state.expected,
            },
            user_epoch: state.user_epoch,
            connection_epoch: info.epoch,
            incarnation: state.descriptor.incarnation.clone(),
        })
    }
    fn observe(
        &self,
        context: &RequestContext,
        revision: Revision,
        mutation: bool,
    ) -> Result<(), BindingError> {
        let current_epoch = self
            .controller
            .connection_info()
            .ok()
            .map(|info| info.epoch);
        let mut state = self.state()?;
        if !state.closed
            && current_epoch == Some(context.connection_epoch)
            && state.connection_epoch == context.connection_epoch
        {
            if state.observed.is_none_or(|current| revision.0 > current.0) {
                state.observed = Some(revision);
            }
            if mutation
                && state.user_epoch == context.user_epoch
                && state.expected.is_none_or(|current| revision.0 > current.0)
            {
                state.expected = Some(revision);
            }
        }
        Ok(())
    }
    pub(crate) fn request(&self, command: Command) -> Result<Response, BindingError> {
        self.request_reply(command).map(|mut reply| {
            if let Some(host_clock) = reply.host_clock_unix_ms {
                super::cache_clock::translate(&mut reply.response, host_clock);
            }
            reply.response
        })
    }
    fn request_reply(&self, command: Command) -> Result<ApplicationReply, BindingError> {
        let context = self.context()?;
        if !transcript::tracks(&command) {
            let is_catalog = matches!(
                command,
                Command::ReadResourceCatalog | Command::ReadRuntimeModels { .. }
            );
            let reply = self.request_at(&context, command)?;
            if is_catalog {
                self.check_catalog_connection(&context)?;
            }
            return Ok(reply);
        }
        let retry = matches!(
            command,
            Command::AwaitChanges { .. } | Command::ReadSnapshotUpdate { .. }
        )
        .then(|| command.clone());
        if let Some(reply) = self.request_with_transcript(&context, command, false)? {
            return Ok(reply);
        }
        if let Some(command) = retry
            && let Some(reply) = self.request_with_transcript(&context, command, true)?
        {
            return Ok(reply);
        }
        Err(BindingError::unavailable())
    }

    fn check_catalog_connection(&self, context: &RequestContext) -> Result<(), BindingError> {
        if self.controller.connection_info()?.epoch != context.connection_epoch
            || self.state()?.closed
        {
            return Err(BindingError::unavailable());
        }
        Ok(())
    }

    fn transcript_view(&self, context: &RequestContext) -> transcript::View {
        // The same cursor can refer to unrelated data in a different client
        // view or after a host restart. Scope the base to the actual request.
        transcript::View::Controller {
            local: self.owner.device_id.clone(),
            peer: self.controller.peer_id().to_owned(),
            incarnation: context.incarnation.clone(),
            view: self.view.clone(),
        }
    }

    fn request_with_transcript(
        &self,
        context: &RequestContext,
        mut command: Command,
        force_full: bool,
    ) -> Result<Option<ApplicationReply>, BindingError> {
        let view = self.transcript_view(context);
        let exchange = transcript::Exchange::prepare(
            &*self.transcripts.lock()?,
            &view,
            &mut command,
            force_full,
        );
        let reply = self.request_at(context, command)?;
        let state = self.state()?;
        if state.closed || state.descriptor.incarnation != context.incarnation {
            return Err(BindingError::unavailable());
        }
        Ok(exchange
            .decode(&mut *self.transcripts.lock()?, reply.response)
            .map(|response| ApplicationReply { response, ..reply }))
    }

    fn request_at(
        &self,
        context: &RequestContext,
        command: Command,
    ) -> Result<ApplicationReply, BindingError> {
        let mutation = command.changes_shared_state()
            && !matches!(command, Command::DeployCloudflareSandbox { .. });
        let effect = command.delivery_class() == velune_application_api::DeliveryClass::Effect;
        let controller = self.controller.clone();
        let incarnation = context.incarnation.clone();
        let execution = context.execution.clone();
        let view = self.view.clone();
        let receipt = transcript::Receipt::prepare(&command, || self.transcript_view(context));
        let retained = receipt.as_ref().and_then(|r| r.retained(&self.transcripts));
        let result = self.owner.runtime.run_owned(move || async move {
            controller
                .request_with_retained(Some(&incarnation), view, execution, command, retained)
                .await
        });
        match result {
            Ok(reply) => {
                let provisioning_applied = matches!(
                    &reply.response,
                    Response::RuntimeWorkspaceProvisioned(
                        WorkspaceProvisionOutcome::Provisioned { .. }
                    ) | Response::RemoveRuntimeWorkspace
                        | Response::RefreshRuntimeWorkspace
                        | Response::CloudflareSandboxDeployed(_)
                );
                let advances_editor = provisioning_applied
                    && context
                        .execution
                        .expected_revision
                        .and_then(|base| base.0.checked_add(1))
                        == Some(reply.revision.0);
                self.observe(context, reply.revision, mutation || advances_editor)?;
                if let Some(receipt) = receipt {
                    receipt.record(&self.transcripts, &reply.response);
                }
                Ok(reply)
            }
            Err(error) => match error.failure {
                velune_remote::CallFailure::Business(failure)
                    if failure.code == "runtime_operation_indeterminate" =>
                {
                    Err(BindingError::from(failure).with_request_id(error.request_id))
                }
                velune_remote::CallFailure::Business(failure) => {
                    if let Some(revision) = failure.current_revision {
                        self.observe(context, revision, false)?;
                    }
                    Err(failure.into())
                }
                velune_remote::CallFailure::Transport(failure) => {
                    Err(request_transport_failure(failure, error.request_id, effect))
                }
                velune_remote::CallFailure::ResultUnavailable => {
                    let mut failure = Failure::new(
                        FailureClass::OutcomeUnknown,
                        "请求结果已不可用；不得自动重发",
                    )
                    .with_code("result_unavailable");
                    failure.phase = "remote_request".into();
                    Err(BindingError::from(failure).with_request_id(error.request_id))
                }
            },
        }
    }
    pub(super) fn configuration_editor(&self) -> Result<ConfigurationEditor, BindingError> {
        let editor = self.with_client_view(self.view.0.clone())?;
        let context = editor.context()?;
        let reply = editor.request_at(&context, Command::ReadConfiguration)?;
        let Response::ReadConfiguration(configuration) = reply.response else {
            return Err(BindingError::unavailable());
        };
        editor.state()?.expected = Some(reply.revision);
        Ok(ConfigurationEditor {
            configuration,
            application: remote_proxy(editor),
        })
    }
    pub(super) fn connection_status(&self) -> Result<ConnectionStatus, BindingError> {
        Ok(self.controller.connection_status()?)
    }

    pub(crate) fn close(&self) -> Result<(), BindingError> {
        self.state()?.closed = true;
        Ok(())
    }
}
impl VeluneApplication {
    pub(super) fn remote_backend(&self) -> Result<Arc<RemoteApplication>, BindingError> {
        let state = self.lock()?;
        match state.as_ref().ok_or_else(BindingError::closed)? {
            Backend::Remote(remote) => Ok(remote.clone()),
            #[cfg(feature = "local-runtime")]
            Backend::Local(_) => Err(BindingError::unsupported("此操作需要远控连接")),
        }
    }
}

#[cfg(test)]
#[path = "application_tests.rs"]
mod application_tests;

fn request_transport_failure(
    failure: velune_remote::RemoteError,
    request_id: Option<velune_remote::RequestId>,
    effect: bool,
) -> BindingError {
    let mut error =
        remote_failure(failure, effect && request_id.is_some()).with_request_id(request_id);
    if !effect && failure == velune_remote::RemoteError::Timeout {
        let message = "读取远程数据超时，请检查两台设备的网络连接后重试。";
        let BindingError::Diagnostic {
            detail,
            user_facing,
            ..
        } = &mut error;
        *detail = message.into();
        user_facing.explanation = LocalizedText::plain(message);
    }
    error
}

#[test]
fn timed_out_reads_offer_retry_without_suggesting_a_pending_write() {
    let timeout = velune_remote::RemoteError::Timeout;
    let BindingError::Diagnostic {
        detail,
        user_facing,
        ..
    } = request_transport_failure(timeout, None, false);
    assert_eq!(user_facing.explanation, LocalizedText::plain(&detail));
    assert_eq!(user_facing.recovery, [RecoveryAction::Reconnect]);
    assert!(!detail.contains("仍在执行"));

    let BindingError::Diagnostic { detail, .. } = request_transport_failure(timeout, None, true);
    assert_eq!(detail, timeout.to_string());
}

#[test]
fn request_transport_preserves_phase_and_execution_uncertainty() {
    use velune_remote::RemoteError;
    let id = velune_remote::RequestId {
        incarnation: "incarnation".into(),
        client: "client".into(),
        sequence: 1,
    };
    for error in [
        RemoteError::Closed,
        RemoteError::Unavailable,
        RemoteError::Timeout,
        RemoteError::ServerRestarted,
    ] {
        for (request_id, effect) in [
            (None, false),
            (None, true),
            (Some(id.clone()), false),
            (Some(id.clone()), true),
        ] {
            let expected = if effect && request_id.is_some() {
                velune_application_api::FailureClass::OutcomeUnknown
            } else if error == RemoteError::Closed {
                velune_application_api::FailureClass::Closed
            } else {
                velune_application_api::FailureClass::Unavailable
            };
            assert!(
                matches!(
                    request_transport_failure(error, request_id.clone(), effect),
                    BindingError::Diagnostic { code, phase, request_id: actual, failure_class, .. }
                    if code == error.code() && phase == "remote"
                        && actual.as_deref() == request_id.as_ref() && failure_class == expected
                ),
                "{error:?}, effect={effect}, request_id={request_id:?}"
            );
        }
    }
}

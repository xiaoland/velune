//! Typed foreign-language entry point for the shared application unit.
//!
//! Local objects retain one execution owner; remote objects retain only their
//! connection. Closing a controller never ends the execution owner or its work.
#[cfg(all(target_os = "android", feature = "remote"))]
mod android;
mod diagnostics;
mod telemetry;
pub use telemetry::*;
#[cfg(feature = "remote")]
mod remote;
#[cfg(feature = "remote")]
mod remote_state;
#[cfg(feature = "remote")]
pub use remote_state::*;
#[cfg(feature = "remote-diagnostics")]
mod transport_probe;
#[cfg(feature = "remote-diagnostics")]
mod transport_trace;
#[cfg(feature = "remote")]
pub use remote::*;
#[cfg(feature = "remote-diagnostics")]
pub use transport_probe::*;
#[cfg(feature = "remote-diagnostics")]
pub use transport_trace::*;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
#[cfg(feature = "local-runtime")]
use velune_application::{ApplicationService, Error, Options};
use velune_application_api::conversation::{EditPlacement, RuntimeInteractionReply};
use velune_application_api::*;

uniffi::setup_scaffolding!();

/// A local submission's cancellation signal; setting it never waits for the
/// application owner or a network response. It is not a claim of retraction.
#[derive(uniffi::Object)]
pub struct VeluneSendCancellation {
    cancelled: Arc<AtomicBool>,
}

#[uniffi::export]
impl VeluneSendCancellation {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            cancelled: Arc::new(AtomicBool::new(false)),
        })
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }
}

/// A local transcript invalidation hint. An absent ID asks the client to
/// refresh all observed conversations using the ordinary snapshot reader.
#[derive(uniffi::Record)]
pub struct NativeUserMessageWake {
    pub conversation_id: Option<String>,
}

#[derive(uniffi::Object)]
pub struct VeluneNativeUserMessageEvents {
    #[cfg(feature = "local-runtime")]
    events: velune_application::NativeUserMessageEvents,
}

#[uniffi::export]
impl VeluneNativeUserMessageEvents {
    /// An absent wake means the local application owner closed.
    pub async fn next(&self) -> Option<NativeUserMessageWake> {
        #[cfg(feature = "local-runtime")]
        {
            Some(NativeUserMessageWake {
                conversation_id: self.events.next().await?.conversation_id,
            })
        }
        #[cfg(not(feature = "local-runtime"))]
        None
    }
}

macro_rules! request {
    ($owner:ident, $name:literal, $variant:ident $( { $($field:ident),* } )?) => {
        match $owner.request(concat!("bindings.", $name), Command::$variant $( { $($field),* } )?)? {
            Response::$variant(value) => Ok(value),
            _ => Err(BindingError::Contract { detail: "应用返回了不匹配的具名结果".into() }),
        }
    };
    ($owner:ident, $name:literal, $variant:ident $( { $($field:ident),* } )?; unit) => {
        match $owner.request(concat!("bindings.", $name), Command::$variant $( { $($field),* } )?)? {
            Response::$variant => Ok(()),
            _ => Err(BindingError::Contract { detail: "应用返回了不匹配的具名结果".into() }),
        }
    };
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum BindingFailureKind {
    Invalid,
    Unsupported,
    Io,
    Contract,
    History,
    Closed,
    Unavailable,
    ProviderImport,
    RuntimeManagement,
    Conflict,
    Unauthorized,
    Connection,
    OutcomeUnknown,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum BindingError {
    #[error("{detail}（诊断编号：{operation_id}）")]
    Diagnostic {
        kind: BindingFailureKind,
        detail: String,
        code: String,
        phase: String,
        operation_id: String,
    },
    #[error("{detail}")]
    Invalid { detail: String },
    #[error("{detail}")]
    Unsupported { detail: String },
    #[error("{detail}")]
    Io { detail: String },
    #[error("{detail}")]
    Contract { detail: String },
    #[cfg(feature = "remote")]
    #[error("{detail}")]
    RemoteRequest {
        kind: BindingFailureKind,
        detail: String,
        code: String,
        request_id: Option<Box<velune_remote::RequestId>>,
        operation_id: String,
    },
    #[error("application has been closed")]
    Closed,
    #[error("application state is unavailable")]
    Unavailable,
}

#[cfg(feature = "local-runtime")]
impl From<Error> for BindingError {
    fn from(error: Error) -> Self {
        Failure::from(error).into()
    }
}

impl From<Failure> for BindingError {
    fn from(error: Failure) -> Self {
        Self::Diagnostic {
            kind: failure_kind(error.kind),
            detail: error.message,
            code: error.code,
            phase: error.phase,
            operation_id: String::new(),
        }
    }
}

fn failure_kind(kind: velune_application_api::FailureKind) -> BindingFailureKind {
    use velune_application_api::FailureKind;
    match kind {
        FailureKind::Invalid | FailureKind::StaleInteraction | FailureKind::OutstandingWork => {
            BindingFailureKind::Invalid
        }
        FailureKind::Unsupported => BindingFailureKind::Unsupported,
        FailureKind::Conflict => BindingFailureKind::Conflict,
        FailureKind::Unavailable | FailureKind::Internal => BindingFailureKind::Unavailable,
        FailureKind::History => BindingFailureKind::History,
        FailureKind::ProviderImport => BindingFailureKind::ProviderImport,
        FailureKind::RuntimeManagement => BindingFailureKind::RuntimeManagement,
        FailureKind::Io => BindingFailureKind::Io,
        FailureKind::Contract => BindingFailureKind::Contract,
        FailureKind::Closed => BindingFailureKind::Closed,
    }
}

/// What a new provider starts from: each subscription, then an API provider.
/// Present them before the provider exists, with each template's disclosure.
#[uniffi::export]
pub fn provider_templates() -> Result<Vec<ProviderTemplate>, BindingError> {
    Ok(velune_application_api::provider_templates())
}

#[cfg(feature = "local-runtime")]
#[uniffi::export]
pub fn default_codex_client_version() -> String {
    velune_application::default_codex_client_version().to_owned()
}

#[uniffi::export]
pub fn acp_session_model(options: Vec<AcpConfigOption>) -> Option<ModelSelection> {
    velune_application_api::acp_session_model(options)
}

#[uniffi::export]
pub fn is_acp_auto_compaction_option(option: AcpConfigOption) -> bool {
    option.is_auto_compaction()
}

#[uniffi::export]
pub fn can_bind_acp_auto_compaction_option(option: AcpConfigOption) -> bool {
    option.can_bind_auto_compaction()
}

#[uniffi::export]
pub fn acp_auto_compaction_accepts(option: AcpConfigOption, value: AcpConfigValue) -> bool {
    option.can_bind_auto_compaction() && option.accepts(&value)
}

#[uniffi::export]
pub fn runtime_new_conversation_choice(
    runtime: RuntimeInstance,
) -> Result<NewConversationChoice, BindingError> {
    velune_application_api::runtime_new_conversation_choice(runtime).map_err(Into::into)
}

#[uniffi::export]
pub fn runtime_with_new_conversation_choice(
    runtime: RuntimeInstance,
    choice: NewConversationChoice,
) -> Result<RuntimeInstance, BindingError> {
    velune_application_api::runtime_with_new_conversation_choice(runtime, choice)
        .map_err(Into::into)
}

#[uniffi::export]
pub fn runtime_model_auto_compactions(
    runtime: RuntimeInstance,
) -> Result<Vec<ModelAutoCompaction>, BindingError> {
    runtime.model_auto_compactions().map_err(Into::into)
}

#[uniffi::export]
pub fn runtime_start_choice(
    runtime: RuntimeInstance,
    last: Option<RuntimeComposerChoices>,
) -> Result<TurnChoice, BindingError> {
    velune_application_api::runtime_start_choice(runtime, last).map_err(Into::into)
}

/// Presentation metadata for a validated subscription composition. API providers return None.
#[uniffi::export]
pub fn provider_subscription_template(
    execution_backend: ExecutionBackend,
    request_profile: RequestProfile,
    authentication_source: ProviderAuthenticationSource,
    quota_source: ProviderQuotaSource,
) -> Option<ProviderTemplate> {
    velune_application_api::provider_subscription_template(
        &execution_backend,
        request_profile,
        authentication_source,
        quota_source,
    )
}

/// Quota choices depend on execution/authentication, never the creation template.
#[uniffi::export]
pub fn provider_quota_sources(
    execution_backend: ExecutionBackend,
    authentication_source: ProviderAuthenticationSource,
) -> Vec<ProviderQuotaSource> {
    velune_application_api::provider_quota_sources(execution_backend, authentication_source)
}

/// The official API service an address belongs to, whose account balance or
/// key limit the `apiAccount` quota source reads; None for any other address.
#[uniffi::export]
pub fn api_account_service_name(endpoint: String) -> Option<String> {
    velune_application_api::api_account_service(&endpoint).map(|service| service.name().into())
}

/// Official account reporting support, independent of the selected model protocol.
#[uniffi::export]
pub fn provider_billing_service(endpoint: String) -> Option<BillingService> {
    velune_application_api::billing_service(&endpoint)
}

#[derive(Clone, uniffi::Record)]
pub struct BindingOptions {
    pub home_directory: String,
    pub resources_directory: String,
}

#[derive(uniffi::Record)]
pub struct BindingQueuedHandoffSummary {
    pub source_runtime_id: String,
    pub conversation_id: String,
    pub target_runtime_id: String,
    pub selection: Option<ModelSelection>,
    pub turn: ComposedTurn,
    pub summary_model: Option<ModelSelection>,
    pub effort: Option<String>,
}

#[derive(uniffi::Record)]
pub struct BindingMessageReference {
    pub runtime_id: String,
    pub conversation_id: String,
    pub message_id: String,
}

#[derive(Clone)]
enum Backend {
    #[cfg(feature = "local-runtime")]
    Local(ApplicationService),
    #[cfg(feature = "remote")]
    Remote(Arc<remote::RemoteApplication>),
}

#[derive(uniffi::Object)]
pub struct VeluneApplication {
    application: Arc<Mutex<Option<Backend>>>,
    client_view: ClientViewId,
    owns_backend: bool,
    trace_carrier: Option<velune_telemetry::TraceCarrier>,
    composer_authority: Option<Arc<VeluneApplication>>,
    diagnostics: diagnostics::Diagnostics,
    #[cfg(all(feature = "local-runtime", feature = "remote"))]
    remote_service: Arc<Mutex<Option<Arc<remote::ServiceOwner>>>>,
}

impl VeluneApplication {
    fn composer_target_identity(
        &self,
        request: ComposerTargetRequest,
    ) -> Result<ComposerTargetIdentity, BindingError> {
        request!(
            self,
            "composer_target_identity",
            ReadComposerTargetIdentity { request }
        )
    }

    fn composer_target_basis(
        &self,
        request: ComposerTargetRequest,
        choices: Option<ComposerTargetChoices>,
    ) -> Result<ComposerTargetBasis, BindingError> {
        request!(
            self,
            "composer_target_basis",
            ReadComposerTargetBasis { request, choices }
        )
    }

    fn lock(&self) -> Result<MutexGuard<'_, Option<Backend>>, BindingError> {
        self.application
            .lock()
            .map_err(|_| BindingError::Unavailable)
    }

    fn request(&self, name: &'static str, command: Command) -> Result<Response, BindingError> {
        self.request_cancellable(name, command, None)
    }

    fn request_cancellable(
        &self,
        name: &'static str,
        mut command: Command,
        cancellation: Option<Arc<AtomicBool>>,
    ) -> Result<Response, BindingError> {
        #[cfg(not(feature = "local-runtime"))]
        let _ = &cancellation;
        #[cfg(any(feature = "local-runtime", feature = "remote"))]
        let backend = match self
            .lock()
            .and_then(|state| state.as_ref().cloned().ok_or(BindingError::Closed))
        {
            Ok(backend) => backend,
            Err(error) => {
                return self
                    .diagnostics
                    .run_context(name, self.trace_carrier.as_ref(), || Err(error));
            }
        };
        if matches!(
            command,
            Command::ManageComposerInputs { .. }
                | Command::ReadComposerTarget { .. }
                | Command::UploadComposerAttachment { .. }
                | Command::ReadComposerAttachment { .. }
        ) && let Some(authority) = &self.composer_authority
        {
            return authority.request(name, command);
        }
        if let Some(authority) = &self.composer_authority
            && let Some(turn) = command.composed_turn_mut()
        {
            for reference in &mut turn.attachments {
                if let Some(id) = reference.strip_prefix("composer:") {
                    let content = authority.read_composer_attachment(id.to_owned())?;
                    *reference = self
                        .upload_attachment(content.attachment.name, content.bytes)?
                        .reference;
                }
            }
        }
        self.diagnostics
            .run_context(name, self.trace_carrier.as_ref(), || {
                #[cfg(any(feature = "local-runtime", feature = "remote"))]
                {
                    match backend {
                        #[cfg(feature = "local-runtime")]
                        Backend::Local(service) => match (self.owns_backend, cancellation) {
                            (true, Some(flag)) => {
                                service.execute_cancellable(self.client_view.clone(), command, flag)
                            }
                            (true, None) => service.execute(self.client_view.clone(), command),
                            (false, Some(flag)) => service.execute_isolated_cancellable(
                                self.client_view.clone(),
                                command,
                                flag,
                            ),
                            (false, None) => {
                                service.execute_isolated(self.client_view.clone(), command)
                            }
                        }
                        .map_err(Into::into),
                        #[cfg(feature = "remote")]
                        Backend::Remote(remote) => remote.request(command),
                    }
                }
                #[cfg(not(any(feature = "local-runtime", feature = "remote")))]
                {
                    let _ = command;
                    Err(BindingError::Unavailable)
                }
            })
    }

    fn close(&self, _stop_work: bool) -> Result<(), BindingError> {
        if !self.owns_backend {
            if self.lock()?.is_some() {
                self.release_view()?;
                *self.lock()? = None;
            }
            return Ok(());
        }
        self.diagnostics.run("bindings.shutdown", || {
            let mut state = self.lock()?;
            if let Some(backend) = state.as_mut() {
                match backend {
                    #[cfg(feature = "local-runtime")]
                    Backend::Local(service) => service.close(_stop_work)?,
                    #[cfg(feature = "remote")]
                    Backend::Remote(remote) => remote.close()?,
                    #[cfg(not(any(feature = "local-runtime", feature = "remote")))]
                    _ => {}
                }
                *state = None;
                #[cfg(all(feature = "local-runtime", feature = "remote"))]
                if let Some(owner) = self
                    .remote_service
                    .lock()
                    .map_err(|_| BindingError::Unavailable)?
                    .take()
                {
                    owner.close()?;
                }
            }
            Ok(())
        })
    }
}

#[cfg(feature = "local-runtime")]
#[uniffi::export]
impl VeluneApplication {
    #[uniffi::constructor]
    pub fn open(options: BindingOptions) -> Result<Arc<Self>, BindingError> {
        if !std::path::Path::new(&options.home_directory).is_absolute() {
            return Err(BindingError::Invalid {
                detail: "应用配置根目录必须是绝对路径".into(),
            });
        }
        let diagnostics =
            diagnostics::Diagnostics::open(std::path::Path::new(&options.home_directory))?;
        Self::open_with_diagnostics(options, diagnostics)
    }

    #[uniffi::constructor]
    pub fn open_with_telemetry(
        options: BindingOptions,
        telemetry: Arc<VeluneTelemetry>,
    ) -> Result<Arc<Self>, BindingError> {
        Self::open_with_diagnostics(
            options,
            diagnostics::Diagnostics::with_telemetry(telemetry.owner.clone()),
        )
    }
}

#[cfg(feature = "local-runtime")]
impl VeluneApplication {
    fn open_with_diagnostics(
        options: BindingOptions,
        diagnostics: diagnostics::Diagnostics,
    ) -> Result<Arc<Self>, BindingError> {
        let application = diagnostics.run("bindings.open", || {
            ApplicationService::open_with_telemetry(
                Options {
                    home_directory: options.home_directory.into(),
                    resources_directory: options.resources_directory.into(),
                },
                diagnostics.telemetry.clone(),
            )
            .map_err(Into::into)
        })?;
        Ok(Arc::new(Self {
            application: Arc::new(Mutex::new(Some(Backend::Local(application)))),
            client_view: ClientViewId("local".into()),
            owns_backend: true,
            trace_carrier: None,
            composer_authority: None,
            diagnostics,
            #[cfg(feature = "remote")]
            remote_service: Arc::new(Mutex::new(None)),
        }))
    }
}

#[uniffi::export]
impl VeluneApplication {
    /// Derive a presentation view from the existing owner or remote connection.
    /// Use a distinct ID per concurrent window. Dropping a wrapper does not release
    /// its view; call release_view when the window closes. Shutdown of a derived
    /// wrapper releases only that view and never shuts down the shared owner.
    pub fn with_client_view(&self, view_id: String) -> Result<Arc<Self>, BindingError> {
        validate_client_view_id(&view_id)?;
        #[cfg(any(feature = "local-runtime", feature = "remote"))]
        {
            let backend = self.lock()?.as_ref().ok_or(BindingError::Closed)?.clone();
            let backend = match backend {
                #[cfg(feature = "local-runtime")]
                Backend::Local(service) => Backend::Local(service),
                #[cfg(feature = "remote")]
                Backend::Remote(remote) => {
                    Backend::Remote(remote.with_client_view(view_id.clone())?)
                }
            };
            Ok(Arc::new(Self {
                application: Arc::new(Mutex::new(Some(backend))),
                client_view: ClientViewId(view_id),
                owns_backend: false,
                trace_carrier: self.trace_carrier.clone(),
                composer_authority: self.composer_authority.clone(),
                diagnostics: self.diagnostics.clone(),
                #[cfg(all(feature = "local-runtime", feature = "remote"))]
                remote_service: self.remote_service.clone(),
            }))
        }
        #[cfg(not(any(feature = "local-runtime", feature = "remote")))]
        {
            drop(self.lock()?);
            Err(BindingError::Closed)
        }
    }

    /// An immutable per-call view. Dropping it does not close the shared application session.
    pub fn with_trace_context(
        &self,
        carrier: Option<velune_telemetry::TraceCarrier>,
    ) -> Result<Arc<Self>, BindingError> {
        if let Some(carrier) = &carrier {
            carrier.validate()?;
        }
        if self.lock()?.is_none() {
            return Err(BindingError::Closed);
        }
        Ok(Arc::new(Self {
            application: self.application.clone(),
            client_view: self.client_view.clone(),
            owns_backend: self.owns_backend,
            diagnostics: self.diagnostics.clone(),
            trace_carrier: carrier,
            composer_authority: self.composer_authority.clone(),
            #[cfg(all(feature = "local-runtime", feature = "remote"))]
            remote_service: self.remote_service.clone(),
        }))
    }
    /// Owner shutdown retains a busy local owner; a remote owner closes its connection.
    /// A derived client view only releases its own presentation state.
    pub fn shutdown(&self) -> Result<(), BindingError> {
        self.close(false)
    }

    /// Local owner shutdown stops work. A remote object only closes its connection;
    /// stopping a remote turn requires its explicit conversation cancellation API.
    /// A derived client view never stops work or shuts down its shared owner.
    pub fn shutdown_stopping_work(&self) -> Result<(), BindingError> {
        self.close(true)
    }

    /// Release only this presentation view; running conversations are retained.
    pub fn release_view(&self) -> Result<(), BindingError> {
        request!(self, "release_view", ReleaseView; unit)
    }

    /// Replace the complete set of conversations currently visible in this view.
    /// The observation keeps their in-memory projections available while the
    /// client remains active; release the view or stop making requests to let
    /// the bounded observation lease expire.
    pub fn set_observed_conversations(
        &self,
        conversations: Vec<ObservedConversation>,
    ) -> Result<(), BindingError> {
        request!(
            self,
            "set_observed_conversations",
            SetObservedConversations { conversations };
            unit
        )
    }

    pub fn list(&self) -> Result<ConfigurationSnapshot, BindingError> {
        request!(self, "list", ReadConfiguration)
    }
    pub fn list_resource_templates(&self) -> Result<Vec<ResourceTemplateSummary>, BindingError> {
        request!(self, "list_resource_templates", ListResourceTemplates)
    }
    pub fn read_resource_template(
        &self,
        template_id: String,
    ) -> Result<ResourceTemplate, BindingError> {
        request!(
            self,
            "read_resource_template",
            ReadResourceTemplate { template_id }
        )
    }
    pub fn save_resource_template(
        &self,
        template: ResourceTemplate,
    ) -> Result<ResourceSaveResult, BindingError> {
        request!(
            self,
            "save_resource_template",
            SaveResourceTemplate { template }
        )
    }
    pub fn delete_resource_template(&self, template_id: String) -> Result<(), BindingError> {
        request!(self, "delete_resource_template", DeleteResourceTemplate { template_id }; unit)
    }
    pub fn import_runtime_resource(
        &self,
        runtime_id: String,
        kind: RuntimeResourceKind,
        path: String,
    ) -> Result<ResourceTemplateImport, BindingError> {
        request!(
            self,
            "import_runtime_resource",
            ImportRuntimeResource {
                runtime_id,
                kind,
                path
            }
        )
    }
    pub fn adopt_runtime_resource(
        &self,
        runtime_id: String,
        kind: RuntimeResourceKind,
        path: String,
    ) -> Result<ResourceTemplateSummary, BindingError> {
        request!(
            self,
            "adopt_runtime_resource",
            AdoptRuntimeResource {
                runtime_id,
                kind,
                path
            }
        )
    }
    pub fn resource_sync_status(&self) -> Result<Vec<ResourceSyncStatus>, BindingError> {
        request!(self, "resource_sync_status", ReadResourceSyncStatus)
    }
    pub fn resource_drift(
        &self,
        runtime_id: String,
        template_id: String,
    ) -> Result<Vec<ResourceDriftFile>, BindingError> {
        request!(
            self,
            "resource_drift",
            ReadResourceDrift {
                runtime_id,
                template_id
            }
        )
    }
    pub fn unmanaged_runtime_resources(
        &self,
        kind: RuntimeResourceKind,
    ) -> Result<Vec<UnmanagedRuntimeResource>, BindingError> {
        request!(
            self,
            "unmanaged_runtime_resources",
            ListUnmanagedRuntimeResources { kind }
        )
    }
    pub fn apply_resource_template(
        &self,
        template_id: String,
        targets: Vec<TemplateApplyTarget>,
    ) -> Result<Vec<TemplateApplyReport>, BindingError> {
        request!(
            self,
            "apply_resource_template",
            ApplyResourceTemplate {
                template_id,
                targets
            }
        )
    }
    pub fn resource_native_import(
        &self,
        runtime_id: String,
        template_id: String,
    ) -> Result<ResourceTemplateImport, BindingError> {
        request!(
            self,
            "resource_native_import",
            ReadResourceNativeImport {
                runtime_id,
                template_id
            }
        )
    }
    pub fn resolve_resource_binding(
        &self,
        runtime_id: String,
        template_id: String,
        resolution: ResourceBindingResolution,
    ) -> Result<(), BindingError> {
        request!(self, "resolve_resource_binding", ResolveResourceBinding { runtime_id, template_id, resolution }; unit)
    }
    pub fn analytics_query(&self, query: AnalyticsQuery) -> Result<AnalyticsReport, BindingError> {
        request!(self, "analytics_query", QueryAnalytics { query })
    }
    pub fn provider_analytics(
        &self,
        refresh: bool,
    ) -> Result<ProviderAnalyticsReport, BindingError> {
        request!(
            self,
            "provider_analytics",
            ReadProviderAnalytics { refresh }
        )
    }
    pub fn provider_account(
        &self,
        gateway_id: String,
        provider_id: String,
        refresh: bool,
    ) -> Result<ProviderAccountStatus, BindingError> {
        request!(
            self,
            "provider_account",
            ReadProviderAccount {
                gateway_id,
                provider_id,
                refresh
            }
        )
    }
    pub fn runtime_discovery_hints(
        &self,
        user_home: String,
        overrides: std::collections::HashMap<String, String>,
    ) -> Result<Vec<RuntimeDiscoveryHint>, BindingError> {
        let overrides = overrides.into_iter().collect();
        request!(
            self,
            "runtime_discovery_hints",
            ReadRuntimeDiscoveryHints {
                user_home,
                overrides
            }
        )
    }
    pub fn discover_runtimes(
        &self,
        probes: Vec<RuntimeDiscoveryProbe>,
    ) -> Result<Vec<RuntimeDiscoveryCandidate>, BindingError> {
        request!(self, "discover_runtimes", DiscoverRuntimes { probes })
    }
    pub fn set_outline_presentation(
        &self,
        presentation: OutlinePresentation,
    ) -> Result<OutlinePresentation, BindingError> {
        request!(
            self,
            "set_outline_presentation",
            SetOutlinePresentation { presentation }
        )
    }
    pub fn set_linked_conversation_opening(
        &self,
        opening: LinkedConversationOpening,
    ) -> Result<LinkedConversationOpening, BindingError> {
        request!(
            self,
            "set_linked_conversation_opening",
            SetLinkedConversationOpening { opening }
        )
    }
    pub fn set_usage_display(&self, display: UsageDisplay) -> Result<UsageDisplay, BindingError> {
        request!(self, "set_usage_display", SetUsageDisplay { display })
    }
    pub fn set_context_usage_display(
        &self,
        display: UsageDisplay,
    ) -> Result<UsageDisplay, BindingError> {
        request!(
            self,
            "set_context_usage_display",
            SetContextUsageDisplay { display }
        )
    }
    pub fn set_status_line(
        &self,
        items: Vec<StatusLineItem>,
    ) -> Result<Vec<StatusLineItem>, BindingError> {
        request!(self, "set_status_line", SetStatusLine { items })
    }
    pub fn set_conversation_browser_preferences(
        &self,
        preferences: ConversationBrowserPreferences,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "set_conversation_browser_preferences",
            SetConversationBrowserPreferences { preferences }
        )
    }
    pub fn with_composer_authority(
        &self,
        authority: Option<Arc<VeluneApplication>>,
    ) -> Result<Arc<Self>, BindingError> {
        if self.lock()?.is_none() {
            return Err(BindingError::Closed);
        }
        Ok(Arc::new(Self {
            application: self.application.clone(),
            client_view: self.client_view.clone(),
            owns_backend: self.owns_backend,
            trace_carrier: self.trace_carrier.clone(),
            diagnostics: self.diagnostics.clone(),
            composer_authority: authority,
            #[cfg(all(feature = "local-runtime", feature = "remote"))]
            remote_service: self.remote_service.clone(),
        }))
    }
    pub fn composer_owner_id(&self) -> Result<String, BindingError> {
        request!(self, "composer_owner_id", ReadComposerOwner)
    }
    pub fn read_composer_target(
        &self,
        context: ComposerContextKey,
    ) -> Result<Option<ComposerTarget>, BindingError> {
        request!(self, "read_composer_target", ReadComposerTarget { context })
    }
    pub fn prepare_composer_target(
        &self,
        request: ComposerTargetRequest,
        overlay_choices: Option<ComposerTargetChoices>,
    ) -> Result<PreparedComposerTarget, BindingError> {
        let identity = self.composer_target_identity(request.clone())?;
        let ComposerTargetIdentity {
            owner_id,
            context,
            default_runtime_id,
        } = identity;
        let mut target = self.read_composer_target(context.clone())?;
        if target.is_none() {
            let ensured = self.manage_composer_inputs(ComposerInputOperation::EnsureTarget {
                context: context.clone(),
                seed: ComposerTargetChoices::default(),
            })?;
            target = ensured
                .state
                .as_ref()
                .and_then(|state| {
                    state
                        .targets
                        .iter()
                        .find(|target| target.context == context)
                })
                .cloned();
        }
        let target = target.ok_or_else(|| BindingError::Contract {
            detail: "输入保存端没有返回已准备的目标".into(),
        })?;
        let choices = overlay_choices.unwrap_or_else(|| target.choices.clone());
        let basis = self.composer_target_basis(request.clone(), Some(choices))?;
        if basis.owner_id != owner_id
            || basis.context != context
            || basis.default_runtime_id != default_runtime_id
        {
            return Err(BindingError::Contract {
                detail: "准备期间目标执行身份发生变化，请重试".into(),
            });
        }
        let next_turn = resolve_next_turn(basis.input.clone());
        Ok(PreparedComposerTarget {
            request,
            owner_id: basis.owner_id,
            context: basis.context,
            target,
            default_runtime_id: basis.default_runtime_id,
            basis: basis.input,
            next_turn,
        })
    }
    pub fn manage_composer_inputs(
        &self,
        operation: ComposerInputOperation,
    ) -> Result<ComposerInputUpdate, BindingError> {
        request!(
            self,
            "manage_composer_inputs",
            ManageComposerInputs { operation }
        )
    }
    pub fn promote_composer_input(
        &self,
        promotion: ComposerPromotion,
        since_revision: Option<u64>,
    ) -> Result<ComposerInputUpdate, BindingError> {
        let capabilities =
            self.manage_composer_inputs(ComposerInputOperation::Read { since_revision })?;
        if capabilities.atomic_creation {
            return self
                .manage_composer_inputs(ComposerInputOperation::PromoteWithTarget { promotion });
        }
        let ComposerPromotion {
            input_id,
            owner_id,
            conversation_id,
            runtime_id,
            choices,
        } = promotion;
        if let Some(seed) = choices {
            self.manage_composer_inputs(ComposerInputOperation::EnsureTarget {
                context: ComposerContextKey::Conversation {
                    owner_id: owner_id.clone(),
                    conversation_id: conversation_id.clone(),
                },
                seed,
            })?;
        }
        self.manage_composer_inputs(ComposerInputOperation::Promote {
            input_id,
            owner_id,
            conversation_id,
            runtime_id,
        })
    }
    pub fn upload_composer_attachment(
        &self,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<ComposerAttachment, BindingError> {
        request!(
            self,
            "upload_composer_attachment",
            UploadComposerAttachment { name, bytes }
        )
    }
    pub fn read_composer_attachment(
        &self,
        attachment_id: String,
    ) -> Result<ComposerAttachmentContent, BindingError> {
        request!(
            self,
            "read_composer_attachment",
            ReadComposerAttachment { attachment_id }
        )
    }
    pub fn composer_choices(&self) -> Result<ComposerChoices, BindingError> {
        request!(self, "composer_choices", ReadComposerChoices)
    }
    pub fn runtime_start_choice(&self, runtime_id: String) -> Result<TurnChoice, BindingError> {
        request!(
            self,
            "runtime_start_choice",
            ReadRuntimeStartChoice { runtime_id }
        )
    }
    /// An intent without choices or runtime removes the conversation's.
    pub fn set_next_turn_intent(&self, intent: NextTurnIntent) -> Result<(), BindingError> {
        request!(self, "set_next_turn_intent", SetNextTurnIntent { intent }; unit)
    }
    pub fn set_runtime_composer_choices(
        &self,
        choices: RuntimeComposerChoices,
    ) -> Result<(), BindingError> {
        request!(self, "set_runtime_composer_choices", SetRuntimeComposerChoices { choices }; unit)
    }
    pub fn composer_drafts(&self) -> Result<Vec<ComposerDraft>, BindingError> {
        request!(self, "composer_drafts", ReadComposerDrafts)
    }
    pub fn set_composer_draft(
        &self,
        conversation_id: String,
        text: String,
    ) -> Result<(), BindingError> {
        request!(self, "set_composer_draft", SetComposerDraft { conversation_id, text }; unit)
    }
    pub fn set_conversation_browser_limits(
        &self,
        limits: ConversationBrowserLimits,
    ) -> Result<ConversationBrowserLimits, BindingError> {
        request!(
            self,
            "set_conversation_browser_limits",
            SetConversationBrowserLimits { limits }
        )
    }
    /// Changes Velune's organization of the conversations; the runtime's own
    /// archive is used where it has one.
    pub fn organize_conversations(
        &self,
        conversations: Vec<ConversationReference>,
        change: ConversationOrganizationChange,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "organize_conversations",
            OrganizeConversations {
                conversations,
                change
            }
        )
    }
    /// Shapes the project whose primary folder is `path`: its name (none
    /// shows the folder's), primary folder, and other folders.
    pub fn set_project(
        &self,
        path: String,
        primary_folder: String,
        name: Option<String>,
        folders: Vec<String>,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "set_project",
            SetProject {
                path,
                primary_folder,
                name,
                folders
            }
        )
    }
    pub fn load_more_conversations(
        &self,
        group: ConversationGroupKey,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "load_more_conversations",
            LoadMoreConversations { group }
        )
    }
    pub fn show_archived_conversations(
        &self,
        archived: bool,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "show_archived_conversations",
            ShowArchivedConversations { archived }
        )
    }
    pub fn search_conversations(&self, text: String) -> Result<ConversationSearch, BindingError> {
        request!(self, "search_conversations", SearchConversations { text })
    }
    /// One conversation by identity, whether or not the list shows it.
    pub fn resolve_agent_uri(
        &self,
        uri: String,
        runtime_id: Option<String>,
    ) -> Result<AgentUriResolution, BindingError> {
        request!(
            self,
            "resolve_agent_uri",
            ResolveAgentUri { uri, runtime_id }
        )
    }
    pub fn find_conversation(
        &self,
        conversation_id: String,
    ) -> Result<Option<ListedConversation>, BindingError> {
        request!(
            self,
            "find_conversation",
            FindConversation { conversation_id }
        )
    }

    pub fn provider_billing(
        &self,
        gateway_id: String,
        provider_id: String,
        refresh: bool,
    ) -> Result<ProviderBillingStatus, BindingError> {
        request!(
            self,
            "provider_billing",
            ReadProviderBilling {
                gateway_id,
                provider_id,
                refresh
            }
        )
    }
    pub fn save_provider_billing(
        &self,
        gateway_id: String,
        provider_id: String,
        configuration: Option<BillingConfiguration>,
        authentication_edit: BillingAuthenticationEdit,
        confirmed: bool,
    ) -> Result<ProviderBillingStatus, BindingError> {
        request!(
            self,
            "save_provider_billing",
            SaveProviderBilling {
                gateway_id,
                provider_id,
                configuration,
                authentication_edit,
                confirmed
            }
        )
    }
    pub fn provider_quota(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<ProviderQuotaStatus, BindingError> {
        request!(
            self,
            "provider_quota",
            ReadProviderQuota {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn refresh_provider_quota(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<ProviderQuotaStatus, BindingError> {
        request!(
            self,
            "refresh_provider_quota",
            RefreshProviderQuota {
                gateway_id,
                provider_id
            }
        )
    }
    /// Retained observations of the provider's current binding since
    /// `since_ms`, oldest first. Reading never samples the provider.
    pub fn provider_quota_history(
        &self,
        gateway_id: String,
        provider_id: String,
        since_ms: i64,
    ) -> Result<ProviderQuotaHistory, BindingError> {
        request!(
            self,
            "provider_quota_history",
            ReadProviderQuotaHistory {
                gateway_id,
                provider_id,
                since_ms
            }
        )
    }
    pub fn clear_provider_quota_history(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<ProviderQuotaHistory, BindingError> {
        request!(
            self,
            "clear_provider_quota_history",
            ClearProviderQuotaHistory {
                gateway_id,
                provider_id
            }
        )
    }
    /// Quota alerts raised after `since` (0 for all retained).
    pub fn quota_alerts(&self, since: u64) -> Result<QuotaAlerts, BindingError> {
        request!(self, "quota_alerts", ReadQuotaAlerts { since })
    }
    /// `quota_authentication_edit` edits a provider's own quota query
    /// credentials, saved atomically with the model credentials; None keeps
    /// them.
    #[uniffi::method(default(quota_authentication_edit = None))]
    pub fn save_provider(
        &self,
        gateway_id: String,
        provider: ProviderDraft,
        authentication_edit: AuthenticationEdit,
        quota_authentication_edit: Option<QuotaAuthenticationEdit>,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "save_provider",
            SaveProvider {
                gateway_id,
                provider,
                authentication_edit,
                quota_authentication_edit
            }
        )
    }
    pub fn delete_provider(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "delete_provider",
            DeleteProvider {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn save_model_route(
        &self,
        gateway_id: String,
        route: ModelRoute,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "save_model_route",
            SaveModelRoute { gateway_id, route }
        )
    }
    pub fn delete_model_route(
        &self,
        gateway_id: String,
        route_record_key: String,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "delete_model_route",
            DeleteModelRoute {
                gateway_id,
                route_record_key
            }
        )
    }
    pub fn read_provider_api_key(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<String, BindingError> {
        request!(
            self,
            "read_provider_api_key",
            ReadProviderApiKey {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn save_model_template(
        &self,
        template: ModelTemplate,
    ) -> Result<Vec<ModelTemplate>, BindingError> {
        request!(self, "save_model_template", SaveModelTemplate { template })
    }
    /// Explicit, credential-free retrieval; does not change application configuration.
    pub fn fetch_public_model_catalog(&self) -> Result<Vec<CatalogModel>, BindingError> {
        request!(self, "fetch_public_model_catalog", FetchPublicModelCatalog)
    }
    pub fn delete_model_template(&self, id: String) -> Result<Vec<ModelTemplate>, BindingError> {
        request!(self, "delete_model_template", DeleteModelTemplate { id })
    }

    pub fn upsert_runtime(&self, runtime: RuntimeInstance) -> Result<RuntimeUpdate, BindingError> {
        request!(self, "upsert_runtime", UpsertRuntime { runtime })
    }

    pub fn delete_runtime(&self, id: String) -> Result<RuntimeUpdate, BindingError> {
        request!(self, "delete_runtime", DeleteRuntime { id })
    }

    pub fn select_runtime(&self, id: String) -> Result<ConfigurationSnapshot, BindingError> {
        request!(self, "select_runtime", SelectRuntime { id })
    }

    pub fn open_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "open_conversation",
            OpenConversation {
                runtime_id,
                conversation_id
            }
        )
    }
    pub fn read_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "read_conversation",
            ReadConversation {
                runtime_id,
                conversation_id
            }
        )
    }

    pub fn rename_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
        title: String,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "rename_conversation",
            RenameConversation {
                runtime_id,
                conversation_id,
                title
            }
        )
    }
    pub fn delete_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "delete_conversation",
            DeleteConversation {
                runtime_id,
                conversation_id
            }
        )
    }
    pub fn scheduled_tasks(
        &self,
        operation: ScheduledTasksOperation,
    ) -> Result<ScheduledTasksState, BindingError> {
        request!(self, "scheduled_tasks", ManageScheduledTasks { operation })
    }
    pub fn snapshot(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "snapshot",
            ReadSnapshot {
                runtime_id,
                conversation_id
            }
        )
    }
    /// Subscribe to the local execution owner. Remote handles use snapshot reads.
    pub fn native_user_message_events(&self) -> Option<Arc<VeluneNativeUserMessageEvents>> {
        #[cfg(feature = "local-runtime")]
        {
            match self.lock().ok()?.as_ref()? {
                Backend::Local(service) => Some(Arc::new(VeluneNativeUserMessageEvents {
                    events: service.native_user_message_events()?,
                })),
                #[cfg(feature = "remote")]
                Backend::Remote(_) => None,
            }
        }
        #[cfg(not(feature = "local-runtime"))]
        None
    }

    /// Poll a view relative to the cursor of its latest delivery.
    pub fn snapshot_update(
        &self,
        runtime_id: String,
        conversation_id: String,
        since: TranscriptCursor,
    ) -> Result<SnapshotUpdate, BindingError> {
        request!(
            self,
            "snapshot_update",
            ReadSnapshotUpdate {
                runtime_id,
                conversation_id,
                since
            }
        )
    }
    /// Complete reasoning and tool output of delivered messages.
    pub fn message_payloads(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_ids: Vec<String>,
    ) -> Result<Vec<DeliveredMessage>, BindingError> {
        request!(
            self,
            "message_payloads",
            ReadMessagePayloads {
                runtime_id,
                conversation_id,
                message_ids
            }
        )
    }

    pub fn upsert_runtime_with_execution(
        &self,
        runtime: RuntimeInstance,
        execution: RuntimeExecution,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "upsert_runtime_with_execution",
            UpsertRuntimeWithExecution { runtime, execution }
        )
    }

    pub fn upsert_acp_runtime(
        &self,
        runtime: RuntimeInstance,
        execution: RuntimeExecution,
        launch: AcpLaunch,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "upsert_acp_runtime",
            UpsertAcpRuntime {
                runtime,
                execution,
                launch
            }
        )
    }
    pub fn acp_launch(&self, runtime_id: String) -> Result<AcpLaunch, BindingError> {
        request!(self, "acp_launch", ReadAcpLaunch { runtime_id })
    }
    pub fn set_runtime_model_auto_compaction(
        &self,
        runtime_id: String,
        model: ModelSelection,
        setting: Option<AutoCompactionSetting>,
    ) -> Result<RuntimeUpdate, BindingError> {
        request!(
            self,
            "set_runtime_model_auto_compaction",
            SetRuntimeModelAutoCompaction {
                runtime_id,
                model,
                setting
            }
        )
    }
    pub fn acp_runtime_info(&self, runtime_id: String) -> Result<AcpRuntimeInfo, BindingError> {
        request!(self, "acp_runtime_info", ReadAcpRuntimeInfo { runtime_id })
    }
    pub fn acp_session_config(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<Vec<AcpConfigOption>, BindingError> {
        request!(
            self,
            "acp_session_config",
            ReadAcpSessionConfig {
                runtime_id,
                conversation_id
            }
        )
    }
    pub fn set_acp_session_config(
        &self,
        runtime_id: String,
        conversation_id: String,
        config_id: String,
        value: AcpConfigValue,
    ) -> Result<Vec<AcpConfigOption>, BindingError> {
        request!(
            self,
            "set_acp_session_config",
            SetAcpSessionConfig {
                runtime_id,
                conversation_id,
                config_id,
                value
            }
        )
    }

    pub fn runtime_execution(&self, runtime_id: String) -> Result<RuntimeExecution, BindingError> {
        request!(
            self,
            "runtime_execution",
            ReadRuntimeExecution { runtime_id }
        )
    }

    pub fn runtime_home_directory(
        &self,
        runtime_id: String,
    ) -> Result<Option<String>, BindingError> {
        request!(
            self,
            "runtime_home_directory",
            ReadRuntimeHomeDirectory { runtime_id }
        )
    }

    pub fn create_conversation(
        &self,
        runtime_id: String,
        cwd: Option<String>,
        selection: Option<ModelSelection>,
    ) -> Result<SnapshotResult, BindingError> {
        let project = None;
        request!(
            self,
            "create_conversation",
            CreateConversation {
                runtime_id,
                cwd,
                project,
                selection
            }
        )
    }

    pub fn create_conversation_in_project(
        &self,
        runtime_id: String,
        project: String,
        selection: Option<ModelSelection>,
    ) -> Result<SnapshotResult, BindingError> {
        let cwd = None;
        let project = Some(project);
        request!(
            self,
            "create_conversation_in_project",
            CreateConversation {
                runtime_id,
                cwd,
                project,
                selection
            }
        )
    }

    #[uniffi::method(default(submission_id = None))]
    pub fn send_turn(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        submission_id: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "send_turn",
            SendTurn {
                submission_id,
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                selection,
                turn
            }
        )
    }

    pub fn read_handoff_requirements(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        request_id: Option<String>,
    ) -> Result<HandoffRequirements, BindingError> {
        request!(
            self,
            "read_handoff_requirements",
            ReadHandoffRequirements {
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                request_id
            }
        )
    }

    pub fn begin_handoff_summary(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        summary_model: Option<ModelSelection>,
        effort: Option<String>,
    ) -> Result<HandoffSummaryStart, BindingError> {
        request!(
            self,
            "begin_handoff_summary",
            BeginHandoffSummary {
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                summary_model,
                effort
            }
        )
    }

    #[uniffi::method(default(submission_id = None))]
    pub fn queue_handoff_summary(
        &self,
        request: BindingQueuedHandoffSummary,
        submission_id: Option<String>,
    ) -> Result<QueuedHandoffSummaryStart, BindingError> {
        let BindingQueuedHandoffSummary {
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            selection,
            turn,
            summary_model,
            effort,
        } = request;
        request!(
            self,
            "queue_handoff_summary",
            QueueHandoffSummary {
                submission_id,
                source_runtime_id,
                conversation_id,
                target_runtime_id,
                selection,
                turn,
                summary_model,
                effort
            }
        )
    }

    pub fn retry_queued_handoff_summary(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        queued_message_id: String,
        summary_model: Option<ModelSelection>,
        effort: Option<String>,
    ) -> Result<QueuedHandoffSummaryStart, BindingError> {
        request!(
            self,
            "retry_queued_handoff_summary",
            RetryQueuedHandoffSummary {
                source_runtime_id,
                conversation_id,
                queued_message_id,
                summary_model,
                effort
            }
        )
    }

    pub fn read_handoff_summary(
        &self,
        work_id: String,
    ) -> Result<HandoffSummaryStatus, BindingError> {
        request!(self, "read_handoff_summary", ReadHandoffSummary { work_id })
    }

    pub fn cancel_handoff_summary(
        &self,
        work_id: String,
    ) -> Result<HandoffSummaryStatus, BindingError> {
        request!(
            self,
            "cancel_handoff_summary",
            CancelHandoffSummary { work_id }
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_prepared_handoff_cancellable(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        prepared_token: String,
        cancellation: Arc<VeluneSendCancellation>,
    ) -> Result<SnapshotResult, BindingError> {
        let command = Command::SendPreparedHandoff {
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            selection,
            turn,
            prepared_token,
        };
        match self.request_cancellable(
            "bindings.send_prepared_handoff",
            command,
            Some(cancellation.cancelled.clone()),
        )? {
            Response::SendPreparedHandoff(value) => Ok(value),
            _ => Err(BindingError::Contract {
                detail: "应用返回了不匹配的交接发送结果".into(),
            }),
        }
    }

    pub fn reasoning_efforts(
        &self,
        runtime_id: String,
        model_record_key: String,
    ) -> Result<Vec<String>, BindingError> {
        request!(
            self,
            "reasoning_efforts",
            ReadReasoningEfforts {
                runtime_id,
                model_record_key
            }
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[uniffi::method(default(submission_id = None))]
    pub fn send_turn_cancellable(
        &self,
        source_runtime_id: String,
        conversation_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        cancellation: Arc<VeluneSendCancellation>,
        submission_id: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        let command = Command::SendTurn {
            submission_id,
            source_runtime_id,
            conversation_id,
            target_runtime_id,
            selection,
            turn,
        };
        match self.request_cancellable(
            "bindings.send_turn",
            command,
            Some(cancellation.cancelled.clone()),
        )? {
            Response::SendTurn(value) => Ok(value),
            _ => Err(BindingError::Contract {
                detail: "应用返回了不匹配的发送结果".into(),
            }),
        }
    }

    pub fn send_side_chat_cancellable(
        &self,
        side_chat_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        cancellation: Arc<VeluneSendCancellation>,
    ) -> Result<SnapshotResult, BindingError> {
        let command = Command::SendSideChat {
            side_chat_id,
            target_runtime_id,
            selection,
            turn,
        };
        match self.request_cancellable(
            "bindings.send_side_chat",
            command,
            Some(cancellation.cancelled.clone()),
        )? {
            Response::SendSideChat(value) => Ok(value),
            _ => Err(BindingError::Contract {
                detail: "应用返回了不匹配的发送结果".into(),
            }),
        }
    }

    pub fn composer_quota(
        &self,
        context: ComposerQuotaContext,
        refresh: bool,
    ) -> Result<Vec<ComposerQuotaEntry>, BindingError> {
        request!(
            self,
            "composer_quota",
            ReadComposerQuota { context, refresh }
        )
    }

    pub fn runtime_models(&self, runtime_id: String) -> Result<Vec<RuntimeModel>, BindingError> {
        request!(self, "runtime_models", ReadRuntimeModels { runtime_id })
    }

    /// Change the conversation's send queue; one added to or resumed while
    /// no turn runs sends its first message at once.
    #[uniffi::method(default(submission_id = None))]
    pub fn send_queue(
        &self,
        runtime_id: String,
        conversation_id: String,
        operation: SendQueueOperation,
        submission_id: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "send_queue",
            EditSendQueue {
                submission_id,
                runtime_id,
                conversation_id,
                operation
            }
        )
    }

    /// Deliver a message into the running turn through the runtime's own
    /// channel; it does not start a turn.
    pub fn steer_turn(
        &self,
        runtime_id: String,
        conversation_id: String,
        turn: ComposedTurn,
        target_runtime_id: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "steer_turn",
            SteerTurn {
                runtime_id,
                conversation_id,
                turn,
                target_runtime_id
            }
        )
    }

    /// Start native context compaction; observe progress through snapshots.
    pub fn compact_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
        selection: Option<ModelSelection>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "compact_conversation",
            CompactConversation {
                runtime_id,
                conversation_id,
                selection
            }
        )
    }

    /// Start a native turn without a user message, only when `can_resume`
    /// is true. Errors never send fallback text or resume the send queue.
    pub fn resume_turn(
        &self,
        runtime_id: String,
        conversation_id: String,
        selection: Option<ModelSelection>,
        effort: Option<String>,
        permission_mode: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "resume_turn",
            ResumeTurn {
                runtime_id,
                conversation_id,
                selection,
                effort,
                permission_mode
            }
        )
    }

    /// Delete native user content without submitting a new model turn.
    pub fn delete_user_message(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
        truncate: bool,
        expected_revision: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "delete_user_message",
            DeleteUserMessage {
                runtime_id,
                conversation_id,
                message_id,
                truncate,
                expected_revision
            }
        )
    }

    /// Replace an editable message using its conversation's source runtime
    /// and the revision offered when the message was opened for editing.
    /// A fork returns the new conversation's snapshot.
    pub fn edit_message(
        &self,
        message: BindingMessageReference,
        placement: EditPlacement,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        expected_revision: String,
    ) -> Result<SnapshotResult, BindingError> {
        self.edit_message_with_runtime(message, placement, None, selection, turn, expected_revision)
    }

    /// Editing with a different runtime creates a translated branch.
    pub fn edit_message_with_runtime(
        &self,
        message: BindingMessageReference,
        placement: EditPlacement,
        target_runtime_id: Option<String>,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
        expected_revision: String,
    ) -> Result<SnapshotResult, BindingError> {
        let BindingMessageReference {
            runtime_id,
            conversation_id,
            message_id,
        } = message;
        let expected_revision = Some(expected_revision);
        request!(
            self,
            "edit_message",
            EditMessage {
                runtime_id,
                conversation_id,
                message_id,
                placement,
                target_runtime_id,
                expected_revision,
                selection,
                turn
            }
        )
    }

    /// Fork the conversation through the turn the user message `message_id`
    /// starts; answers with the new conversation's snapshot.
    pub fn fork_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "fork_conversation",
            ForkConversation {
                runtime_id,
                conversation_id,
                message_id
            }
        )
    }

    pub fn cancel(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "cancel",
            Cancel {
                runtime_id,
                conversation_id
            }
        )
    }

    /// Open a side chat on a sent conversation; see `Command::OpenSideChat`.
    pub fn open_side_chat(
        &self,
        runtime_id: String,
        conversation_id: String,
        selection: Option<ModelSelection>,
        effort: Option<String>,
        permission_mode: Option<String>,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "open_side_chat",
            OpenSideChat {
                runtime_id,
                conversation_id,
                selection,
                effort,
                permission_mode
            }
        )
    }

    pub fn send_side_chat(
        &self,
        side_chat_id: String,
        target_runtime_id: String,
        selection: Option<ModelSelection>,
        turn: ComposedTurn,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "send_side_chat",
            SendSideChat {
                side_chat_id,
                target_runtime_id,
                selection,
                turn
            }
        )
    }

    pub fn close_side_chat(&self, side_chat_id: String) -> Result<(), BindingError> {
        request!(self, "close_side_chat", CloseSideChat { side_chat_id }; unit)
    }

    #[uniffi::method(default(manual = false))]
    pub fn background_tasks(
        &self,
        runtime_id: String,
        conversation_id: String,
        manual: bool,
    ) -> Result<BackgroundTaskList, BindingError> {
        request!(
            self,
            "background_tasks",
            ReadBackgroundTasks {
                runtime_id,
                conversation_id,
                manual
            }
        )
    }
    pub fn background_task_output(
        &self,
        runtime_id: String,
        conversation_id: String,
        task_id: String,
        request_id: Option<String>,
    ) -> Result<BackgroundTaskOutput, BindingError> {
        request!(
            self,
            "background_task_output",
            ReadBackgroundTaskOutput {
                runtime_id,
                conversation_id,
                task_id,
                request_id
            }
        )
    }
    pub fn stop_background_task(
        &self,
        runtime_id: String,
        conversation_id: String,
        task_id: String,
    ) -> Result<BackgroundTaskList, BindingError> {
        request!(
            self,
            "stop_background_task",
            StopBackgroundTask {
                runtime_id,
                conversation_id,
                task_id
            }
        )
    }

    pub fn stop_sub_agents(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "stop_sub_agents",
            StopSubAgents {
                runtime_id,
                conversation_id
            }
        )
    }

    pub fn set_conversation_handoff(
        &self,
        runtime_id: String,
        conversation_id: String,
        release: bool,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "set_conversation_handoff",
            SetConversationHandoff {
                runtime_id,
                conversation_id,
                release
            }
        )
    }

    /// Uncommitted changes in the conversation's working directory.
    pub fn working_changes(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<WorkingChanges, BindingError> {
        request!(
            self,
            "working_changes",
            ReadWorkingChanges {
                runtime_id,
                conversation_id
            }
        )
    }

    /// The branch checked out in the conversation's working directory;
    /// absent outside a repository or on a detached HEAD.
    pub fn working_branch(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<Option<String>, BindingError> {
        request!(
            self,
            "working_branch",
            ReadWorkingBranch {
                runtime_id,
                conversation_id
            }
        )
    }

    /// The diff of one file listed by `working_changes`.
    pub fn file_diff(
        &self,
        runtime_id: String,
        conversation_id: String,
        path: String,
    ) -> Result<FileDiff, BindingError> {
        request!(
            self,
            "file_diff",
            ReadFileDiff {
                runtime_id,
                conversation_id,
                path
            }
        )
    }

    /// Conversations executing or waiting for the user across open
    /// sessions, and turns that ended after `since` (0 for all retained).
    pub fn conversation_activity(&self, since: u64) -> Result<ConversationActivity, BindingError> {
        request!(
            self,
            "conversation_activity",
            ReadConversationActivity { since }
        )
    }

    pub fn reply_runtime_interaction(
        &self,
        runtime_id: String,
        conversation_id: String,
        interaction_id: String,
        reply: RuntimeInteractionReply,
    ) -> Result<SnapshotResult, BindingError> {
        request!(
            self,
            "reply_runtime_interaction",
            ReplyRuntimeInteraction {
                runtime_id,
                conversation_id,
                interaction_id,
                reply
            }
        )
    }
    pub fn preview_provider_import(
        &self,
        gateway_id: String,
        runtime_id: String,
    ) -> Result<ProviderImportPreview, BindingError> {
        request!(
            self,
            "preview_provider_import",
            PreviewProviderImport {
                gateway_id,
                runtime_id
            }
        )
    }

    pub fn apply_provider_import(
        &self,
        gateway_id: String,
        runtime_id: String,
        preview_token: String,
        selections: Vec<ImportSelection>,
        replace_existing: bool,
    ) -> Result<ImportResult, BindingError> {
        request!(
            self,
            "apply_provider_import",
            ApplyProviderImport {
                gateway_id,
                runtime_id,
                preview_token,
                selections,
                replace_existing
            }
        )
    }

    pub fn authentication_inspect(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<AuthenticationMetadata, BindingError> {
        request!(
            self,
            "authentication_inspect",
            InspectAuthentication {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn authentication_start(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<AuthenticationProgress, BindingError> {
        request!(
            self,
            "authentication_start",
            StartAuthentication {
                gateway_id,
                provider_id
            }
        )
    }

    pub fn authentication_logout(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<GatewayUpdate, BindingError> {
        request!(
            self,
            "authentication_logout",
            LogoutAuthentication {
                gateway_id,
                provider_id
            }
        )
    }
    pub fn authentication_poll(&self) -> Result<AuthenticationProgress, BindingError> {
        request!(self, "authentication_poll", PollAuthentication)
    }

    pub fn authentication_reply(
        &self,
        prompt_id: String,
        value: String,
    ) -> Result<AuthenticationProgress, BindingError> {
        request!(
            self,
            "authentication_reply",
            ReplyAuthentication { prompt_id, value }
        )
    }

    pub fn authentication_cancel(&self) -> Result<AuthenticationProgress, BindingError> {
        request!(self, "authentication_cancel", CancelAuthentication)
    }
    /// Upload content before using its reference in a remote composed turn.
    pub fn upload_attachment(
        &self,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<AttachmentReference, BindingError> {
        request!(self, "upload_attachment", UploadAttachment { name, bytes })
    }

    /// Only content attached to this delivered message can be retrieved.
    pub fn read_attachment(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
        block_index: u32,
    ) -> Result<AttachmentContent, BindingError> {
        request!(
            self,
            "read_attachment",
            ReadAttachment {
                runtime_id,
                conversation_id,
                message_id,
                block_index
            }
        )
    }
}

impl BindingError {
    fn diagnostic_parts(self) -> (BindingFailureKind, String, String, String) {
        let phase = "application".to_owned();
        match self {
            Self::Diagnostic {
                kind,
                code,
                phase,
                detail,
                ..
            } => (kind, code, phase, detail),
            Self::Invalid { detail } => (
                BindingFailureKind::Invalid,
                "invalid_operation".into(),
                phase,
                detail,
            ),
            Self::Unsupported { detail } => (
                BindingFailureKind::Unsupported,
                "unsupported_operation".into(),
                phase,
                detail,
            ),
            Self::Io { detail } => (BindingFailureKind::Io, "io_failed".into(), phase, detail),
            Self::Contract { detail } => (
                BindingFailureKind::Contract,
                "contract_failed".into(),
                phase,
                detail,
            ),
            #[cfg(feature = "remote")]
            Self::RemoteRequest {
                kind, detail, code, ..
            } => (kind, code, "remote".into(), detail),
            Self::Closed => (
                BindingFailureKind::Closed,
                "application_closed".into(),
                phase,
                "本地核心已关闭".into(),
            ),
            Self::Unavailable => (
                BindingFailureKind::Unavailable,
                "application_unavailable".into(),
                phase,
                "本地核心不可用".into(),
            ),
        }
    }
}

fn validate_client_view_id(view_id: &str) -> Result<(), BindingError> {
    if view_id.trim().is_empty() || view_id.len() > 128 {
        return Err(BindingError::Invalid {
            detail: "客户端视图标识必须为 1 至 128 字节".into(),
        });
    }
    Ok(())
}

#[cfg(all(test, unix, feature = "local-runtime"))]
mod client_view_tests;

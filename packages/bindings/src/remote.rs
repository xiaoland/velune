use crate::*;
use std::{path::Path, sync::Arc, time::Duration};
use velune_remote::{
    ConnectionStatus, Controller, ControllerStatus, DeviceIdentity, DeviceStore, DiscoveryConfig,
    EndpointConfig, EndpointDescriptor, NetworkSettingsUpdate, NetworkState, PairingStatus,
    PathPolicy, PlatformNetworkSnapshot, RelayConfig, RelayCredentialEdit, RemoteAccessService,
    RemoteServiceSnapshot,
};
mod port_forward;
mod service_owner;

mod application;
#[cfg(feature = "local-runtime")]
mod application_handler;
#[cfg(feature = "local-runtime")]
use application_handler::ApplicationHandler;
mod transcript;
pub(crate) use application::RemoteApplication;
pub use transcript::VeluneTranscriptCache;
#[cfg(unix)]
mod cli;
#[cfg(all(unix, feature = "external-control"))]
mod control_ingress;
#[cfg(all(unix, feature = "external-control"))]
mod hapi;
#[cfg(feature = "external-control")]
mod mcp_configuration;
#[cfg(all(test, unix, feature = "external-control"))]
mod mcp_fixture;
#[cfg(feature = "external-control")]
mod session_control;
#[cfg(all(unix, feature = "external-control"))]
mod session_control_http;
#[cfg(feature = "external-control")]
mod session_share;

#[derive(Clone, uniffi::Record)]
pub struct BindingRemoteOptions {
    pub identity_file: String,
    pub state_file: String,
    pub device_name: String,
    pub relay: RelayConfig,
    pub discovery: DiscoveryConfig,
    pub path_policy: PathPolicy,
    pub bind_addresses: Vec<String>,
    pub request_timeout_ms: u64,
}
#[derive(Clone, uniffi::Record)]
pub struct BindingRemoteInvitation {
    pub encoded: String,
    pub expires_at_unix_seconds: u64,
    pub issuer: String,
}

#[cfg(all(target_os = "macos", feature = "external-control"))]
#[derive(uniffi::Record)]
pub struct BindingHapiShare {
    pub id: String,
    pub access_token: String,
}

#[cfg(all(target_os = "macos", feature = "external-control"))]
#[uniffi::export]
impl VeluneRemoteEndpoint {
    pub fn start_hapi_share(
        &self,
        port: u16,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<BindingHapiShare, BindingError> {
        let ingress = self
            .owner
            .control_ingress
            .as_ref()
            .ok_or_else(BindingError::unavailable)?;
        let share = self.owner.runtime.block_on(ingress.start(
            control_ingress::Protocol::Hapi,
            port,
            vec![session_control::SessionGrant {
                runtime_id,
                conversation_id,
            }],
        ))?;
        Ok(BindingHapiShare {
            id: share.id,
            access_token: share.access_token,
        })
    }

    pub fn active_hapi_share_id(&self) -> Result<Option<String>, BindingError> {
        let ingress = self
            .owner
            .control_ingress
            .as_ref()
            .ok_or_else(BindingError::unavailable)?;
        Ok(ingress.active_id(control_ingress::Protocol::Hapi)?)
    }

    pub fn stop_hapi_share(&self, share_id: String) -> Result<(), BindingError> {
        let ingress = self
            .owner
            .control_ingress
            .as_ref()
            .ok_or_else(BindingError::unavailable)?;
        Ok(ingress.stop_matching(control_ingress::Protocol::Hapi, Some(&share_id))?)
    }
}

pub(crate) fn parse_addresses(
    addresses: Vec<String>,
) -> Result<Vec<std::net::SocketAddr>, BindingError> {
    addresses
        .into_iter()
        .map(|address| {
            address
                .parse()
                .map_err(|_| BindingError::invalid("远控绑定或拨号地址无效"))
        })
        .collect()
}
fn decode_pairing_offer(encoded: &str) -> Result<velune_remote::PairingOffer, BindingError> {
    velune_remote::PairingOffer::decode(encoded).map_err(|error| {
        if error == velune_remote::RemoteError::InvalidInvitation {
            let mut failure = Failure::rejected_input("配对邀请", error.to_string());
            failure.code = error.code().into();
            failure.phase = "remote".into();
            failure.into()
        } else {
            error.into()
        }
    })
}

fn telemetry_failure(error: velune_remote::RemoteError, writing: bool) -> BindingError {
    let operation = if writing {
        "bindings.telemetry.save"
    } else {
        "bindings.telemetry.read"
    };
    let mut binding = remote_failure(error, writing).with_title(operation);
    let BindingError::Diagnostic {
        detail,
        user_facing: copy,
        ..
    } = &mut binding;
    if matches!(
        error,
        velune_remote::RemoteError::Timeout | velune_remote::RemoteError::ServerRestarted
    ) {
        let (message, action) = if writing {
            (
                "无法确认对方是否已保存。请重新读取遥测配置，再决定是否重试。",
                RecoveryAction::Refresh,
            )
        } else {
            (
                "未能读取遥测配置。请确认对方的 Velune 正在运行，并已允许远程控制。",
                RecoveryAction::Retry,
            )
        };
        *detail = message.into();
        copy.explanation = LocalizedText::plain(message);
        copy.recovery = vec![action];
    }
    binding
}

fn remote_failure(error: velune_remote::RemoteError, may_have_executed: bool) -> BindingError {
    use velune_remote::RemoteError::*;
    let mut failure = match error {
        InvalidForwardTarget => Failure::rejected_input("目标服务", error.to_string()),
        InvalidServicePort => Failure::rejected_input("本机服务端口", error.to_string()),
        InvalidListenPort => Failure::rejected_input("监听端口", error.to_string()),
        PortForwardLoop => Failure::rejected_input("端口转发", error.to_string()),
        _ => Failure::new(error.class(may_have_executed), error.to_string()),
    }
    .with_code(error.code());
    failure.phase = "remote".into();
    failure.into()
}

impl From<velune_remote::RemoteError> for BindingError {
    fn from(error: velune_remote::RemoteError) -> Self {
        remote_failure(error, false)
    }
}

mod executor;
pub(crate) use executor::RemoteRuntime;

#[derive(Clone, uniffi::Record)]
pub struct BindingRemoteNetworkOptions {
    pub local_discovery: bool,
    pub relay: RelayConfig,
    pub discovery: DiscoveryConfig,
    pub path_policy: PathPolicy,
    pub bind_addresses: Vec<String>,
    pub request_timeout_ms: u64,
}
impl From<&BindingRemoteOptions> for BindingRemoteNetworkOptions {
    fn from(options: &BindingRemoteOptions) -> Self {
        Self {
            local_discovery: true,
            relay: options.relay.clone(),
            discovery: options.discovery.clone(),
            path_policy: options.path_policy,
            bind_addresses: options.bind_addresses.clone(),
            request_timeout_ms: options.request_timeout_ms,
        }
    }
}
impl BindingRemoteNetworkOptions {
    fn config(self) -> Result<EndpointConfig, BindingError> {
        Ok(EndpointConfig {
            local_discovery: self.local_discovery,
            relay_credentials: Vec::new(),
            relay: self.relay,
            discovery: self.discovery,
            path_policy: self.path_policy,
            bind_addresses: parse_addresses(self.bind_addresses)?,
            request_timeout: Duration::from_millis(self.request_timeout_ms),
        })
    }
}
pub(crate) struct ServiceOwner {
    device_id: String,
    telemetry: Arc<velune_telemetry::ClientTelemetry>,
    service: Arc<RemoteAccessService>,
    runtime: Arc<RemoteRuntime>,
    #[cfg(unix)]
    local_control: Mutex<Option<cli::LocalControl>>,
    #[cfg(all(unix, feature = "external-control"))]
    control_ingress: Option<control_ingress::ControlIngress>,
    #[cfg(feature = "external-control")]
    shared_application: Option<ApplicationService>,
    #[cfg(feature = "local-runtime")]
    identity_file: String,
    #[cfg(feature = "local-runtime")]
    state_file: String,
    #[cfg(feature = "local-runtime")]
    device_name: String,
}

#[derive(uniffi::Object)]
pub struct VeluneRemoteEndpoint {
    owner: Arc<ServiceOwner>,
}
#[uniffi::export]
impl VeluneRemoteEndpoint {
    pub fn read_network_state(&self) -> Result<NetworkState, BindingError> {
        Ok(self.owner.service.network_state()?)
    }

    pub fn apply_relay_settings(
        &self,
        expected_revision: u64,
        relay: RelayConfig,
        credentials: Vec<RelayCredentialEdit>,
    ) -> Result<NetworkState, BindingError> {
        let saved = self
            .owner
            .service
            .network_state()?
            .saved
            .ok_or(velune_remote::RemoteError::Configuration)?;
        if saved.revision != expected_revision {
            return Err(velune_remote::RemoteError::ConfigurationConflict.into());
        }
        Ok(self.owner.apply_relay_settings(saved, relay, credentials)?)
    }

    pub fn retry_network(&self) -> Result<NetworkState, BindingError> {
        Ok(self
            .owner
            .runtime
            .block_on(self.owner.service.retry_network())?)
    }

    pub fn read_telemetry_settings(
        &self,
        peer_id: String,
    ) -> Result<velune_telemetry::TelemetrySettings, BindingError> {
        self.owner
            .runtime
            .block_on(self.owner.service.read_telemetry_settings(&peer_id))
            .map_err(|error| telemetry_failure(error, false))
    }

    pub fn update_telemetry_settings(
        &self,
        peer_id: String,
        expected_revision: u64,
        preference: velune_telemetry::TelemetryPreference,
        profile: Option<velune_telemetry::TelemetryProfile>,
    ) -> Result<velune_telemetry::TelemetrySettings, BindingError> {
        self.owner
            .runtime
            .block_on(self.owner.service.update_telemetry_settings(
                &peer_id,
                expected_revision,
                preference,
                profile,
            ))
            .map_err(|error| telemetry_failure(error, true))
    }
    pub fn start_local_control(&self, directory: String) -> Result<(), BindingError> {
        #[cfg(unix)]
        {
            let mut control = self
                .owner
                .local_control
                .lock()
                .map_err(|_| BindingError::unavailable())?;
            if control.is_none() {
                *control = Some(cli::LocalControl::bind(&self.owner, Path::new(&directory))?);
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = directory;
            Err(BindingError::unsupported("此平台尚未提供本地 CLI"))
        }
    }
    #[uniffi::constructor]
    pub fn open(
        options: BindingRemoteOptions,
        application: Option<Arc<VeluneApplication>>,
    ) -> Result<Arc<Self>, BindingError> {
        Self::open_client(options, application, None)
    }
    #[uniffi::constructor]
    pub fn open_with_telemetry(
        options: BindingRemoteOptions,
        application: Option<Arc<VeluneApplication>>,
        telemetry: Arc<crate::VeluneTelemetry>,
    ) -> Result<Arc<Self>, BindingError> {
        Self::open_client(options, application, Some(telemetry.owner.clone()))
    }
}
impl VeluneRemoteEndpoint {
    fn open_client(
        options: BindingRemoteOptions,
        application: Option<Arc<VeluneApplication>>,
        telemetry: Option<Arc<velune_telemetry::ClientTelemetry>>,
    ) -> Result<Arc<Self>, BindingError> {
        velune_remote::validate_device_storage_paths(
            Path::new(&options.identity_file),
            Path::new(&options.state_file),
        )?;
        for path in [&options.identity_file, &options.state_file] {
            if !Path::new(path).is_absolute() {
                return Err(BindingError::invalid(
                    "设备身份和远控状态文件必须使用绝对路径",
                ));
            }
        }
        #[cfg(feature = "local-runtime")]
        if let Some(application) = application.as_ref() {
            let local = match application
                .lock()?
                .as_ref()
                .ok_or_else(BindingError::closed)?
            {
                Backend::Local(service) => service.clone(),
                _ => {
                    return Err(BindingError::unsupported("远控入口需要本设备的执行核心"));
                }
            };
            let mut cached = application
                .remote_service
                .lock()
                .map_err(|_| BindingError::unavailable())?;
            if let Some(owner) = cached.as_ref() {
                owner.reuse(&options)?;
                return Ok(Arc::new(Self {
                    owner: owner.clone(),
                }));
            }
            let runtime = RemoteRuntime::new()?;
            let handler = Arc::new(ApplicationHandler::new(local.clone(), runtime.clone()));
            if telemetry
                .as_ref()
                .is_some_and(|owner| !Arc::ptr_eq(owner, &application.diagnostics.telemetry))
            {
                return Err(BindingError::invalid(
                    "本机执行核心与远控端点必须共用遥测 owner",
                ));
            }
            let owner = ServiceOwner::bind(
                options,
                runtime,
                Some(handler),
                application.diagnostics.telemetry.clone(),
                #[cfg(feature = "external-control")]
                Some(local),
            )?;
            *cached = Some(owner.clone());
            return Ok(Arc::new(Self { owner }));
        }
        if application.is_some() {
            return Err(BindingError::unsupported("此构建未链接本机执行核心"));
        }
        let telemetry = if let Some(telemetry) = telemetry {
            telemetry
        } else {
            let home = Path::new(&options.identity_file)
                .parent()
                .ok_or_else(BindingError::unavailable)?;
            let platform = if cfg!(target_os = "android") {
                "android"
            } else if cfg!(target_os = "ios") {
                "ios"
            } else {
                "host"
            };
            velune_telemetry::ClientTelemetry::open(
                home,
                velune_telemetry::TelemetryIdentity::new(platform, env!("CARGO_PKG_VERSION"))?,
                false,
                None,
            )?
        };
        let owner = ServiceOwner::bind(
            options,
            RemoteRuntime::new()?,
            None,
            telemetry,
            #[cfg(feature = "external-control")]
            None,
        )?;
        Ok(Arc::new(Self { owner }))
    }
}
#[uniffi::export]
impl VeluneRemoteEndpoint {
    pub fn report_network_change(
        &self,
        snapshot: PlatformNetworkSnapshot,
    ) -> Result<u64, BindingError> {
        snapshot.validate()?;
        Ok(self
            .owner
            .runtime
            .block_on(self.owner.service.report_network_change(snapshot))?)
    }

    pub fn descriptor(&self) -> Result<EndpointDescriptor, BindingError> {
        Ok(self.owner.service.descriptor()?)
    }
    pub fn create_invitation(
        &self,
        lifetime_seconds: u64,
    ) -> Result<BindingRemoteInvitation, BindingError> {
        let invitation = self
            .owner
            .service
            .create_invitation(Duration::from_secs(lifetime_seconds))?;
        Ok(BindingRemoteInvitation {
            encoded: invitation.encode_url()?,
            expires_at_unix_seconds: invitation.expires_at_unix_seconds,
            issuer: invitation.issuer,
        })
    }
    pub fn begin_pairing(&self, encoded: String) -> Result<PairingStatus, BindingError> {
        crate::diagnostics::Diagnostics::with_telemetry(self.owner.telemetry.clone()).run(
            "bindings.begin_pairing",
            || {
                let offer = decode_pairing_offer(&encoded)?;
                Ok(self
                    .owner
                    .runtime
                    .block_on(self.owner.service.begin_pairing(&offer))?)
            },
        )
    }
    pub fn pairing_status(&self, peer_id: String) -> Result<PairingStatus, BindingError> {
        Ok(self
            .owner
            .runtime
            .block_on(self.owner.service.pairing_status(&peer_id))?)
    }
    pub fn cancel_pairing(&self, peer_id: String) -> Result<PairingStatus, BindingError> {
        Ok(self
            .owner
            .runtime
            .block_on(self.owner.service.cancel_pairing(&peer_id))?)
    }
    pub fn approve_pairing(
        &self,
        attempt_id: String,
        expected_peer_id: String,
    ) -> Result<PairingStatus, BindingError> {
        Ok(self
            .owner
            .service
            .approve_pairing(&attempt_id, &expected_peer_id)?)
    }
    pub fn reject_pairing(
        &self,
        attempt_id: String,
        expected_peer_id: String,
    ) -> Result<PairingStatus, BindingError> {
        Ok(self
            .owner
            .service
            .reject_pairing(&attempt_id, &expected_peer_id)?)
    }
    pub fn connect(
        &self,
        peer_id: String,
        view_id: String,
    ) -> Result<Arc<VeluneApplication>, BindingError> {
        self.connect_with_transcript_cache(peer_id, view_id, VeluneTranscriptCache::new())
    }
    pub fn connect_with_transcript_cache(
        &self,
        peer_id: String,
        view_id: String,
        transcripts: Arc<VeluneTranscriptCache>,
    ) -> Result<Arc<VeluneApplication>, BindingError> {
        crate::diagnostics::Diagnostics::with_telemetry(self.owner.telemetry.clone()).run(
            "bindings.remote.connect",
            || {
                let controller = self.owner.service.controller(&peer_id)?;
                self.owner.runtime.block_on(controller.connect())?;
                self.application(controller, view_id, transcripts)
            },
        )
    }
    pub fn set_controller_activity(
        &self,
        peer_id: String,
        selected: bool,
        foreground: bool,
    ) -> Result<(), BindingError> {
        let _context = self.owner.runtime.enter();
        self.owner
            .service
            .set_controller_activity(&peer_id, selected, foreground)
            .map_err(Into::into)
    }
    pub fn controller_status(&self, peer_id: String) -> Result<ControllerStatus, BindingError> {
        Ok(self.owner.service.controller(&peer_id)?.status()?)
    }
    pub fn read_state(&self) -> Result<RemoteServiceSnapshot, BindingError> {
        Ok(self.owner.service.read_state()?)
    }
    pub fn network_interfaces_changed(&self) {
        self.owner.service.network_interfaces_changed();
    }
    pub fn observe_state(&self) -> Arc<VeluneRemoteStateObserver> {
        Arc::new(VeluneRemoteStateObserver {
            runtime: self.owner.runtime.clone(),
            observer: Arc::new(tokio::sync::Mutex::new(self.owner.service.observe_state())),
            cancelled: tokio::sync::watch::channel(false).0,
        })
    }
    pub fn forget_device(&self, peer_id: String) -> Result<(), BindingError> {
        self.owner
            .service
            .forget_device(&peer_id)
            .map_err(Into::into)
    }
    pub fn revoke_control(&self, peer_id: String) -> Result<(), BindingError> {
        self.owner
            .service
            .revoke_control(&peer_id)
            .map_err(Into::into)
    }
    pub fn set_device_enabled(&self, peer_id: String, enabled: bool) -> Result<(), BindingError> {
        let _context = self.owner.runtime.enter();
        self.owner
            .service
            .set_device_enabled(&peer_id, enabled)
            .map_err(Into::into)
    }
    pub fn set_control_ingress(&self, enabled: bool) -> Result<(), BindingError> {
        self.owner
            .service
            .set_control_ingress(enabled)
            .map_err(Into::into)
    }
    pub fn shutdown(&self) -> Result<(), BindingError> {
        self.owner.close()
    }
}
#[derive(uniffi::Object)]
pub struct VeluneRemoteStateObserver {
    runtime: Arc<RemoteRuntime>,
    observer: Arc<tokio::sync::Mutex<velune_remote::RemoteStateObserver>>,
    cancelled: tokio::sync::watch::Sender<bool>,
}
#[uniffi::export]
impl VeluneRemoteStateObserver {
    pub fn cancel(&self) {
        self.cancelled.send_replace(true);
    }
    pub fn next_change(&self) -> Result<RemoteServiceSnapshot, BindingError> {
        let mut cancelled = self.cancelled.subscribe();
        let observer = self.observer.clone();
        Ok(self.runtime.run_owned(move || async move {
            let mut observer = observer.lock().await;
            tokio::select! {
                result = observer.next_change() => result,
                _ = cancelled.wait_for(|cancelled| *cancelled) => Err(velune_remote::RemoteError::Closed),
            }
        })?)
    }
    pub fn next(&self, timeout_ms: u64) -> Result<Option<RemoteServiceSnapshot>, BindingError> {
        let observer = self.observer.clone();
        Ok(self.runtime.run_owned(move || async move {
            observer
                .lock()
                .await
                .next(Duration::from_millis(timeout_ms))
                .await
        })?)
    }
}
#[derive(uniffi::Record)]
pub struct ConfigurationEditor {
    pub configuration: velune_application_api::ConfigurationSnapshot,
    pub application: Arc<VeluneApplication>,
}
#[uniffi::export]
impl VeluneApplication {
    pub fn configuration_editor(&self) -> Result<ConfigurationEditor, BindingError> {
        self.diagnostics.run_context(
            "bindings.configuration_editor",
            self.trace_carrier.as_ref(),
            || self.remote_backend()?.configuration_editor(),
        )
    }
    pub fn connection_status(&self) -> Result<ConnectionStatus, BindingError> {
        self.remote_backend()?.connection_status()
    }
}

#[cfg(test)]
mod network_settings_tests;

#[cfg(test)]
mod runtime_tests {
    use super::*;

    #[test]
    fn repeated_ffi_calls_poll_on_shared_workers_from_a_small_stack() {
        let runtime = RemoteRuntime::new().unwrap();
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                let mut workers = std::collections::HashSet::new();
                for _ in 0..8 {
                    let worker = runtime.run_owned(|| async {
                        // Stand in for a debug dial future larger than the FFI stack.
                        let mut frame = [0_u8; 600 * 1024];
                        std::hint::black_box(&mut frame);
                        tokio::task::yield_now().await;
                        std::hint::black_box(&frame);
                        std::thread::current().id()
                    });
                    assert_ne!(worker, std::thread::current().id());
                    workers.insert(worker);
                }
                assert!(workers.len() <= 2);
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[test]
fn remote_telemetry_read_timeout_has_remote_phase() {
    let error = telemetry_failure(velune_remote::RemoteError::Timeout, false);
    let BindingError::Diagnostic { phase, .. } = error;
    assert_eq!(phase, "remote");
}

#[test]
fn telemetry_read_failure_is_not_an_unconfirmed_write() {
    use velune_remote::RemoteError;
    for error in [RemoteError::Timeout, RemoteError::ServerRestarted] {
        for (writing, class, action) in [
            (false, FailureClass::Unavailable, RecoveryAction::Retry),
            (true, FailureClass::OutcomeUnknown, RecoveryAction::Refresh),
        ] {
            let BindingError::Diagnostic {
                failure_class,
                user_facing,
                ..
            } = telemetry_failure(error, writing);
            assert_eq!(failure_class, class);
            assert_eq!(user_facing.recovery, [action]);
        }
    }
    assert!(matches!(
        telemetry_failure(RemoteError::ConfigurationConflict, true),
        BindingError::Diagnostic {
            failure_class: FailureClass::Stale,
            code,
            phase,
            ..
        } if code == "configuration_conflict" && phase == "remote"
    ));
}

#[test]
fn all_remote_errors_keep_their_code_class_and_phase() {
    use velune_remote::RemoteError::*;
    let errors = [
        Configuration,
        ConfigurationConflict,
        McpGatewayConflict {
            current_revision: 12,
        },
        IdentityStorage,
        StateStorage,
        PairingUnavailable,
        Randomness,
        InvalidInvitation,
        ExpiredInvitation,
        Unauthorized,
        PeerMismatch,
        Unavailable,
        Timeout,
        Protocol,
        IncompatibleVersion,
        ApplicationWireMismatch {
            local: 39,
            peer: 38,
        },
        ApplicationWireUnreported { local: 39 },
        ServerRestarted,
        InvalidRequestId,
        RequestIdConflict,
        Capacity,
        FrameTooLarge,
        Closed,
        IngressDisabled,
        PortForwardDisabled,
        InvalidForwardTarget,
        InvalidServicePort,
        InvalidListenPort,
        ListenPortUnavailable,
        PortForwardLoop,
        NoHandler,
    ];
    for error in errors {
        assert!(
            matches!(
                BindingError::from(error),
                BindingError::Diagnostic { code, phase, failure_class, .. }
                if code == error.code() && phase == "remote" && failure_class == error.class(false)
            ),
            "{error:?}"
        );
        for writing in [false, true] {
            assert!(
                matches!(
                    telemetry_failure(error, writing),
                    BindingError::Diagnostic { code, phase, failure_class, .. }
                    if code == error.code() && phase == "remote" && failure_class == error.class(writing)
                ),
                "telemetry {error:?}, writing={writing}"
            );
        }
    }
}

#[test]
fn invalid_invitation_keeps_remote_phase_and_pairing_field() {
    let error = match decode_pairing_offer("invalid invitation") {
        Ok(_) => panic!("invalid invitation was accepted"),
        Err(error) => error,
    };
    assert!(matches!(
        error,
        BindingError::Diagnostic {
            code, phase, failure_class: FailureClass::RejectedInput, user_facing: copy, ..
        } if code == "invalid_invitation" && phase == "remote"
            && copy.explanation.args.iter().any(|arg| arg == "配对邀请")
    ));
}

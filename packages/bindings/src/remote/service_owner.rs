use super::*;

impl ServiceOwner {
    pub(super) fn bind(
        options: BindingRemoteOptions,
        runtime: Arc<RemoteRuntime>,
        handler: Option<Arc<dyn velune_remote::Handler>>,
        telemetry: Arc<velune_telemetry::ClientTelemetry>,
        #[cfg(feature = "external-control")] application: Option<ApplicationService>,
    ) -> Result<Arc<Self>, BindingError> {
        let config = BindingRemoteNetworkOptions::from(&options).config()?;
        let identity = DeviceIdentity::load_or_create(
            Path::new(&options.identity_file),
            options.device_name.clone(),
        )?;
        #[cfg(feature = "external-control")]
        if let Some(application) = &application {
            application
                .bind_mcp_device(identity.id())
                .map_err(|error| BindingError::invalid(error.to_string()))?;
        }
        let device_id = identity.id();
        #[cfg(feature = "external-control")]
        let device_name = identity.name().to_owned();
        let store = Arc::new(DeviceStore::open(Path::new(&options.state_file))?);
        velune_remote::ensure_debug_subscriber();
        let service = Arc::new(
            runtime.block_on(RemoteAccessService::bind(identity, config, store, handler))?,
        );
        service.attach_telemetry(telemetry.clone())?;
        {
            let _context = runtime.enter();
            service.follow_unanswered_pairings()?;
        }
        let owner = Arc::new(Self {
            device_id: device_id.clone(),
            runtime,
            service,
            telemetry,
            #[cfg(unix)]
            local_control: Mutex::new(None),
            #[cfg(all(unix, feature = "external-control"))]
            control_ingress: application
                .clone()
                .map(control_ingress::ControlIngress::new),
            #[cfg(feature = "external-control")]
            shared_application: application,
            #[cfg(feature = "local-runtime")]
            identity_file: options.identity_file,
            #[cfg(feature = "local-runtime")]
            state_file: options.state_file,
            #[cfg(feature = "local-runtime")]
            device_name: options.device_name,
        });
        #[cfg(feature = "external-control")]
        if let Some(application) = &owner.shared_application {
            application
                .attach_remote_config(Arc::new(mcp_configuration::RemoteConfiguration {
                    owner: Arc::downgrade(&owner),
                    device_name,
                    device_id,
                    probe: mcp_configuration::probe_metadata,
                }))
                .map_err(|error| BindingError::invalid(error.to_string()))?;
        }
        Ok(owner)
    }

    #[cfg(feature = "local-runtime")]
    pub(super) fn reuse(&self, options: &BindingRemoteOptions) -> Result<(), BindingError> {
        if self.identity_file != options.identity_file
            || self.state_file != options.state_file
            || self.device_name != options.device_name
        {
            return Err(BindingError::invalid(
                "同一应用执行核心只能装配一份设备身份与远控状态存储",
            ));
        }
        if self.service.descriptor().is_err() {
            self.runtime.block_on(self.service.retry_network())?;
        }
        Ok(())
    }

    pub(super) fn apply_relay_settings(
        &self,
        saved: velune_remote::NetworkSettingsSummary,
        relay: RelayConfig,
        credentials: Vec<RelayCredentialEdit>,
    ) -> velune_remote::Result<NetworkState> {
        self.runtime
            .block_on(self.service.apply_network(NetworkSettingsUpdate {
                expected_revision: saved.revision,
                config: EndpointConfig {
                    relay,
                    relay_credentials: Vec::new(),
                    discovery: saved.discovery,
                    local_discovery: saved.local_discovery,
                    path_policy: saved.path_policy,
                    bind_addresses: saved.bind_addresses,
                    request_timeout: Duration::from_millis(saved.request_timeout_ms),
                },
                credentials,
                restore_lookup_urls: Vec::new(),
            }))
    }

    pub(crate) fn close(&self) -> Result<(), BindingError> {
        #[cfg(all(unix, feature = "external-control"))]
        if let Some(ingress) = &self.control_ingress {
            ingress.stop(control_ingress::Protocol::Hapi)?;
            ingress.stop(control_ingress::Protocol::Canonical)?;
        }
        #[cfg(unix)]
        self.local_control
            .lock()
            .map_err(|_| BindingError::unavailable())?
            .take();
        self.runtime
            .block_on(self.service.close())
            .map_err(Into::into)
    }
}

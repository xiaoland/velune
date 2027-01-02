use super::*;

impl VeluneApplication {
    pub(super) fn lock(&self) -> Result<MutexGuard<'_, Option<Backend>>, BindingError> {
        self.application.lock().map_err(|_| {
            let failure = Failure::invalid("本地核心不可用").with_code("application_unavailable");
            failure.into()
        })
    }

    #[cfg(any(feature = "local-runtime", feature = "remote"))]
    pub(super) fn owning_handle(
        backend: Backend,
        client_view: ClientViewId,
        diagnostics: diagnostics::Diagnostics,
    ) -> Arc<Self> {
        Arc::new(Self {
            application: Arc::new(Mutex::new(Some(backend))),
            client_view: ClientView::Primary(client_view),
            trace_carrier: None,
            composer_authority: None,
            diagnostics,
            resource_catalog_install: Default::default(),
            model_catalog_install: Default::default(),
            #[cfg(all(feature = "local-runtime", feature = "remote"))]
            remote_service: Arc::new(Mutex::new(None)),
        })
    }

    fn share_handle(
        &self,
        trace_carrier: Option<velune_telemetry::TraceCarrier>,
        composer_authority: Option<Arc<Self>>,
    ) -> Result<Arc<Self>, BindingError> {
        if self.lock()?.is_none() {
            return Err(BindingError::closed());
        }
        Ok(Arc::new(Self {
            application: self.application.clone(),
            client_view: self.client_view.clone(),
            trace_carrier,
            composer_authority,
            diagnostics: self.diagnostics.clone(),
            resource_catalog_install: self.resource_catalog_install.clone(),
            model_catalog_install: self.model_catalog_install.clone(),
            #[cfg(all(feature = "local-runtime", feature = "remote"))]
            remote_service: self.remote_service.clone(),
        }))
    }

    fn owns_backend(&self) -> bool {
        matches!(self.client_view, ClientView::Primary(_))
    }

    fn close(&self, _mode: ShutdownMode) -> Result<(), BindingError> {
        if !self.owns_backend() {
            if self.lock()?.is_some() {
                self.release_view()?;
                *self.lock()? = None;
            }
            return Ok(());
        }
        self.diagnostics.run_request("bindings.shutdown", || {
            let mut state = self.lock()?;
            if let Some(backend) = state.as_mut() {
                match backend {
                    #[cfg(feature = "local-runtime")]
                    Backend::Local(service) => match _mode {
                        ShutdownMode::Idle => service.close(false)?,
                        ShutdownMode::StoppingWork => service.close(true)?,
                        ShutdownMode::StoppingWorkForRestart => {
                            service.close_stopping_work_for_restart()?
                        }
                    },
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
                    .map_err(|_| BindingError::unavailable())?
                    .take()
                {
                    owner.close()?;
                }
            }
            Ok(())
        })
    }
}

#[cfg(all(
    feature = "external-control",
    any(target_os = "macos", target_os = "linux")
))]
#[uniffi::export]
impl VeluneApplication {
    pub fn start_local_mcp(
        &self,
        socket_path: Option<String>,
        helper_path: String,
        identity_file: String,
        device_name: String,
    ) -> Result<(), BindingError> {
        let state = self.lock()?;
        let Some(Backend::Local(service)) = state.as_ref() else {
            return Err(BindingError::unavailable());
        };
        if !self.owns_backend() {
            return Err(BindingError::unavailable());
        }
        let service = service.clone();
        drop(state);
        let identity = velune_remote::DeviceIdentity::load_or_create(
            std::path::Path::new(&identity_file),
            device_name,
        )?;
        service
            .bind_mcp_device(identity.id())
            .map_err(|_| BindingError::unavailable())?;
        Ok(service.start_local_mcp_with_helper(socket_path.map(Into::into), Some(helper_path))?)
    }
}

#[cfg(feature = "local-runtime")]
#[uniffi::export]
impl VeluneApplication {
    #[uniffi::constructor]
    pub fn open(options: BindingOptions) -> Result<Arc<Self>, BindingError> {
        if !std::path::Path::new(&options.home_directory).is_absolute() {
            return Err(BindingError::invalid("应用配置根目录必须是绝对路径"));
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
        Ok(Self::owning_handle(
            Backend::Local(application),
            ClientViewId("local".into()),
            diagnostics,
        ))
    }
}

#[cfg(all(target_os = "macos", feature = "local-runtime"))]
#[derive(uniffi::Object)]
pub struct VeluneShutdownImpactWait {
    wait: velune_application::ShutdownImpactWait,
}

#[cfg(all(target_os = "macos", feature = "local-runtime"))]
#[uniffi::export]
impl VeluneShutdownImpactWait {
    pub fn cancel(&self) {
        self.wait.cancel();
    }

    pub async fn next(&self) -> Result<Option<ShutdownImpact>, BindingError> {
        self.wait.next().await.map_err(Into::into)
    }
}

#[cfg(all(target_os = "macos", feature = "local-runtime"))]
#[uniffi::export]
impl VeluneApplication {
    pub fn wait_for_shutdown_impact_change(
        &self,
        previous: ShutdownImpact,
    ) -> Result<Option<Arc<VeluneShutdownImpactWait>>, BindingError> {
        match self.lock()?.as_ref() {
            None => Err(BindingError::closed()),
            Some(Backend::Local(service)) if self.owns_backend() => {
                let wait = service.wait_for_shutdown_impact_change(previous)?;
                Ok(Some(Arc::new(VeluneShutdownImpactWait { wait })))
            }
            Some(_) => Ok(None),
        }
    }

    pub fn native_user_message_events(&self) -> Option<Arc<VeluneNativeUserMessageEvents>> {
        match self.lock().ok()?.as_ref()? {
            Backend::Local(service) => Some(Arc::new(VeluneNativeUserMessageEvents {
                events: service.native_user_message_events()?,
            })),
            #[cfg(feature = "remote")]
            Backend::Remote(_) => None,
        }
    }
}

#[uniffi::export]
impl VeluneApplication {
    pub fn with_client_view(&self, view_id: String) -> Result<Arc<Self>, BindingError> {
        validate_client_view_id(&view_id)?;
        #[cfg(any(feature = "local-runtime", feature = "remote"))]
        {
            let backend = self
                .lock()?
                .as_ref()
                .ok_or_else(BindingError::closed)?
                .clone();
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
                client_view: ClientView::Isolated(ClientViewId(view_id)),
                trace_carrier: self.trace_carrier.clone(),
                composer_authority: self.composer_authority.clone(),
                diagnostics: self.diagnostics.clone(),
                resource_catalog_install: self.resource_catalog_install.clone(),
                model_catalog_install: self.model_catalog_install.clone(),
                #[cfg(all(feature = "local-runtime", feature = "remote"))]
                remote_service: self.remote_service.clone(),
            }))
        }
        #[cfg(not(any(feature = "local-runtime", feature = "remote")))]
        {
            drop(self.lock()?);
            Err(BindingError::closed())
        }
    }

    pub fn with_trace_context(
        &self,
        carrier: Option<velune_telemetry::TraceCarrier>,
    ) -> Result<Arc<Self>, BindingError> {
        if let Some(carrier) = &carrier {
            carrier.validate()?;
        }
        self.share_handle(carrier, self.composer_authority.clone())
    }
    pub fn shutdown_impact(&self) -> Result<ShutdownImpact, BindingError> {
        self.diagnostics.run_request("bindings.shutdown", || {
            let state = self.lock()?;
            match state.as_ref() {
                None => Err(BindingError::closed().into()),
                #[cfg(feature = "local-runtime")]
                Some(Backend::Local(service)) if self.owns_backend() => {
                    service.shutdown_impact().map_err(Into::into)
                }
                Some(_) => Ok(ShutdownImpact::default()),
            }
        })
    }

    pub fn shutdown(&self) -> Result<(), BindingError> {
        self.close(ShutdownMode::Idle)
    }

    pub fn shutdown_stopping_work(&self) -> Result<(), BindingError> {
        self.close(ShutdownMode::StoppingWork)
    }

    pub fn shutdown_stopping_work_for_restart(&self) -> Result<(), BindingError> {
        self.close(ShutdownMode::StoppingWorkForRestart)
    }

    /// A closed application or connection already let go of the view: the host
    /// reclaims views whose observation lease lapses, so there is nothing left to release.
    pub fn release_view(&self) -> Result<(), BindingError> {
        let release = || request!(self, "release_view", ReleaseView; unit);
        match release() {
            Err(BindingError::Diagnostic {
                failure_class: FailureClass::Closed,
                ..
            }) => Ok(()),
            result => result,
        }
    }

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

    pub fn with_composer_authority(
        &self,
        authority: Option<Arc<VeluneApplication>>,
    ) -> Result<Arc<Self>, BindingError> {
        self.share_handle(self.trace_carrier.clone(), authority)
    }
}

pub(super) fn validate_client_view_id(view_id: &str) -> Result<(), BindingError> {
    if view_id.trim().is_empty() || view_id.len() > 128 {
        return Err(BindingError::invalid("客户端视图标识必须为 1 至 128 字节"));
    }
    Ok(())
}

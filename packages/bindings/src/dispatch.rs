use super::*;

impl VeluneApplication {
    pub(super) fn request(
        &self,
        name: &'static str,
        command: Command,
    ) -> Result<Response, BindingError> {
        self.request_cancellable(name, command, None)
    }

    pub(super) fn request_cancellable(
        &self,
        name: &'static str,
        command: Command,
        cancellation: Option<Arc<VeluneSendCancellation>>,
    ) -> Result<Response, BindingError> {
        #[cfg(not(feature = "local-runtime"))]
        let _ = &cancellation;
        #[cfg(any(feature = "local-runtime", feature = "remote"))]
        let backend = match self
            .lock()
            .and_then(|state| state.as_ref().cloned().ok_or_else(BindingError::closed))
        {
            Ok(backend) => backend,
            Err(error) => {
                return self.diagnostics.run_command(
                    name,
                    self.trace_carrier.as_ref(),
                    command,
                    |_| Err(error.into()),
                );
            }
        };
        if let Some(authority) = self.composer_for(&command) {
            return authority.request(name, command);
        }
        self.diagnostics
            .run_command(name, self.trace_carrier.as_ref(), command, |mut command| {
                self.transfer_composer_attachments(&mut command)?;
                #[cfg(any(feature = "local-runtime", feature = "remote"))]
                {
                    match backend {
                        #[cfg(feature = "local-runtime")]
                        Backend::Local(service) => service
                            .submit(
                                self.client_view.clone(),
                                command,
                                cancellation.map(|flag| flag.local.clone()),
                            )
                            .map_err(Into::into),
                        #[cfg(feature = "remote")]
                        Backend::Remote(remote) => remote.request(command).map_err(Into::into),
                    }
                }
                #[cfg(not(any(feature = "local-runtime", feature = "remote")))]
                {
                    let _ = command;
                    Err(BindingError::unavailable().into())
                }
            })
    }
}

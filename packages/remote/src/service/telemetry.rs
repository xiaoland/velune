use super::*;
use velune_telemetry::{ClientTelemetry, TelemetryPreference, TelemetryProfile, TelemetrySettings};

fn configuration_error(error: velune_telemetry::Error) -> RemoteError {
    use velune_telemetry::Error;
    match error {
        Error::Conflict | Error::NoPreparation => RemoteError::ConfigurationConflict,
        Error::Closed => RemoteError::Closed,
        Error::Io(_) | Error::StorageFormat | Error::Json(_) => RemoteError::StateStorage,
        _ => RemoteError::Configuration,
    }
}

impl ServiceState {
    fn telemetry_owner(&self) -> Result<Arc<ClientTelemetry>> {
        self.telemetry
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .clone()
            .ok_or(RemoteError::NoHandler)
    }

    // The caller holds the same admission lock and member check as other remote commands.
    pub(super) fn dispatch_telemetry(&self, request: Request) -> Result<Reply> {
        let owner = self.telemetry_owner()?;
        let settings = match request {
            Request::ReadTelemetrySettings => {
                owner.saved_settings().map_err(configuration_error)?
            }
            Request::UpdateTelemetrySettings {
                expected_revision,
                preference,
                profile,
            } => {
                let prepared = owner
                    .prepare(expected_revision, preference, profile.clone())
                    .map_err(configuration_error)?;
                let revision = owner.commit(&prepared.id).map_err(|error| {
                    let _ = owner.cancel_preparation(&prepared.id);
                    configuration_error(error)
                })?;
                TelemetrySettings {
                    revision,
                    preference,
                    profile,
                    applied: false,
                }
            }
            _ => return Err(RemoteError::Protocol),
        };
        Ok(Reply::TelemetrySettings(settings))
    }

    // Never hold the admission lock while waiting on a native SDK. Timeout means saved, not applied.
    pub(super) async fn confirm_remote_save(
        &self,
        generation: u64,
        peer: &str,
        revision: u64,
        timeout: Duration,
    ) -> Result<bool> {
        let owner = self.telemetry_owner()?;
        let budget = Duration::from_secs(3).min(timeout / 2);
        let applied = tokio::time::timeout(budget, owner.wait_for_native(revision))
            .await
            .unwrap_or(Ok(false))
            .map_err(configuration_error)?;
        let access = self.access()?;
        Self::check_generation(&access, generation)?;
        if !access.ingress {
            return Err(RemoteError::IngressDisabled);
        }
        if !self.store.active_member(peer)? {
            return Err(RemoteError::Unauthorized);
        }
        Ok(applied)
    }
}

impl RemoteAccessService {
    pub async fn read_telemetry_settings(&self, peer: &str) -> Result<TelemetrySettings> {
        self.telemetry_request(peer, Request::ReadTelemetrySettings)
            .await
    }

    pub async fn update_telemetry_settings(
        &self,
        peer: &str,
        expected_revision: u64,
        preference: TelemetryPreference,
        profile: Option<TelemetryProfile>,
    ) -> Result<TelemetrySettings> {
        self.telemetry_request(
            peer,
            Request::UpdateTelemetrySettings {
                expected_revision,
                preference,
                profile,
            },
        )
        .await
    }

    async fn telemetry_request(&self, peer: &str, request: Request) -> Result<TelemetrySettings> {
        if !self.state.store.active_member(peer)? {
            return Err(RemoteError::Unauthorized);
        }
        // Reuse an active session route when available. Managing settings must not select a
        // conversation controller, start reconnecting it, or require an agent on the target.
        let controller = self
            .controllers
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .get(peer)
            .cloned();
        let current = controller.and_then(|controller| controller.client().ok());
        let client = match current {
            Some(client) => client,
            None => Arc::new(
                self.connect_member_client(peer, ClientSession::new()?)
                    .await?,
            ),
        };
        if !self.state.store.active_member(peer)? {
            return Err(RemoteError::Unauthorized);
        }
        let Reply::TelemetrySettings(settings) = client.rpc(request).await? else {
            return Err(RemoteError::Protocol);
        };
        if !self.state.store.active_member(peer)? {
            return Err(RemoteError::Unauthorized);
        }
        settings.validate().map_err(|_| RemoteError::Protocol)?;
        Ok(settings)
    }
}

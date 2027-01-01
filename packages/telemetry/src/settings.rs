use super::{
    ClientTelemetry, Error, Result, State, TelemetryPreference, TelemetryPreparation,
    TelemetryProfile,
};
use serde::{Deserialize, Serialize};

/// The saved settings only. Never substitute the process's development override or identity.
#[derive(Clone, PartialEq, Serialize, Deserialize, uniffi::Record)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TelemetrySettings {
    pub revision: u64,
    pub preference: TelemetryPreference,
    pub profile: Option<TelemetryProfile>,
    pub applied: bool,
}

impl TelemetrySettings {
    pub fn validate(&self) -> Result<()> {
        if let Some(profile) = &self.profile {
            profile.validate()?;
        } else if self.preference == TelemetryPreference::On {
            return Err(Error::MissingProfile);
        }
        Ok(())
    }
}

impl ClientTelemetry {
    pub(super) fn applied(&self, state: &State) -> bool {
        (self.configuration_available || self.service)
            && !(self.development_unavailable
                && state.stored.preference == TelemetryPreference::Unset)
            && ((state.stored.revision == 0 && self.effective(&state.stored).is_none())
                || state.native_revision == Some(state.stored.revision))
    }

    pub fn saved_settings(&self) -> Result<TelemetrySettings> {
        if !self.configuration_available {
            return Err(Error::StorageFormat);
        }
        let state = self.lock()?;
        if state.status == "stopped" {
            return Err(Error::Closed);
        }
        Ok(TelemetrySettings {
            revision: state.stored.revision,
            preference: state.stored.preference,
            profile: state.stored.profile.clone(),
            applied: self.applied(&state),
        })
    }

    /// Native exporters adopt the committed generation without writing it a second time.
    pub fn pending_activation(&self, revision: u64) -> Result<Option<TelemetryPreparation>> {
        let state = self.lock()?;
        if state.status != "awaiting_native" || state.stored.revision != revision {
            return Ok(None);
        }
        Ok(Some(TelemetryPreparation {
            id: state.committed_id.clone().ok_or(Error::NoPreparation)?,
            revision,
            profile: self.effective(&state.stored),
            identity: self.identity.clone(),
        }))
    }

    pub async fn wait_for_native(&self, revision: u64) -> Result<bool> {
        let mut changes = self.status_changes.subscribe();
        loop {
            {
                let state = self.lock()?;
                if state.stored.revision != revision {
                    return Err(Error::Conflict);
                }
                if state.status != "awaiting_native" {
                    return Ok(self.applied(&state));
                }
            }
            changes.changed().await.map_err(|_| Error::Closed)?;
        }
    }
}

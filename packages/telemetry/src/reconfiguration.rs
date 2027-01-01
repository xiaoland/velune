use super::*;

impl ClientTelemetry {
    pub fn saved_profile(&self) -> Result<Option<TelemetryProfile>> {
        if !self.configuration_available {
            return Err(Error::StorageFormat);
        }
        Ok(self
            .shared_profile
            .lock()
            .map_err(|_| Error::Unavailable)?
            .clone())
    }
    pub fn send_test(&self, profile: &TelemetryProfile) -> Result<TelemetryTestResult> {
        if self.lock()?.status == "stopped" {
            return Err(Error::Closed);
        }
        self.runtime.block_on(probe::send(profile, &self.identity))
    }
    pub fn prepare_saved(&self) -> Result<TelemetryPreparation> {
        let stored = self.lock()?.stored.clone();
        self.prepare(stored.revision, stored.preference, stored.profile)
    }
    pub fn prepare(
        &self,
        expected_revision: u64,
        preference: TelemetryPreference,
        profile: Option<TelemetryProfile>,
    ) -> Result<TelemetryPreparation> {
        if let Some(profile) = &profile {
            profile.validate()?;
        }
        if !self.configuration_available {
            return Err(Error::StorageFormat);
        }
        self.acquire_file_lock()?;
        let mut state = self.lock()?;
        if state.status == "stopped" {
            return Err(Error::Closed);
        }
        if state.stored.revision != expected_revision {
            return Err(Error::Conflict);
        }
        match config::read::<Stored>(&self.directory.join("config.json")) {
            Ok(stored) if stored.revision != state.stored.revision => return Err(Error::Conflict),
            Ok(stored) => stored.validate()?,
            Err(Error::Io(e))
                if e.kind() == std::io::ErrorKind::NotFound && state.stored.revision == 0 => {}
            Err(e) => return Err(e),
        }
        let mut stored = state.stored.clone();
        stored.revision = stored.revision.checked_add(1).ok_or(Error::Conflict)?;
        stored.preference = preference;
        stored.profile = profile;
        stored.validate()?;
        let effective = self.effective(&stored);
        let generation = effective
            .as_ref()
            .map(|profile| Generation::prepare(self, profile, stored.revision).map(Arc::new))
            .transpose()?;
        let id = config::random_id()?;
        let old = state.candidate.replace(Candidate {
            id: id.clone(),
            stored: stored.clone(),
            generation,
            created: Instant::now(),
        });
        drop(state);
        if let Some(old) = old {
            self.cleanup(old.generation);
        }
        Ok(TelemetryPreparation {
            id,
            revision: stored.revision,
            profile: effective,
            identity: self.identity.clone(),
        })
    }
    pub fn commit(&self, id: &str) -> Result<u64> {
        let mut state = self.lock()?;
        let candidate = state
            .candidate
            .as_ref()
            .filter(|c| c.id == id && c.created.elapsed() < Duration::from_secs(120))
            .ok_or(Error::NoPreparation)?;
        config::write(&self.directory.join("config.json"), &candidate.stored)?;
        let candidate = state.candidate.take().unwrap();
        self.current
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let old = state.active.take();
        if let Some(old) = &old {
            old.revoke();
        }
        state.committed_id = Some(candidate.id);
        state.stored = candidate.stored;
        *self
            .shared_profile
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = state.stored.profile.clone();
        state.active = candidate.generation;
        state.native_revision = None;
        state.native_export = TelemetryExportHealth::default();
        state.status = "awaiting_native";
        let revision = state.stored.revision;
        drop(state);
        self.cleanup(old);
        self.write_status();
        self.status_changes.send_replace(());
        Ok(revision)
    }
    pub fn confirm_native(&self, revision: u64, active: bool) -> Result<()> {
        let mut state = self.lock()?;
        if state.status == "stopped" {
            return Err(Error::Closed);
        }
        if state.stored.revision != revision {
            return Err(Error::Conflict);
        }
        let newly_active =
            active && state.active.is_some() && state.native_revision != Some(revision);
        if !active {
            self.current
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            let old = state.active.take();
            if let Some(old) = &old {
                old.revoke();
            }
            state.native_revision = None;
            state.status = "activation_failed";
            drop(state);
            self.cleanup(old);
        } else {
            if self.effective(&state.stored).is_some() && state.active.is_none() {
                return Err(Error::NoPreparation);
            }
            if let Some(generation) = &state.active {
                generation.activate();
            }
            *self.current.lock().unwrap_or_else(|e| e.into_inner()) = state.active.clone();
            state.native_revision = Some(revision);
            state.status = if state.active.is_some() {
                "active"
            } else {
                "disabled"
            };
            drop(state);
        }
        self.write_status();
        self.status_changes.send_replace(());
        if newly_active {
            let mut observation = self.operation("telemetry.activated", None);
            observation.complete(Outcome::Success);
        }
        Ok(())
    }
    pub fn cancel_preparation(&self, id: &str) -> Result<()> {
        let mut state = self.lock()?;
        if state.candidate.as_ref().is_some_and(|c| c.id == id) {
            let candidate = state.candidate.take().unwrap();
            drop(state);
            self.cleanup(candidate.generation);
        }
        Ok(())
    }
    pub fn report_native_drops(&self, revision: u64, signal: &str, count: u64) -> Result<()> {
        if revision == 0 || revision > self.lock()?.stored.revision {
            return Err(Error::Conflict);
        }
        let signal = match signal {
            "traces" => "traces",
            "logs" => "logs",
            _ => return Err(Error::StorageFormat),
        };
        self.sdk_diagnostics
            .record(revision, "native", signal, count)
    }
    pub fn report_native_export(&self, revision: u64, health: TelemetryExportHealth) -> Result<()> {
        if health
            .last_transport_result
            .as_deref()
            .is_some_and(|value| !matches!(value, "rpc_completed" | "transport_error"))
        {
            return Err(Error::StorageFormat);
        }
        let mut state = self.lock()?;
        if state.stored.revision != revision {
            return Ok(());
        }
        if health.completed_batches < state.native_export.completed_batches
            || health.failed_batches < state.native_export.failed_batches
        {
            return Ok(());
        }
        let changed = state.native_export.last_transport_result != health.last_transport_result;
        state.native_export = health;
        drop(state);
        if changed {
            self.write_status();
            self.status_changes.send_replace(());
        }
        Ok(())
    }
}

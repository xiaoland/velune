use super::*;
use crate::endpoint::NetworkGeneration;

pub(crate) enum NetworkChange {
    Open,
    Save(u64),
    Retry(u64),
}

#[derive(Default)]
pub(super) struct NetworkLifecycle {
    current: Arc<Mutex<Option<Arc<NetworkGeneration>>>>,
    transition: tokio::sync::Mutex<Lifecycle>,
}

#[derive(Default)]
struct Lifecycle {
    next_generation: u64,
    pending: Option<JoinHandle<Result<()>>>,
    failed: bool,
}
impl Lifecycle {
    async fn finish_pending(&mut self) -> Result<Option<Result<()>>> {
        if self.failed {
            return Err(RemoteError::Unavailable);
        }
        let Some(pending) = self.pending.as_mut() else {
            return Ok(None);
        };
        let result = pending.await;
        self.pending = None;
        match result {
            Ok(result) => Ok(Some(result)),
            Err(_) => {
                self.failed = true;
                Err(RemoteError::Unavailable)
            }
        }
    }
}
impl RemoteAccessService {
    pub(crate) fn network(&self) -> Result<Arc<NetworkGeneration>> {
        self.network
            .current
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .clone()
            .ok_or(RemoteError::Closed)
    }
    pub fn descriptor(&self) -> Result<EndpointDescriptor> {
        self.network()?.descriptor()
    }
    pub(crate) async fn configure_network(
        &self,
        config: EndpointConfig,
        change: NetworkChange,
        restore_lookup_urls: Vec<String>,
    ) -> Result<NetworkState> {
        let config = crate::settings::normalize_config(config)?;
        let mut lifecycle = self.network.transition.lock().await;
        let _previous = lifecycle.finish_pending().await?;
        if self.state.access()?.closed {
            return Err(RemoteError::Closed);
        }
        let expected = match change {
            NetworkChange::Open => None,
            NetworkChange::Save(revision) | NetworkChange::Retry(revision) => Some(revision),
        };
        let saved = self.state.store.network_settings.save(
            config.clone(),
            expected,
            &restore_lookup_urls,
        )?;
        {
            let mut applied = self
                .state
                .network_application
                .lock()
                .map_err(|_| RemoteError::Unavailable)?;
            // The store already checked the expected revision and compared the
            // normalized settings, including private credentials. Saving an
            // active revision must not interrupt sessions or pairing attempts.
            if matches!(change, NetworkChange::Save(_)) && applied.revision == Some(saved.revision)
            {
                drop(applied);
                return self.network_state();
            }
            *applied = crate::settings::NetworkApplication {
                phase: NetworkApplicationPhase::Applying,
                revision: None,
                generation: None,
                error: None,
            };
        }
        self.state.store.touch();
        lifecycle.next_generation = lifecycle
            .next_generation
            .checked_add(1)
            .ok_or(RemoteError::Capacity)?;
        let generation = lifecycle.next_generation;
        let state = self.state.clone();
        let network_owner = self.network.current.clone();
        let controllers = self.controllers.clone();
        lifecycle.pending = Some(tokio::spawn(async move {
            let outcome = async {
                let old = {
                    let mut access = state.access()?;
                    if access.closed {
                        return Err(RemoteError::Closed);
                    }
                    access.generation = None;
                    wake_controllers(&controllers);
                    access.pairing.invalidate(PairingPhase::Disconnected);
                    state.store.touch();
                    network_owner
                        .lock()
                        .map_err(|_| RemoteError::Unavailable)?
                        .take()
                };
                if let Some(old) = old {
                    old.close().await?;
                    drop(old);
                }
                let network = NetworkGeneration::bind(state.clone(), generation, config).await?;
                let installed = {
                    let mut access = state.access()?;
                    if access.closed {
                        false
                    } else {
                        access.generation = Some(generation);
                        *network_owner.lock().map_err(|_| RemoteError::Unavailable)? =
                            Some(network.clone());
                        true
                    }
                };
                if !installed {
                    network.close().await?;
                    return Err(RemoteError::Closed);
                }
                network.start();
                wake_controllers(&controllers);
                *state
                    .network_application
                    .lock()
                    .map_err(|_| RemoteError::Unavailable)? = crate::settings::NetworkApplication {
                    phase: NetworkApplicationPhase::Applied,
                    revision: Some(saved.revision),
                    generation: Some(generation),
                    error: None,
                };
                state.store.touch();
                Ok(())
            }
            .await;
            if let Err(error) = outcome {
                *state
                    .network_application
                    .lock()
                    .map_err(|_| RemoteError::Unavailable)? = crate::settings::NetworkApplication {
                    phase: NetworkApplicationPhase::Failed,
                    revision: None,
                    generation: None,
                    error: Some(error),
                };
                state.store.touch();
            }
            outcome
        }));
        let outcome = lifecycle.finish_pending().await;
        match outcome {
            Ok(Some(_)) => self.network_state(),
            Ok(None) => Err(RemoteError::Unavailable),
            Err(error) => {
                *self
                    .state
                    .network_application
                    .lock()
                    .map_err(|_| RemoteError::Unavailable)? = crate::settings::NetworkApplication {
                    phase: NetworkApplicationPhase::Failed,
                    revision: None,
                    generation: None,
                    error: Some(error),
                };
                self.state.store.touch();
                Err(error)
            }
        }
    }
    pub async fn report_network_change(&self, snapshot: PlatformNetworkSnapshot) -> Result<u64> {
        snapshot.validate()?;
        let sequence = snapshot.sequence;
        {
            let mut facts = self
                .state
                .network_facts
                .lock()
                .map_err(|_| RemoteError::Unavailable)?;
            if facts
                .as_ref()
                .is_some_and(|previous| previous.sequence >= sequence)
            {
                return Ok(sequence);
            }
            *facts = Some(snapshot);
        }
        self.network_interfaces_changed();
        let network = self.network()?;
        network.refresh_local_discovery().await?;
        network.network_change().await?;
        wake_controllers(&self.controllers);
        Ok(sequence)
    }
    pub async fn close(&self) -> Result<()> {
        let mut lifecycle = self.network.transition.lock().await;
        let _previous = lifecycle.finish_pending().await?;
        let state = self.state.clone();
        let network_owner = self.network.current.clone();
        let controllers = self.controllers.clone();
        lifecycle.pending = Some(tokio::spawn(async move {
            let old = {
                let mut access = state
                    .access
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner());
                access.closed = true;
                access.generation = None;
                *state
                    .network_application
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()) =
                    crate::settings::NetworkApplication::default();
                wake_controllers(&controllers);
                access.pairing.invalidate(PairingPhase::Disconnected);
                state.store.touch();
                network_owner
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .take()
            };
            if let Some(old) = old {
                old.close().await?;
            }
            let tasks = std::mem::take(
                &mut *state
                    .tasks
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner()),
            );
            for task in tasks {
                let _ = task.await;
            }
            Ok(())
        }));
        lifecycle
            .finish_pending()
            .await?
            .ok_or(RemoteError::Unavailable)?
    }
}
impl Drop for RemoteAccessService {
    fn drop(&mut self) {
        if let Ok(mut access) = self.state.access.lock() {
            access.closed = true;
            access.generation = None;
            access.pairing.invalidate(PairingPhase::Disconnected);
        }
        if let Ok(mut network) = self.network.current.lock()
            && let Some(network) = network.take()
        {
            let _ = network.stop();
        }
    }
}

fn wake_controllers(controllers: &Mutex<std::collections::BTreeMap<String, Arc<Controller>>>) {
    if let Ok(controllers) = controllers.lock() {
        for controller in controllers.values() {
            controller.network_changed();
        }
    }
}

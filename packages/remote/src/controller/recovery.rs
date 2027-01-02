use super::*;
use std::collections::HashSet;
use tokio::{sync::watch, task::JoinHandle};

const ROUTE_PROBE_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, PartialEq, Eq, Serialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum ControllerPhase {
    Disconnected,
    Suspended,
    Discovering,
    Connecting,
    Connected,
    Recovering,
    Blocked,
}

#[derive(Clone, Serialize, uniffi::Record)]
pub struct ControllerStatus {
    pub peer_id: String,
    pub phase: ControllerPhase,
    pub selected: bool,
    pub foreground: bool,
    pub paused: bool,
    pub intent_revision: u64,
    pub connection_epoch: u64,
    pub via_device_ids: Vec<String>,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
    #[serde(default)]
    #[uniffi(default = None)]
    pub failure_class: Option<velune_application_api::FailureClass>,
}
struct Intent {
    selected: bool,
    foreground: bool,
    paused: bool,
    blocked: bool,
    revision: u64,
    phase: ControllerPhase,
    error: Option<RemoteError>,
}
pub(super) struct Recovery {
    intent: Mutex<Intent>,
    wake: watch::Sender<u64>,
    task: Mutex<Option<JoinHandle<()>>>,
    active: Mutex<HashSet<RequestId>>,
}
impl Recovery {
    pub(super) fn new(paused: bool) -> Self {
        Self {
            intent: Mutex::new(Intent {
                selected: false,
                foreground: true,
                paused,
                blocked: false,
                revision: 0,
                phase: ControllerPhase::Disconnected,
                error: None,
            }),
            wake: watch::channel(0).0,
            task: Mutex::new(None),
            active: Mutex::default(),
        }
    }
}
// 请求先持久化再发送。当前的调用负责等待和确认，在此期间恢复循环
// 不应抢先查询刚记下的 ID。调用被取消时，持久记录仍交给恢复循环。
pub(super) struct ActiveCall<'a> {
    recovery: &'a Recovery,
    id: &'a RequestId,
}
impl Recovery {
    pub(super) fn track<'a>(&'a self, id: &'a RequestId) -> Result<ActiveCall<'a>> {
        self.active
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .insert(id.clone());
        Ok(ActiveCall { recovery: self, id })
    }
}
impl Drop for ActiveCall<'_> {
    fn drop(&mut self) {
        if let Ok(mut active) = self.recovery.active.lock() {
            active.remove(self.id);
        }
    }
}
impl Drop for Recovery {
    fn drop(&mut self) {
        if let Ok(task) = self.task.get_mut()
            && let Some(task) = task.take()
        {
            task.abort();
        }
    }
}
impl Controller {
    pub fn status(&self) -> Result<ControllerStatus> {
        let intent = self
            .recovery
            .intent
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        let (connection_epoch, via_device_ids) = {
            let connection = self
                .connection
                .lock()
                .map_err(|_| RemoteError::Unavailable)?;
            (
                connection.epoch,
                connection
                    .client
                    .as_ref()
                    .map_or_else(Vec::new, |client| client.via_device_ids()),
            )
        };
        Ok(ControllerStatus {
            peer_id: self.peer.clone(),
            phase: intent.phase,
            selected: intent.selected,
            foreground: intent.foreground,
            paused: intent.paused,
            intent_revision: intent.revision,
            connection_epoch,
            via_device_ids,
            error_code: intent.error.map(|error| error.code().into()),
            error_detail: intent.error.map(|error| error.to_string()),
            failure_class: intent.error.map(|error| error.class(false)),
        })
    }
    pub async fn connect(self: &Arc<Self>) -> Result<()> {
        let owner = self.owner()?;
        let started_in_foreground = {
            let access = owner.state.access()?;
            if access.closed {
                return Err(RemoteError::Closed);
            }
            if owner.state.store.contact(&self.peer)?.paused {
                return Err(RemoteError::Closed);
            }
            let mut intent = self
                .recovery
                .intent
                .lock()
                .map_err(|_| RemoteError::Unavailable)?;
            if !intent.selected || intent.blocked {
                intent.blocked = false;
                intent.selected = true;
                intent.error = None;
                intent.phase = ControllerPhase::Connecting;
                intent.revision = intent.revision.wrapping_add(1);
                self.recovery.wake.send_replace(intent.revision);
            }
            intent.foreground
        };
        let budget = owner.network()?.timeout;
        let mut wake = self.recovery.wake.subscribe();
        self.start_recovery()?;
        tokio::time::timeout(budget, async {
            loop {
                let revision = {
                    let access = owner.state.access()?;
                    let intent = self
                        .recovery
                        .intent
                        .lock()
                        .map_err(|_| RemoteError::Unavailable)?;
                    if access.closed || intent.paused {
                        return Err(RemoteError::Closed);
                    }
                    if !intent.selected || (started_in_foreground && !intent.foreground) {
                        return Err(RemoteError::Unavailable);
                    }
                    *wake.borrow_and_update()
                };
                tokio::select! {
                    biased;
                    _ = wake.changed() => {}
                    result = self.connect_revision(revision) => {
                        if !wake.has_changed().unwrap_or(false) {
                            if result.is_ok() { self.schedule_outbox(); }
                            return result;
                        }
                    }
                }
            }
        })
        .await
        .map_err(|_| RemoteError::Timeout)?
    }
    pub fn set_enabled(self: &Arc<Self>, enabled: bool) -> Result<()> {
        let owner = self.owner()?;
        let contact = owner.state.store.contact(&self.peer)?;
        if !owner.state.store.is_member(&self.peer)? {
            return Err(RemoteError::Unauthorized);
        }
        if !enabled {
            return self.disconnect();
        }
        let access = owner.state.access()?;
        if access.closed {
            return Err(RemoteError::Closed);
        }
        owner.state.store.pause(&self.peer, false)?;
        let mut intent = self
            .recovery
            .intent
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        intent.paused = false;
        if !contact.hosts_sessions {
            intent.selected = false;
        }
        intent.blocked = false;
        intent.error = None;
        intent.revision = intent.revision.wrapping_add(1);
        intent.phase = if !intent.selected {
            ControllerPhase::Disconnected
        } else if !intent.foreground {
            ControllerPhase::Suspended
        } else if self.client().is_ok() {
            ControllerPhase::Connected
        } else {
            ControllerPhase::Recovering
        };
        self.recovery.wake.send_replace(intent.revision);
        drop(intent);
        drop(access);
        if contact.hosts_sessions {
            self.start_recovery()?;
        }
        Ok(())
    }
    pub fn disconnect(&self) -> Result<()> {
        let owner = self.owner()?;
        let _access = owner.state.access()?;
        owner.state.store.pause(&self.peer, true)?;
        if let Ok(network) = owner.network() {
            network.revoke_member(&self.peer);
        }
        let mut intent = self
            .recovery
            .intent
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        intent.paused = true;
        intent.phase = ControllerPhase::Disconnected;
        intent.error = None;
        intent.revision = intent.revision.wrapping_add(1);
        if let Some(client) = self
            .connection
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .client
            .take()
        {
            client.close();
        }
        self.recovery.wake.send_replace(intent.revision);
        Ok(())
    }
    pub fn set_activity(self: &Arc<Self>, selected: bool, foreground: bool) -> Result<()> {
        let owner = self.owner()?;
        let access = owner.state.access()?;
        if access.closed {
            return Err(RemoteError::Closed);
        }
        let mut intent = self
            .recovery
            .intent
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        if intent.selected != selected || intent.foreground != foreground {
            if selected && foreground {
                self.connection
                    .lock()
                    .map_err(|_| RemoteError::Unavailable)?
                    .next_route_probe = Instant::now();
            }
            intent.selected = selected;
            intent.foreground = foreground;
            intent.revision = intent.revision.wrapping_add(1);
            if intent.paused || !selected {
                intent.phase = ControllerPhase::Disconnected;
            } else if intent.blocked {
                intent.phase = ControllerPhase::Blocked;
            } else if !foreground {
                intent.phase = ControllerPhase::Suspended;
            } else if self.client().is_ok() {
                intent.phase = ControllerPhase::Connected;
            } else {
                intent.phase = ControllerPhase::Recovering;
            }
            self.recovery.wake.send_replace(intent.revision);
            owner.state.store.touch();
        }
        drop(intent);
        drop(access);
        self.start_recovery()
    }
    pub(crate) fn pairing_confirmed(&self) -> Result<()> {
        let mut intent = self
            .recovery
            .intent
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        intent.blocked = false;
        intent.error = None;
        intent.revision = intent.revision.wrapping_add(1);
        intent.phase = if intent.paused || !intent.selected {
            ControllerPhase::Disconnected
        } else if !intent.foreground {
            ControllerPhase::Suspended
        } else if self.client().is_ok() {
            ControllerPhase::Connected
        } else {
            ControllerPhase::Recovering
        };
        self.recovery.wake.send_replace(intent.revision);
        Ok(())
    }
    pub(crate) fn trust_revoked(&self) -> Result<()> {
        let mut intent = self
            .recovery
            .intent
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        intent.blocked = true;
        intent.error = Some(RemoteError::Unauthorized);
        intent.phase = ControllerPhase::Blocked;
        intent.revision = intent.revision.wrapping_add(1);
        if let Some(client) = self
            .connection
            .lock()
            .map_err(|_| RemoteError::Unavailable)?
            .client
            .take()
        {
            client.close();
        }
        self.recovery.wake.send_replace(intent.revision);
        Ok(())
    }
    pub(crate) fn network_changed(&self) {
        if let Ok(mut intent) = self.recovery.intent.lock() {
            if let Ok(mut connection) = self.connection.lock() {
                connection.next_route_probe = Instant::now();
            }
            intent.revision = intent.revision.wrapping_add(1);
            self.recovery.wake.send_replace(intent.revision);
            if let Ok(owner) = self.owner() {
                owner.state.store.touch();
            }
        }
    }
    fn start_recovery(self: &Arc<Self>) -> Result<()> {
        let mut task = self
            .recovery
            .task
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        if task.as_ref().is_none_or(JoinHandle::is_finished) {
            *task = Some(tokio::spawn(recover(
                Arc::downgrade(self),
                self.recovery.wake.subscribe(),
            )));
        }
        Ok(())
    }
    fn phase(&self, revision: u64, phase: ControllerPhase, error: Option<RemoteError>) {
        if let Ok(mut intent) = self.recovery.intent.lock()
            && intent.revision == revision
            && (intent.phase != phase || intent.error != error)
        {
            intent.phase = phase;
            if phase == ControllerPhase::Blocked {
                intent.blocked = true;
            }
            intent.error = error;
            if let Ok(owner) = self.owner() {
                owner.state.store.touch();
            }
        }
    }
    async fn connect_revision(&self, revision: u64) -> Result<()> {
        let _dial = self.dial.lock().await;
        {
            let intent = self
                .recovery
                .intent
                .lock()
                .map_err(|_| RemoteError::Unavailable)?;
            if intent.paused {
                return Err(RemoteError::Closed);
            }
            if intent.revision != revision {
                return Err(RemoteError::Unavailable);
            }
        }
        let owner = self.owner()?;
        if !owner.state.store.contact(&self.peer)?.hosts_sessions {
            if let Some(client) = self
                .connection
                .lock()
                .map_err(|_| RemoteError::Unavailable)?
                .client
                .take()
            {
                client.close();
            }
            return Err(RemoteError::Unauthorized);
        }
        let client = if let Ok(current) = self.client() {
            let probe = {
                let mut connection = self
                    .connection
                    .lock()
                    .map_err(|_| RemoteError::Unavailable)?;
                let now = Instant::now();
                if current.is_routed() && connection.next_route_probe <= now {
                    connection.next_route_probe = now + ROUTE_PROBE_INTERVAL;
                    true
                } else {
                    false
                }
            };
            if !probe {
                self.phase(revision, ControllerPhase::Connected, None);
                return Ok(());
            }
            match tokio::time::timeout(
                Duration::from_secs(1),
                owner.connect_direct_client(&self.peer, self.session.clone()),
            )
            .await
            {
                Ok(Ok(direct)) => Arc::new(direct),
                _ => {
                    self.phase(revision, ControllerPhase::Connected, None);
                    return Ok(());
                }
            }
        } else {
            Arc::new(
                owner
                    .connect_client(&self.peer, self.session.clone())
                    .await?,
            )
        };
        let access = owner.state.access()?;
        let intent = self
            .recovery
            .intent
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        let rejected = if access.closed || intent.paused {
            Some(RemoteError::Closed)
        } else if intent.revision != revision {
            Some(RemoteError::Unavailable)
        } else if !owner.state.store.contact(&self.peer)?.hosts_sessions {
            Some(RemoteError::Unauthorized)
        } else {
            None
        };
        if let Some(error) = rejected {
            client.close();
            return Err(error);
        }
        let descriptor = client.descriptor();
        owner.state.store.update_locator(
            &self.peer,
            descriptor.name.clone(),
            DeviceLocator {
                relay_urls: descriptor.relay_urls.clone(),
                direct_addresses: descriptor.direct_addresses.clone(),
                lookup_urls: descriptor.lookup_urls.clone(),
            },
        )?;
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        if let Some(old) = connection.client.replace(client) {
            old.close();
        }
        connection.epoch = connection.epoch.wrapping_add(1);
        connection.next_route_probe = Instant::now() + ROUTE_PROBE_INTERVAL;
        drop(connection);
        drop(intent);
        drop(access);
        owner.state.store.touch();
        self.phase(revision, ControllerPhase::Connected, None);
        Ok(())
    }
    async fn reconcile_pending(&self) -> Result<()> {
        let owner = self.owner()?;
        let request_ids = {
            let active = self
                .recovery
                .active
                .lock()
                .map_err(|_| RemoteError::Unavailable)?;
            let mut ids = owner.state.store.pending_request_ids(
                &self.peer,
                &[
                    PendingStatus::Recorded,
                    PendingStatus::Running,
                    PendingStatus::TransportFailed,
                ],
            )?;
            ids.retain(|id| !active.contains(id));
            ids
        };
        drop(owner);
        for id in request_ids {
            match self.query(id).await {
                Ok(_) | Err(RemoteError::ServerRestarted) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
async fn recover(controller: Weak<Controller>, mut wake: watch::Receiver<u64>) {
    let mut failures = 0u32;
    loop {
        let Some(current) = controller.upgrade() else {
            return;
        };
        let Ok(owner) = current.owner() else {
            return;
        };
        if !owner.state.access().is_ok_and(|access| !access.closed) {
            return;
        }
        drop(owner);
        let Ok(status) = current.status() else {
            return;
        };
        let active = status.selected
            && status.foreground
            && !status.paused
            && status.phase != ControllerPhase::Blocked;
        let revision = status.intent_revision;
        if active {
            let initial = current.client().is_err();
            current.phase(
                revision,
                if failures > 0 {
                    ControllerPhase::Recovering
                } else if initial {
                    ControllerPhase::Discovering
                } else {
                    ControllerPhase::Connected
                },
                None,
            );
            let result = tokio::select! {
                biased;
                changed=wake.changed()=>{ if changed.is_err(){return;} continue; },
                result=async { current.connect_revision(revision).await?; current.schedule_outbox(); current.reconcile_pending().await }=>result,
            };
            match result {
                Ok(()) => failures = 0,
                Err(error) => {
                    failures = failures.saturating_add(1);
                    let phase = if matches!(
                        error,
                        RemoteError::Unauthorized
                            | RemoteError::PeerMismatch
                            | RemoteError::Protocol
                            | RemoteError::IncompatibleVersion
                            | RemoteError::ApplicationWireMismatch { .. }
                            | RemoteError::ApplicationWireUnreported { .. }
                    ) {
                        ControllerPhase::Blocked
                    } else {
                        ControllerPhase::Recovering
                    };
                    current.phase(revision, phase, Some(error));
                }
            }
        }
        let jitter_seed = current.peer.bytes().fold(0u64, |seed, byte| {
            seed.wrapping_mul(31).wrapping_add(u64::from(byte))
        });
        drop(current);
        let delay = recovery_delay(active, failures);
        let jitter = if failures > 0 {
            jitter_seed.wrapping_add(u64::from(failures.wrapping_mul(73))) % 200
        } else {
            0
        };
        tokio::select! {
            _=tokio::time::sleep(Duration::from_millis((delay.as_millis() as u64+jitter).min(15_000)))=>{},
            changed=wake.changed()=>{ if changed.is_err(){return;} failures=0; },
        }
    }
}

fn recovery_delay(active: bool, failures: u32) -> Duration {
    use backon::BackoffBuilder;
    if !active {
        return Duration::from_secs(1);
    }
    backon::ExponentialBuilder::new()
        .with_max_delay(Duration::from_secs(15))
        .with_max_times(5)
        .build()
        .nth(failures.saturating_sub(1).min(4) as usize)
        .expect("the capped sequence provides five delays")
}

#[test]
fn recovery_delay_preserves_active_schedule_and_inactive_wake_interval() {
    assert_eq!(
        (0..8)
            .map(|attempt| recovery_delay(true, attempt).as_secs())
            .collect::<Vec<_>>(),
        [1, 1, 2, 4, 8, 15, 15, 15]
    );
    assert_eq!(recovery_delay(false, u32::MAX), Duration::from_secs(1));
    assert_eq!(recovery_delay(true, 0), Duration::from_secs(1));
    assert_eq!(recovery_delay(true, u32::MAX), Duration::from_secs(15));
}

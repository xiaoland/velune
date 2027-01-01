use crate::service::NetworkChange;
use crate::*;
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayCredential {
    pub url: String,
    pub bearer_token: String,
}
impl std::fmt::Debug for RelayCredential {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RelayCredential([REDACTED])")
    }
}
#[derive(Clone, Deserialize, Serialize, uniffi::Enum)]
pub enum CredentialEdit {
    Keep,
    Set { value: String },
    Remove,
}
#[derive(Clone, Deserialize, Serialize, uniffi::Record)]
pub struct RelayCredentialEdit {
    pub url: String,
    pub credential: CredentialEdit,
}

#[derive(Clone)]
pub struct NetworkSettingsUpdate {
    pub expected_revision: u64,
    pub config: EndpointConfig,
    pub credentials: Vec<RelayCredentialEdit>,
    pub restore_lookup_urls: Vec<String>,
}
#[derive(Clone, Serialize, uniffi::Record)]
pub struct RelayCredentialSummary {
    pub url: String,
    pub configured: bool,
}
#[derive(Clone, Serialize, uniffi::Record)]
pub struct NetworkSettingsSummary {
    pub revision: u64,
    pub relay: RelayConfig,
    pub discovery: DiscoveryConfig,
    pub local_discovery: bool,
    pub path_policy: PathPolicy,
    pub bind_addresses: Vec<std::net::SocketAddr>,
    pub request_timeout_ms: u64,
    pub credentials: Vec<RelayCredentialSummary>,
    pub withdrawn_lookup_urls: Vec<String>,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum NetworkApplicationPhase {
    Unapplied,
    Applying,
    Applied,
    Failed,
}
#[derive(Clone, Serialize, uniffi::Record)]
pub struct NetworkState {
    pub saved: Option<NetworkSettingsSummary>,
    pub phase: NetworkApplicationPhase,
    pub applied_revision: Option<u64>,
    pub generation: Option<u64>,
    pub error_code: Option<String>,
    pub facilities: Vec<FacilityStatus>,
    pub relay_candidates: Vec<RelayCandidateStatus>,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum FacilityKind {
    HomeRelay,
    Lookup,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum FacilityReachability {
    Unknown,
    Connecting,
    Reachable,
    Unavailable,
    AuthenticationDenied,
}
#[derive(Clone, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct FacilityStatus {
    pub kind: FacilityKind,
    pub url: String,
    pub reachability: FacilityReachability,
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum RelayCandidateSource {
    BuiltIn,
    Added,
}
#[derive(Clone, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct RelayCandidateStatus {
    pub url: String,
    pub source: RelayCandidateSource,
    pub enabled: bool,
    pub credential_configured: bool,
    pub reachability: FacilityReachability,
}
#[derive(Clone, Copy)]
pub(crate) struct NetworkApplication {
    pub phase: NetworkApplicationPhase,
    pub revision: Option<u64>,
    pub generation: Option<u64>,
    pub error: Option<RemoteError>,
}
impl Default for NetworkApplication {
    fn default() -> Self {
        Self {
            phase: NetworkApplicationPhase::Unapplied,
            revision: None,
            generation: None,
            error: None,
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredNetworkSettings {
    version: u16,
    pub revision: u64,
    pub config: EndpointConfig,
    pub withdrawn_lookup_urls: std::collections::BTreeSet<String>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredNetworkSettingsV1 {
    version: u16,
    revision: u64,
    config: EndpointConfigV1,
    withdrawn_lookup_urls: std::collections::BTreeSet<String>,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
enum RelayConfigV1 {
    Disabled,
    DevelopmentPublic,
    Custom { urls: Vec<String> },
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EndpointConfigV1 {
    relay: RelayConfigV1,
    relay_credentials: Vec<RelayCredential>,
    local_discovery: bool,
    path_policy: PathPolicy,
    discovery: DiscoveryConfig,
    bind_addresses: Vec<std::net::SocketAddr>,
    request_timeout: std::time::Duration,
}
pub(crate) struct SettingsStore {
    path: Option<PathBuf>,
    value: Mutex<Option<StoredNetworkSettings>>,
}
impl SettingsStore {
    #[cfg(test)]
    pub(crate) fn memory() -> Self {
        Self {
            path: None,
            value: Mutex::new(None),
        }
    }
    pub(crate) fn open(state_path: &Path) -> Result<Self> {
        let path = private_settings_path(state_path)?;
        let value = match crate::identity::read_private(&path) {
            Ok(bytes) => {
                let raw: serde_json::Value =
                    serde_json::from_slice(&bytes).map_err(|_| RemoteError::StateStorage)?;
                let version = raw
                    .get("version")
                    .and_then(serde_json::Value::as_u64)
                    .ok_or(RemoteError::StateStorage)?;
                let stored = match version {
                    2 => {
                        let stored: StoredNetworkSettings = serde_json::from_value(raw.clone())
                            .map_err(|_| RemoteError::StateStorage)?;
                        if serde_json::to_value(&stored).map_err(|_| RemoteError::StateStorage)?
                            != raw
                        {
                            return Err(RemoteError::StateStorage);
                        }
                        stored
                    }
                    1 => {
                        let legacy: StoredNetworkSettingsV1 =
                            serde_json::from_value(raw.clone())
                                .map_err(|_| RemoteError::StateStorage)?;
                        if serde_json::to_value(&legacy).map_err(|_| RemoteError::StateStorage)?
                            != raw
                        {
                            return Err(RemoteError::StateStorage);
                        }
                        let stored = legacy.upgrade()?;
                        validate_stored(&stored)?;
                        crate::store::backup_state(&path, &bytes, 1)?;
                        let upgraded =
                            serde_json::to_vec(&stored).map_err(|_| RemoteError::StateStorage)?;
                        crate::identity::atomic_write(&path, &upgraded)
                            .map_err(|_| RemoteError::StateStorage)?;
                        stored
                    }
                    _ => return Err(RemoteError::StateStorage),
                };
                if stored.version != 2 || stored.revision == 0 {
                    return Err(RemoteError::StateStorage);
                }
                validate_stored(&stored)?;
                Some(stored)
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && std::fs::symlink_metadata(&path)
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
            {
                None
            }
            Err(_) => return Err(RemoteError::StateStorage),
        };
        Ok(Self {
            path: Some(path),
            value: Mutex::new(value),
        })
    }
    pub(crate) fn get(&self) -> Result<Option<StoredNetworkSettings>> {
        Ok(self
            .value
            .lock()
            .map_err(|_| RemoteError::StateStorage)?
            .clone())
    }
    pub(crate) fn save(
        &self,
        config: EndpointConfig,
        expected: Option<u64>,
        restore: &[String],
    ) -> Result<StoredNetworkSettings> {
        let mut current = self.value.lock().map_err(|_| RemoteError::StateStorage)?;
        let revision = current.as_ref().map_or(0, |settings| settings.revision);
        if expected.is_some_and(|expected| expected != revision) {
            return Err(RemoteError::ConfigurationConflict);
        }
        let mut withdrawn = current
            .as_ref()
            .map(|settings| settings.withdrawn_lookup_urls.clone())
            .unwrap_or_default();
        let next_urls = configured_lookup_urls(&config.discovery);
        if let Some(previous) = current.as_ref() {
            for url in configured_lookup_urls(&previous.config.discovery) {
                if !next_urls.contains(&url) {
                    withdrawn.insert(url);
                }
            }
        }
        for url in next_urls.iter().chain(restore.iter()) {
            withdrawn.remove(url);
        }
        if withdrawn.len() > 1024 {
            return Err(RemoteError::Capacity);
        }
        if let Some(current) = current.as_ref()
            && current.config == config
            && current.withdrawn_lookup_urls == withdrawn
        {
            return Ok(current.clone());
        }
        let settings = StoredNetworkSettings {
            version: 2,
            revision: revision.checked_add(1).ok_or(RemoteError::Capacity)?,
            config,
            withdrawn_lookup_urls: withdrawn,
        };
        if let Some(path) = &self.path {
            let bytes = serde_json::to_vec(&settings).map_err(|_| RemoteError::StateStorage)?;
            if bytes.len() > 1024 * 1024 {
                return Err(RemoteError::Capacity);
            }
            crate::identity::atomic_write(path, &bytes).map_err(|_| RemoteError::StateStorage)?;
        }
        *current = Some(settings.clone());
        Ok(settings)
    }
    pub(crate) fn prepare(
        &self,
        update: NetworkSettingsUpdate,
    ) -> Result<(EndpointConfig, u64, Vec<String>)> {
        let current = self.get()?;
        let revision = current.as_ref().map_or(0, |settings| settings.revision);
        if revision != update.expected_revision {
            return Err(RemoteError::ConfigurationConflict);
        }
        let mut config = update.config;
        if !config.relay_credentials.is_empty() {
            return Err(RemoteError::Configuration);
        }
        config.relay_credentials.clear();
        let mut seen = std::collections::BTreeSet::new();
        for entry in update.credentials {
            let url = canonical_relay_url(&entry.url)?.to_string();
            if !seen.insert(url.clone()) {
                return Err(RemoteError::Configuration);
            }
            let token = match entry.credential {
                CredentialEdit::Keep => current
                    .as_ref()
                    .and_then(|settings| {
                        settings
                            .config
                            .relay_credentials
                            .iter()
                            .find(|credential| credential.url == url)
                    })
                    .map(|credential| credential.bearer_token.clone())
                    .ok_or(RemoteError::Configuration)?,
                CredentialEdit::Set { value } => value,
                CredentialEdit::Remove => continue,
            };
            config.relay_credentials.push(RelayCredential {
                url,
                bearer_token: token,
            });
        }
        crate::endpoint::validate_config(&config)?;
        if update.restore_lookup_urls.len() > 1024 {
            return Err(RemoteError::Capacity);
        }
        let restore = update
            .restore_lookup_urls
            .iter()
            .map(|url| crate::endpoint::validate_relay_url(url).map(|url| url.to_string()))
            .collect::<Result<_>>()?;
        Ok((config, revision, restore))
    }
}
pub(crate) fn private_settings_path(state_path: &Path) -> Result<PathBuf> {
    let name = state_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(RemoteError::StateStorage)?;
    Ok(state_path.with_file_name(format!("{name}.network-private.json")))
}
impl StoredNetworkSettings {
    pub(crate) fn summary(&self) -> NetworkSettingsSummary {
        NetworkSettingsSummary {
            revision: self.revision,
            withdrawn_lookup_urls: self.withdrawn_lookup_urls.iter().cloned().collect(),
            relay: self.config.relay.clone(),
            discovery: self.config.discovery.clone(),
            local_discovery: self.config.local_discovery,
            path_policy: self.config.path_policy,
            bind_addresses: self.config.bind_addresses.clone(),
            request_timeout_ms: self.config.request_timeout.as_millis() as u64,
            credentials: self
                .config
                .relay_credentials
                .iter()
                .map(|credential| RelayCredentialSummary {
                    url: credential.url.clone(),
                    configured: true,
                })
                .collect(),
        }
    }

    fn relay_candidates(&self, facilities: &[FacilityStatus]) -> Vec<RelayCandidateStatus> {
        let status = |url: &str| {
            facilities
                .iter()
                .find(|facility| facility.kind == FacilityKind::HomeRelay && facility.url == url)
                .map_or(FacilityReachability::Unknown, |facility| {
                    facility.reachability
                })
        };
        let credential_configured = |url: &str| {
            self.config
                .relay_credentials
                .iter()
                .any(|credential| credential.url == url)
        };
        let mut candidates = Vec::new();
        candidates.extend(
            crate::endpoint::built_in_relay_urls()
                .into_iter()
                .map(|url| RelayCandidateStatus {
                    reachability: if self.config.relay.built_in {
                        status(&url)
                    } else {
                        FacilityReachability::Unknown
                    },
                    enabled: self.config.relay.built_in,
                    credential_configured: credential_configured(&url),
                    url,
                    source: RelayCandidateSource::BuiltIn,
                }),
        );
        candidates.extend(
            self.config
                .relay
                .urls
                .iter()
                .cloned()
                .map(|url| RelayCandidateStatus {
                    reachability: status(&url),
                    enabled: true,
                    credential_configured: credential_configured(&url),
                    url,
                    source: RelayCandidateSource::Added,
                }),
        );
        candidates
    }
}

impl StoredNetworkSettingsV1 {
    fn upgrade(self) -> Result<StoredNetworkSettings> {
        let relay = match self.config.relay {
            RelayConfigV1::Disabled => RelayConfig {
                built_in: false,
                urls: Vec::new(),
            },
            RelayConfigV1::DevelopmentPublic => RelayConfig {
                built_in: true,
                urls: Vec::new(),
            },
            RelayConfigV1::Custom { urls } => RelayConfig {
                built_in: false,
                urls,
            },
        };
        let config = normalize_config(EndpointConfig {
            relay,
            relay_credentials: self.config.relay_credentials,
            local_discovery: self.config.local_discovery,
            path_policy: self.config.path_policy,
            discovery: self.config.discovery,
            bind_addresses: self.config.bind_addresses,
            request_timeout: self.config.request_timeout,
        })?;
        Ok(StoredNetworkSettings {
            version: 2,
            revision: self.revision,
            config,
            withdrawn_lookup_urls: self.withdrawn_lookup_urls,
        })
    }
}

fn validate_stored(stored: &StoredNetworkSettings) -> Result<()> {
    crate::endpoint::validate_config(&stored.config)?;
    if stored.withdrawn_lookup_urls.len() > 1024 {
        return Err(RemoteError::StateStorage);
    }
    for url in &stored.withdrawn_lookup_urls {
        crate::endpoint::validate_relay_url(url)?;
    }
    Ok(())
}
pub fn canonical_relay_url(value: &str) -> Result<iroh::RelayUrl> {
    let url = crate::endpoint::validate_relay_url(value)?;
    if url.path() != "/" {
        return Err(RemoteError::Configuration);
    }
    Ok(url)
}
pub(crate) fn normalize_config(mut config: EndpointConfig) -> Result<EndpointConfig> {
    crate::endpoint::validate_config(&config)?;
    config.relay.urls = config
        .relay
        .urls
        .iter()
        .map(|url| canonical_relay_url(url).map(|url| url.to_string()))
        .collect::<Result<_>>()?;
    if let DiscoveryConfig::CustomPkarr { urls } = &mut config.discovery {
        *urls = urls
            .iter()
            .map(|url| crate::endpoint::validate_relay_url(url).map(|url| url.to_string()))
            .collect::<Result<_>>()?;
    }
    for credential in &mut config.relay_credentials {
        credential.url = canonical_relay_url(&credential.url)?.to_string();
    }
    Ok(config)
}
impl RemoteAccessService {
    pub fn network_state(&self) -> Result<NetworkState> {
        let stored = self.state.store.network_settings.get()?;
        let saved = stored.as_ref().map(StoredNetworkSettings::summary);
        let application = *self
            .state
            .network_application
            .lock()
            .map_err(|_| RemoteError::Unavailable)?;
        let facilities = self
            .network()
            .ok()
            .map(|network| network.facility_status())
            .transpose()?
            .unwrap_or_default();
        let relay_candidates = stored
            .as_ref()
            .map(|settings| settings.relay_candidates(&facilities))
            .unwrap_or_default();
        Ok(NetworkState {
            saved,
            phase: application.phase,
            applied_revision: application.revision,
            generation: application.generation,
            error_code: application.error.map(|error| error.code().into()),
            facilities,
            relay_candidates,
        })
    }
    pub async fn apply_network(&self, update: NetworkSettingsUpdate) -> Result<NetworkState> {
        let (config, revision, restore) = self.state.store.network_settings.prepare(update)?;
        self.configure_network(config, NetworkChange::Save(revision), restore)
            .await
    }
    pub async fn retry_network(&self) -> Result<NetworkState> {
        let saved = self
            .state
            .store
            .network_settings
            .get()?
            .ok_or(RemoteError::Configuration)?;
        self.configure_network(
            saved.config,
            NetworkChange::Retry(saved.revision),
            Vec::new(),
        )
        .await
    }
}

pub(crate) fn configured_lookup_urls(discovery: &DiscoveryConfig) -> Vec<String> {
    match discovery {
        DiscoveryConfig::None => Vec::new(),
        DiscoveryConfig::CustomPkarr { urls } => urls.clone(),
        DiscoveryConfig::DevelopmentPublic => vec![
            iroh::address_lookup::pkarr::N0_DNS_PKARR_RELAY_PROD.into(),
            iroh::address_lookup::pkarr::N0_DNS_PKARR_RELAY_STAGING.into(),
        ],
    }
}

#[cfg(test)]
mod persistence_tests {
    use super::*;

    fn legacy_settings(relay: RelayConfigV1) -> StoredNetworkSettingsV1 {
        let current = EndpointConfig::default();
        StoredNetworkSettingsV1 {
            version: 1,
            revision: 7,
            config: EndpointConfigV1 {
                relay,
                relay_credentials: current.relay_credentials,
                local_discovery: current.local_discovery,
                path_policy: current.path_policy,
                discovery: current.discovery,
                bind_addresses: current.bind_addresses,
                request_timeout: current.request_timeout,
            },
            withdrawn_lookup_urls: Default::default(),
        }
    }

    fn migrate_legacy_relay(relay: RelayConfigV1) -> (RelayConfig, Vec<u8>, Vec<u8>, Vec<u8>) {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("remote-state.json");
        let settings_path = private_settings_path(&state).unwrap();
        let source = serde_json::to_vec(&legacy_settings(relay)).unwrap();
        crate::identity::atomic_write(&settings_path, &source).unwrap();
        let store = SettingsStore::open(&state).unwrap();
        let migrated = store.get().unwrap().unwrap();
        let backup =
            settings_path.with_file_name("remote-state.json.network-private.before-v1.json");
        (
            migrated.config.relay,
            source,
            std::fs::read(backup).unwrap(),
            std::fs::read(settings_path).unwrap(),
        )
    }

    #[test]
    fn v1_relay_modes_migrate_without_expanding_the_enabled_set() {
        let (relay, source, backup, stored) =
            migrate_legacy_relay(RelayConfigV1::DevelopmentPublic);
        assert_eq!(
            relay,
            RelayConfig {
                built_in: true,
                urls: Vec::new()
            }
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&stored).unwrap()["version"],
            2
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&backup).unwrap()["version"],
            1
        );
        assert_eq!(backup, source);

        let custom_url = "https://relay.example.com/".to_string();
        let (relay, _, _, _) = migrate_legacy_relay(RelayConfigV1::Custom {
            urls: vec![custom_url.clone()],
        });
        assert_eq!(
            relay,
            RelayConfig {
                built_in: false,
                urls: vec![custom_url]
            }
        );

        let (relay, _, _, _) = migrate_legacy_relay(RelayConfigV1::Disabled);
        assert_eq!(
            relay,
            RelayConfig {
                built_in: false,
                urls: Vec::new()
            }
        );
    }

    #[test]
    fn relay_candidates_preserve_source_and_only_project_observed_status() {
        let custom = "https://relay.example.com/".to_string();
        let settings = StoredNetworkSettings {
            version: 2,
            revision: 1,
            config: EndpointConfig {
                relay: RelayConfig {
                    built_in: true,
                    urls: vec![custom.clone()],
                },
                ..EndpointConfig::default()
            },
            withdrawn_lookup_urls: Default::default(),
        };
        let candidates = settings.relay_candidates(&[FacilityStatus {
            kind: FacilityKind::HomeRelay,
            url: custom.clone(),
            reachability: FacilityReachability::AuthenticationDenied,
        }]);
        assert_eq!(
            candidates.len(),
            crate::endpoint::built_in_relay_urls().len() + 1
        );
        assert!(
            candidates
                .iter()
                .filter(|candidate| candidate.source == RelayCandidateSource::BuiltIn)
                .all(|candidate| candidate.enabled
                    && candidate.reachability == FacilityReachability::Unknown)
        );
        assert!(candidates.iter().any(|candidate| {
            candidate.source == RelayCandidateSource::Added
                && candidate.url == custom
                && candidate.reachability == FacilityReachability::AuthenticationDenied
        }));
    }

    #[test]
    fn unknown_nested_network_settings_are_rejected_without_rewrite() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("remote-state.json");
        let settings_path = private_settings_path(&state).unwrap();
        let mut value = serde_json::to_value(StoredNetworkSettings {
            version: 2,
            revision: 1,
            config: EndpointConfig::default(),
            withdrawn_lookup_urls: Default::default(),
        })
        .unwrap();
        value["config"]["future"] = serde_json::json!("retain");
        let bytes = serde_json::to_vec(&value).unwrap();
        crate::identity::atomic_write(&settings_path, &bytes).unwrap();
        assert!(SettingsStore::open(&state).is_err());
        assert_eq!(std::fs::read(settings_path).unwrap(), bytes);
    }
}

use super::super::{
    Error, Result,
    codex_history::{pages, rollout_metadata, thread_list_params, unlisted_child_updated_at},
    rpc::RpcClient,
};
use crate::{
    creation::{DataRetention, Retained},
    history::HistoryConfig,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

#[path = "codex_coverage.rs"]
mod coverage;
use coverage::{CoveredFile, VerifiedList};

const PROOF_SCHEMA_VERSION: u32 = 2;
static TEMP_FILE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub struct ActiveListIndex {
    state: Mutex<IndexState>,
    storage: Option<PathBuf>,
}

type Repair = Arc<OnceLock<Result<RepairedList>>>;

#[derive(Default)]
struct IndexState {
    loaded: bool,
    writable: bool,
    revision: u64,
    verified: Option<VerifiedList>,
    repair: Option<Repair>,
}

struct RepairedList {
    threads: Arc<Vec<Value>>,
    retention: DataRetention,
}

impl Default for ActiveListIndex {
    fn default() -> Self {
        Self {
            state: Mutex::new(IndexState {
                loaded: true,
                ..Default::default()
            }),
            storage: None,
        }
    }
}

impl ActiveListIndex {
    pub fn with_storage(path: PathBuf) -> Self {
        Self {
            state: Mutex::new(IndexState {
                writable: true,
                ..Default::default()
            }),
            storage: Some(path),
        }
    }

    pub fn supports(config: &HistoryConfig) -> bool {
        cfg!(unix)
            && config.kind == crate::version::RuntimeKind::Codex166
            && config.execution.is_local()
    }

    pub(super) fn prepare<'a>(&'a self, config: &'a HistoryConfig) -> Option<ActiveRead<'a>> {
        if !Self::supports(config) {
            return None;
        }
        let mut state = self.state.lock().ok()?;
        if !state.loaded {
            state.loaded = true;
            if let Some(path) = &self.storage {
                match load_persisted(path) {
                    LoadOutcome::Missing => {
                        state.writable = true;
                        state.verified = None;
                    }
                    LoadOutcome::Loaded(verified) => {
                        state.writable = true;
                        state.verified = Some(verified);
                    }
                    LoadOutcome::PreservedInvalid => {
                        state.writable = false;
                        state.verified = None;
                    }
                }
            }
        }
        let (revision, verified) = (state.revision, state.verified.clone());
        drop(state);
        Some(ActiveRead {
            index: self,
            revision,
            verified,
            config,
            config_hash: config_digest(config),
            before: Rollouts::capture(config).ok(),
        })
    }

    fn finish_repair(&self, verified: Option<VerifiedList>) -> Result<()> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| Error::new("Codex 活跃索引不可用"))?;
        state.revision = state.revision.wrapping_add(1);
        state.verified = verified;
        state.repair = None;
        if state.writable
            && let (Some(path), Some(verified)) = (&self.storage, &state.verified)
        {
            save_persisted(path, verified);
        }
        Ok(())
    }
}

pub(super) struct ActiveRead<'a> {
    index: &'a ActiveListIndex,
    revision: u64,
    verified: Option<VerifiedList>,
    config: &'a HistoryConfig,
    config_hash: [u8; 32],
    before: Option<Rollouts>,
}

impl ActiveRead<'_> {
    pub(super) fn matches_verified(&self) -> bool {
        self.verified.as_ref().is_some_and(|proof| {
            proof.config == self.config_hash
                && self
                    .before
                    .as_ref()
                    .is_some_and(|before| proof.matches_files(before))
        })
    }

    fn can_check_index(&self) -> bool {
        self.matches_verified()
            || self.verified.as_ref().is_some_and(|proof| {
                proof.config == self.config_hash
                    && !proof.indexed.is_empty()
                    && self.before.is_some()
            })
    }

    pub(super) fn warm(&mut self, spawn: impl FnOnce() -> Result<RpcClient>) -> Result<()> {
        loop {
            if self.can_check_index() {
                tracing::debug!(event = "codex_active_index", mode = "persisted");
                return Ok(());
            }
            if let Some(repair) = self.repair_slot()? {
                self.join_repair(&repair, || {
                    pages(&mut spawn()?, "thread/list", thread_list_params(false))
                })?;
                return Ok(());
            }
        }
    }

    pub(super) fn list_threads(
        &mut self,
        rpc: &mut RpcClient,
    ) -> Result<Retained<Arc<Vec<Value>>>> {
        loop {
            if self.can_check_index()
                && let Some((threads, current)) = self.indexed_threads(rpc)
                && self
                    .verified
                    .as_ref()
                    .is_some_and(|prior| prior.covers(&current))
            {
                let mut state = self
                    .index
                    .state
                    .lock()
                    .map_err(|_| Error::new("Codex 活跃索引不可用"))?;
                // A concurrent repair takes precedence over this read.
                if state.revision == self.revision && state.repair.is_none() {
                    if state.verified.as_ref() != Some(&current) {
                        if state.writable
                            && let Some(path) = &self.index.storage
                        {
                            save_persisted(path, &current);
                        }
                        state.verified = Some(current);
                        state.revision = state.revision.wrapping_add(1);
                    }
                    tracing::debug!(event = "codex_active_index", mode = "indexed");
                    return Ok(threads.map(Arc::new));
                }
            }
            if let Some(repair) = self.repair_slot()? {
                return self.join_repair(&repair, || {
                    pages(rpc, "thread/list", thread_list_params(false))
                });
            }
        }
    }

    fn indexed_threads(
        &mut self,
        rpc: &mut RpcClient,
    ) -> Option<(Retained<Vec<Value>>, VerifiedList)> {
        // A file notification may arrive before Codex publishes the corresponding
        // DB row. Only a change during this read warrants a second DB snapshot.
        // A stable gap still goes straight to the shared native repair.
        for _ in 0..2 {
            let mut params = thread_list_params(false);
            params["useStateDbOnly"] = json!(true);
            let threads = pages(rpc, "thread/list", params).ok()?;
            let proof = self.candidate(&threads, |id, parent| {
                unlisted_child_updated_at(rpc, id, parent).is_some()
            })?;
            let after = Rollouts::capture(self.config).ok()?;
            if proof.matches_files(&after) {
                return Some((threads, proof));
            }
            self.before = Some(after);
            // A missing previously published row is evidence of loss, even
            // when that same file is still being appended to.
            if !self.verified.as_ref()?.keeps_indexed_rows(&proof) {
                return None;
            }
        }
        None
    }

    fn repair_slot(&mut self) -> Result<Option<Repair>> {
        let mut state = self
            .index
            .state
            .lock()
            .map_err(|_| Error::new("Codex 活跃索引不可用"))?;
        if state.revision != self.revision {
            drop(state);
            *self = self
                .index
                .prepare(self.config)
                .ok_or_else(|| Error::new("Codex 活跃索引不可用"))?;
            return Ok(None);
        }
        state.verified = None;
        Ok(Some(
            state
                .repair
                .get_or_insert_with(|| Arc::new(OnceLock::new()))
                .clone(),
        ))
    }

    fn join_repair(
        &self,
        repair: &Repair,
        scan: impl FnOnce() -> Result<Retained<Vec<Value>>>,
    ) -> Result<Retained<Arc<Vec<Value>>>> {
        // The state lock is released before the scan or any wait on its result.
        match repair.get_or_init(|| self.finish_repair(scan())) {
            Ok(list) => Ok(Retained::from_parts(
                list.threads.clone(),
                list.retention.shared(),
            )),
            Err(error) => Err(Error {
                detail: error.detail.clone(),
                code: error.code,
                user_message: error.user_message.clone(),
                version_out_of_range: error.version_out_of_range.clone(),
            }),
        }
    }

    fn prove(&self, threads: &[Value]) -> Option<VerifiedList> {
        // A full native scan has already reconciled all child threads.
        let proof = self.candidate(threads, |_, _| true)?;
        proof
            .matches_files(&Rollouts::capture(self.config).ok()?)
            .then_some(proof)
    }

    fn candidate(
        &self,
        threads: &[Value],
        confirm_child: impl FnMut(&str, &str) -> bool,
    ) -> Option<VerifiedList> {
        // Keep the pre-read baseline even when a covered rollout continues growing.
        VerifiedList::from_list(
            self.config_hash,
            self.before.as_ref()?,
            threads,
            self.verified.as_ref(),
            confirm_child,
        )
    }

    fn finish_repair(&self, threads: Result<Retained<Vec<Value>>>) -> Result<RepairedList> {
        let verified = threads
            .as_ref()
            .ok()
            .and_then(|threads| self.prove(threads));
        self.index.finish_repair(verified)?;
        let (threads, retention) = threads?.into_parts();
        tracing::debug!(event = "codex_active_index", mode = "repaired");
        Ok(RepairedList {
            threads: Arc::new(threads),
            retention,
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PersistedProof {
    schema_version: u32,
    config_sha256: String,
    rollouts_sha256: String,
    result_sha256: String,
    #[serde(default)]
    indexed: BTreeMap<String, CoveredFile>,
}

enum LoadOutcome {
    Missing,
    Loaded(VerifiedList),
    PreservedInvalid,
}

fn load_persisted(path: &Path) -> LoadOutcome {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return LoadOutcome::Missing,
        Err(error) => {
            tracing::warn!(
                target: "velune_agent_runtime",
                event = "codex_active_index_load_failed",
                path = %path.display(),
                detail = %error
            );
            return LoadOutcome::PreservedInvalid;
        }
    };
    let proof: PersistedProof = match serde_json::from_slice(&bytes) {
        Ok(proof) => proof,
        Err(error) => {
            tracing::warn!(
                target: "velune_agent_runtime",
                event = "codex_active_index_load_failed",
                path = %path.display(),
                detail = %error
            );
            return LoadOutcome::PreservedInvalid;
        }
    };
    if proof.schema_version == 1 {
        return LoadOutcome::Missing;
    }
    if proof.schema_version != PROOF_SCHEMA_VERSION {
        tracing::warn!(
            target: "velune_agent_runtime",
            event = "codex_active_index_load_failed",
            path = %path.display(),
            schema_version = proof.schema_version,
            detail = "unsupported schema version"
        );
        return LoadOutcome::PreservedInvalid;
    }
    let (Some(config), Some(rollouts), Some(result)) = (
        hex_decode_32(&proof.config_sha256),
        hex_decode_32(&proof.rollouts_sha256),
        hex_decode_32(&proof.result_sha256),
    ) else {
        tracing::warn!(
            target: "velune_agent_runtime",
            event = "codex_active_index_load_failed",
            path = %path.display(),
            detail = "invalid sha256 hex digest"
        );
        return LoadOutcome::PreservedInvalid;
    };
    LoadOutcome::Loaded(VerifiedList {
        config,
        rollouts,
        result,
        indexed: proof.indexed,
    })
}

fn save_persisted(path: &Path, verified: &VerifiedList) {
    if let Err(error) = write_persisted(path, verified) {
        tracing::warn!(
            target: "velune_agent_runtime",
            event = "codex_active_index_save_failed",
            path = %path.display(),
            detail = %error
        );
    }
}

fn write_persisted(path: &Path, verified: &VerifiedList) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
        }
    }
    let proof = PersistedProof {
        schema_version: PROOF_SCHEMA_VERSION,
        config_sha256: hex_encode(&verified.config),
        rollouts_sha256: hex_encode(&verified.rollouts),
        result_sha256: hex_encode(&verified.result),
        indexed: verified.indexed.clone(),
    };
    let encoded = serde_json::to_vec(&proof).map_err(io::Error::other)?;
    let seq = TEMP_FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("index");
    let temp = path.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let write_result = (|| -> io::Result<()> {
        let mut file = options.open(&temp)?;
        file.write_all(&encoded)?;
        file.flush()?;
        drop(file);
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_result
}

fn hex_encode(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode_32(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    let (pairs, _) = bytes.as_chunks::<2>();
    for (slot, &[high, low]) in out.iter_mut().zip(pairs) {
        let high = hex_nibble(high)?;
        let low = hex_nibble(low)?;
        *slot = (high << 4) | low;
    }
    Some(out)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn hash_bytes(digest: &mut Sha256, bytes: &[u8]) {
    digest.update((bytes.len() as u64).to_le_bytes());
    digest.update(bytes);
}

fn hash_path(digest: &mut Sha256, path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        hash_bytes(digest, path.as_os_str().as_bytes());
    }
    #[cfg(not(unix))]
    {
        hash_bytes(digest, path.to_string_lossy().as_bytes());
    }
}

fn config_digest(config: &HistoryConfig) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(b"velune.codex_active_index.config.v1\0");
    hash_bytes(&mut digest, config.kind.id().as_bytes());
    hash_bytes(
        &mut digest,
        config.execution.target_identity_key().as_bytes(),
    );
    hash_path(&mut digest, &config.binary);
    hash_path(&mut digest, &config.node_binary);
    hash_path(&mut digest, &config.resources_directory);
    hash_path(&mut digest, &config.root);
    hash_path(&mut digest, &config.home);
    match &config.os_home {
        Some(os_home) => {
            digest.update([1]);
            hash_path(&mut digest, os_home);
        }
        None => digest.update([0]),
    }
    digest.finalize().into()
}

#[derive(PartialEq, Eq)]
struct Rollouts {
    binary: FileVersion,
    config: Option<FileVersion>,
    files: BTreeMap<PathBuf, FileVersion>,
}

impl Rollouts {
    #[cfg(test)]
    fn digest(&self) -> [u8; 32] {
        self.uncovered_digest(&BTreeMap::new()).unwrap()
    }

    fn capture(config: &HistoryConfig) -> io::Result<Self> {
        let binary = FileVersion::read(&config.binary)?;
        let configuration = if_present(|| FileVersion::read(&config.home.join("config.toml")))?;
        let sessions = config.home.join("sessions");
        let mut files = BTreeMap::new();
        if let Some(metadata) = if_present(|| fs::symlink_metadata(&sessions))? {
            if !metadata.is_dir() {
                return Err(io::ErrorKind::Unsupported.into());
            }
            let mut directories = vec![sessions];
            while let Some(directory) = directories.pop() {
                for entry in fs::read_dir(directory)? {
                    let entry = entry?;
                    let kind = entry.file_type()?;
                    let path = entry.path();
                    if kind.is_symlink() {
                        return Err(io::ErrorKind::Unsupported.into());
                    }
                    if kind.is_dir() {
                        directories.push(path);
                    } else {
                        files.insert(path, FileVersion::from_metadata(entry.metadata()?)?);
                    }
                }
            }
        }
        Ok(Self {
            binary,
            config: configuration,
            files,
        })
    }
}

fn if_present<T>(read: impl FnOnce() -> io::Result<T>) -> io::Result<Option<T>> {
    match read() {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(PartialEq, Eq)]
struct FileVersion {
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl FileVersion {
    fn hash_into(&self, digest: &mut Sha256) {
        digest.update(self.size.to_le_bytes());
        match self.modified.duration_since(UNIX_EPOCH) {
            Ok(delta) => {
                digest.update([0]);
                digest.update(delta.as_secs().to_le_bytes());
                digest.update(delta.subsec_nanos().to_le_bytes());
            }
            Err(error) => {
                let delta = error.duration();
                digest.update([1]);
                digest.update(delta.as_secs().to_le_bytes());
                digest.update(delta.subsec_nanos().to_le_bytes());
            }
        }
        #[cfg(unix)]
        {
            digest.update(self.identity.0.to_le_bytes());
            digest.update(self.identity.1.to_le_bytes());
            digest.update(self.identity.2.to_le_bytes());
            digest.update(self.identity.3.to_le_bytes());
        }
    }

    fn read(path: &Path) -> io::Result<Self> {
        Self::from_metadata(fs::metadata(path)?)
    }

    fn from_metadata(metadata: fs::Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if !metadata.is_file() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

#[cfg(all(test, unix))]
#[path = "codex_active_index_tests.rs"]
mod tests;

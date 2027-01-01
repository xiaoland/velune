//! Use native list metadata for visible threads. For omitted child threads
//! confirm only the ones that changed. Other unlisted files need an exact
//! snapshot from a repair.
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct VerifiedList {
    pub(super) config: [u8; 32],
    pub(super) rollouts: [u8; 32],
    pub(super) result: [u8; 32],
    pub(super) indexed: BTreeMap<String, CoveredFile>,
}

// Neither native IDs, names, nor rollout paths belong in the persisted proof.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct CoveredFile {
    thread: String,
    size: u64,
    version: String,
    identity: String,
    modified: SystemTime,
    compressed: bool,
    updated_at: Option<u64>,
}

fn file_key(path: &Path) -> String {
    let mut hash = Sha256::new();
    hash_path(&mut hash, path);
    hex_encode(&hash.finalize().into())
}

fn file_version(file: &FileVersion) -> String {
    let mut hash = Sha256::new();
    file.hash_into(&mut hash);
    hex_encode(&hash.finalize().into())
}

fn identity(file: &FileVersion) -> String {
    #[cfg(unix)]
    {
        let mut hash = Sha256::new();
        hash.update(file.identity.0.to_le_bytes());
        hash.update(file.identity.1.to_le_bytes());
        hex_encode(&hash.finalize().into())
    }
    #[cfg(not(unix))]
    unreachable!("active index only supported on Unix")
}

impl CoveredFile {
    fn new(id: &str, file: &FileVersion, compressed: bool, updated_at: Option<u64>) -> Self {
        Self {
            thread: hex_encode(&Sha256::digest(id.as_bytes()).into()),
            size: file.size,
            version: file_version(file),
            identity: identity(file),
            modified: file.modified,
            compressed,
            updated_at,
        }
    }

    fn accepts(&self, now: &Self) -> bool {
        if self.thread != now.thread || self.updated_at > now.updated_at {
            return false;
        }
        if self.compressed != now.compressed {
            // Codex retains both the logical JSONL path and mtime on repack.
            return self.modified == now.modified;
        }
        self.version == now.version
            || (!self.compressed && self.identity == now.identity && self.size < now.size)
    }
}

impl VerifiedList {
    pub(super) fn from_list(
        config: [u8; 32],
        files: &Rollouts,
        threads: &[Value],
        previous: Option<&Self>,
        mut confirm_child: impl FnMut(&str, &str) -> bool,
    ) -> Option<Self> {
        let mut indexed = BTreeMap::new();
        let mut other = BTreeSet::new();
        let mut seen = BTreeSet::new();
        for row in threads {
            let id = row["id"].as_str()?;
            if !seen.insert(id.to_owned()) {
                return None;
            }
            let path = row["path"].as_str().map(Path::new);
            if row["historyMode"] == "paginated"
                && let Some(path) = path
                && path.extension().is_some_and(|ext| ext == "jsonl")
                && let Some((file, compressed)) =
                    files.files.get(path).map(|file| (file, false)).or_else(|| {
                        files
                            .files
                            .get(&path.with_extension("jsonl.zst"))
                            .map(|file| (file, true))
                    })
                && let Some(updated_at) = row["updatedAt"].as_u64()
            {
                let covered = CoveredFile::new(id, file, compressed, Some(updated_at));
                if indexed.insert(file_key(path), covered).is_some() {
                    return None;
                }
            } else {
                // A DB-only row need not have a local file. Detect loss of
                // these identities independently of list order and read state.
                other.insert((id, path));
            }
        }
        // Local subagents keep writing even while omitted from thread/list.
        // A changed or newly encountered child needs native confirmation that
        // it still has the same parent and no visible preview. Never classify
        // a dropped top-level row as an unlisted child.
        for (path, file) in &files.files {
            if !path.extension().is_some_and(|ext| ext == "jsonl") {
                continue;
            }
            let key = file_key(path);
            if indexed.contains_key(&key) {
                continue;
            }
            if let Some(prior) = previous.and_then(|proof| proof.indexed.get(&key))
                && prior.updated_at.is_none()
                && prior.version == file_version(file)
            {
                indexed.insert(key, prior.clone());
                continue;
            }
            let Some(metadata) = rollout_metadata(path, false) else {
                continue;
            };
            let (Some(id), Some(parent)) = (
                metadata["id"].as_str(),
                metadata["source"]["subagent"]["thread_spawn"]["parent_thread_id"].as_str(),
            ) else {
                continue;
            };
            if !seen.insert(id.to_owned()) || !confirm_child(id, parent) {
                continue;
            }
            indexed.insert(key, CoveredFile::new(id, file, false, None));
        }
        let mut result = Sha256::new();
        for (id, path) in other {
            hash_bytes(&mut result, id.as_bytes());
            hash_path(&mut result, path.unwrap_or(Path::new("")));
        }
        Some(Self {
            config,
            rollouts: files.uncovered_digest(&indexed)?,
            result: result.finalize().into(),
            indexed,
        })
    }

    pub(super) fn matches_files(&self, files: &Rollouts) -> bool {
        files.uncovered_digest(&self.indexed) == Some(self.rollouts)
    }

    pub(super) fn covers(&self, next: &Self) -> bool {
        // New files can already have matching native rows. Dropped rows,
        // replacements, truncations and unindexed imports still require repair.
        self.config == next.config
            && self.rollouts == next.rollouts
            && self.result == next.result
            && self.keeps_indexed_rows(next)
    }

    pub(super) fn keeps_indexed_rows(&self, next: &Self) -> bool {
        self.indexed
            .iter()
            .all(|(key, prior)| next.indexed.get(key).is_some_and(|now| prior.accepts(now)))
    }
}

impl Rollouts {
    pub(super) fn uncovered_digest(
        &self,
        indexed: &BTreeMap<String, CoveredFile>,
    ) -> Option<[u8; 32]> {
        let mut digest = Sha256::new();
        digest.update(b"velune.codex_active_index.rollouts.v2\0");
        self.binary.hash_into(&mut digest);
        match &self.config {
            Some(config) => {
                digest.update([1]);
                config.hash_into(&mut digest);
            }
            None => digest.update([0]),
        }
        let mut matched = 0;
        for (path, file) in &self.files {
            let compressed = path.extension().is_some_and(|ext| ext == "zst");
            let logical = compressed.then(|| path.with_extension(""));
            let key = file_key(logical.as_deref().unwrap_or(path));
            if let Some(prior) = indexed.get(&key).filter(|r| r.compressed == compressed) {
                if prior.version != file_version(file)
                    && (compressed || prior.size >= file.size || prior.identity != identity(file))
                {
                    return None;
                }
                matched += 1;
            } else {
                hash_path(&mut digest, path);
                file.hash_into(&mut digest);
            }
        }
        (matched == indexed.len()).then(|| digest.finalize().into())
    }
}

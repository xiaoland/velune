use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use velune_application_api::runtime_catalog::{AgentRuntime, EnvironmentAuth};
use velune_application_api::{Failure, FailureClass};

const CREDENTIAL_DIRECTORY: &str = "runtime-environment-credentials";
const MAX_BEARER_BYTES: usize = 8192;
const MAX_CREDENTIAL_BYTES: u64 = 64 * 1024;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct CredentialTarget {
    endpoint_url: String,
    sandbox_id: String,
}

impl CredentialTarget {
    pub(super) fn for_spec(spec: &crate::config::RuntimeEnvironmentSpec) -> Option<Self> {
        match spec {
            crate::config::RuntimeEnvironmentSpec::CloudflareSandbox {
                endpoint_url,
                sandbox_id,
                ..
            } => Some(Self {
                endpoint_url: endpoint_url.clone(),
                sandbox_id: sandbox_id.clone(),
            }),
            _ => None,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredCredential {
    target: CredentialTarget,
    bearer: String,
}

pub(super) fn environment_credential_path(home: &Path, id: &str) -> PathBuf {
    home.join(CREDENTIAL_DIRECTORY)
        .join(credential_filename(id))
}

pub(super) fn load_environment_bearer(
    home: &Path,
    environment: &crate::config::AgentRuntime,
) -> Result<Option<String>, RuntimeError> {
    let Some(target) = CredentialTarget::for_spec(&environment.spec) else {
        return Ok(None);
    };
    read_scoped_credential(home, &environment.id, target)
}

pub(super) fn observe_environment_auth(home: &Path, environment: &AgentRuntime) -> EnvironmentAuth {
    match (
        &environment.spec,
        load_environment_bearer(home, environment),
    ) {
        (crate::config::RuntimeEnvironmentSpec::CloudflareSandbox { .. }, Ok(None)) => {
            EnvironmentAuth::Missing
        }
        (_, Ok(None)) => EnvironmentAuth::NotApplicable,
        (_, Ok(Some(_))) => EnvironmentAuth::Configured,
        (_, Err(error)) => EnvironmentAuth::Unavailable {
            cause: error.into(),
        },
    }
}

fn read_scoped_credential(
    home: &Path,
    id: &str,
    target: CredentialTarget,
) -> Result<Option<String>, RuntimeError> {
    let credential_path = environment_credential_path(home, id);
    let directory = credential_path.parent().expect("credential directory");
    if !checked_directory(directory).map_err(|error| match error {
        RuntimeError::Io(error, _) => credential_io_failure(error),
        _ => credential_failure(
            FailureClass::Defect,
            "environment_credential_directory_invalid",
            "运行环境凭据目录无效",
        ),
    })? {
        return Ok(None);
    }
    let metadata = match fs::symlink_metadata(&credential_path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(credential_io_failure(error)),
    };
    if !metadata.is_file() {
        return Err(credential_failure(
            FailureClass::Defect,
            "environment_credential_file_invalid",
            "运行环境凭据路径不是普通文件",
        ));
    }
    let too_large = || {
        credential_failure(
            FailureClass::Defect,
            "environment_credential_file_too_large",
            "运行环境凭据文件超过大小限制",
        )
    };
    if metadata.len() > MAX_CREDENTIAL_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    fs::File::open(credential_path)
        .map_err(credential_io_failure)?
        .take(MAX_CREDENTIAL_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(credential_io_failure)?;
    if bytes.len() as u64 > MAX_CREDENTIAL_BYTES {
        return Err(too_large());
    }
    let stored: StoredCredential = serde_json::from_slice(&bytes).map_err(|_| {
        credential_failure(
            FailureClass::Defect,
            "environment_credential_document_invalid",
            "运行环境凭据文件格式无效",
        )
    })?;
    if stored.target != target {
        return Ok(None);
    }
    validate_bearer(&stored.bearer).map_err(|_| {
        credential_failure(
            FailureClass::Defect,
            "environment_credential_bearer_invalid",
            "运行环境 Bearer 凭据格式无效",
        )
    })?;
    Ok(Some(stored.bearer))
}

fn credential_io_failure(error: std::io::Error) -> RuntimeError {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        credential_failure(
            FailureClass::Io,
            "environment_credential_permission_denied",
            "没有权限读取运行环境凭据",
        )
    } else {
        credential_failure(
            FailureClass::Io,
            "environment_credential_read_failed",
            "运行环境凭据文件读取失败",
        )
    }
}

fn credential_failure(class: FailureClass, code: &str, message: &str) -> RuntimeError {
    let mut failure = Failure::new(class, message);
    failure.code = code.into();
    failure.phase = "environment_auth_read".into();
    failure.into()
}

impl CoreRuntime {
    pub(super) fn environment_credential_path(&self, id: &str) -> PathBuf {
        environment_credential_path(&self.options.home_directory, id)
    }

    pub(super) fn load_environment_bearer(
        &self,
        environment: &crate::config::AgentRuntime,
    ) -> Result<Option<String>, RuntimeError> {
        load_environment_bearer(&self.options.home_directory, environment)
    }

    pub(super) fn store_environment_bearer(
        &self,
        environment: &crate::config::AgentRuntime,
        bearer: &str,
    ) -> Result<(), RuntimeError> {
        let target = CredentialTarget::for_spec(&environment.spec)
            .ok_or_else(|| RuntimeError::unsupported("此运行环境不使用 Bearer 凭据".into()))?;
        validate_bearer(bearer)?;
        let credential_path = self.environment_credential_path(&environment.id);
        let directory = credential_path.parent().expect("credential directory");
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.recursive(true).create(directory)?;
        if !checked_directory(directory)? {
            return Err(RuntimeError::invalid("运行环境凭据目录无效"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(windows)]
        velune_telemetry::protect_private_path(directory, true)?;
        let bytes = serde_json::to_vec(&StoredCredential {
            target,
            bearer: bearer.to_owned(),
        })
        .map_err(|_| RuntimeError::invalid("运行环境凭据无法写入"))?;
        if bytes.len() as u64 > MAX_CREDENTIAL_BYTES {
            return Err(RuntimeError::invalid("运行环境凭据超过大小上限"));
        }
        let temporary = credential_path.with_extension("json.tmp");
        remove_if_present(&temporary)?;
        if let Err(error) = commit_credential(&credential_path, &temporary, &bytes) {
            let _ = fs::remove_file(temporary);
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn remove_environment_bearer(&self, id: &str) -> Result<(), RuntimeError> {
        let path = self.environment_credential_path(id);
        if !checked_directory(path.parent().expect("credential directory"))? {
            return Ok(());
        }
        remove_if_present(&path.with_extension("json.tmp"))?;
        remove_if_present(&path)
    }
}

pub(super) fn recover_deleted_environment_credentials(
    home: &Path,
    catalog: &[crate::config::AgentRuntime],
) -> Result<(), RuntimeError> {
    let directory = home.join(CREDENTIAL_DIRECTORY);
    if !home.join("generic-config.json").is_file() || !checked_directory(&directory)? {
        return Ok(());
    }
    let active_files: BTreeSet<_> = catalog
        .iter()
        .filter(|environment| CredentialTarget::for_spec(&environment.spec).is_some())
        .map(|environment| credential_filename(&environment.id))
        .collect();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(filename) = name.to_str() else {
            continue;
        };
        let base = filename.strip_suffix(".tmp").unwrap_or(filename);
        let Some(digest) = base.strip_suffix(".json") else {
            continue;
        };
        let owned = digest.len() == 64
            && digest
                .bytes()
                .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'));
        if owned && entry.file_type()?.is_file() && !active_files.contains(base) {
            remove_if_present(&entry.path())?;
        }
    }
    Ok(())
}

fn credential_filename(id: &str) -> String {
    format!("{:x}.json", Sha256::digest(id.as_bytes()))
}

fn checked_directory(path: &Path) -> Result<bool, RuntimeError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(RuntimeError::invalid("运行环境凭据目录无效")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn commit_credential(path: &Path, temporary: &Path, bytes: &[u8]) -> Result<(), RuntimeError> {
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(temporary)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temporary, path)?;
    Ok(())
}

fn remove_if_present(path: &Path) -> Result<(), RuntimeError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn validate_bearer(bearer: &str) -> Result<(), RuntimeError> {
    if bearer.is_empty()
        || bearer.len() > MAX_BEARER_BYTES
        || !bearer.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(RuntimeError::invalid("Bearer 凭据格式无效"));
    }
    Ok(())
}

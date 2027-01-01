use crate::Error;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) struct Change {
    pub(crate) path: PathBuf,
    pub(crate) original: Vec<u8>,
    pub(crate) replacement: Vec<u8>,
}

pub(crate) fn prepare(home: &Path) -> Result<(), Error> {
    let mut changes = Vec::new();
    crate::composer::prepare_migration(home, &mut changes)?;
    crate::repository::prepare_migrations(home, &mut changes)?;
    if changes.is_empty() {
        return Ok(());
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let backup = home.join(format!("before-beta-migration-{stamp}"));
    let staging = home.join(format!(".before-beta-migration-{stamp}.tmp"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&staging)?;
    }
    #[cfg(not(unix))]
    fs::create_dir(&staging)?;
    let backup_result = (|| -> Result<(), Error> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&staging, fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(windows)]
        velune_telemetry::protect_private_path(&staging, true)?;
        for change in &changes {
            let target = staging.join(
                change
                    .path
                    .file_name()
                    .ok_or_else(|| Error::invalid("无法确定配置迁移的备份路径"))?,
            );
            write_new_private(&target, &change.original)?;
            if fs::read(&target)? != change.original {
                return Err(Error::invalid("迁移备份与原文件字节不一致；原文件保留"));
            }
        }
        #[cfg(unix)]
        fs::File::open(&staging)?.sync_all()?;
        fs::rename(&staging, backup)?;
        #[cfg(unix)]
        fs::File::open(home)?.sync_all()?;
        Ok(())
    })();
    if let Err(error) = backup_result {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }

    for change in &changes {
        atomic_write(&change.path, &change.replacement)?;
        #[cfg(unix)]
        fs::File::open(home)?.sync_all()?;
    }
    Ok(())
}

pub(crate) fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn only_known_json_keys(source: &Value, normalized: &Value) -> bool {
    match (source, normalized) {
        (Value::Object(source), Value::Object(normalized)) => source.iter().all(|(key, value)| {
            normalized
                .get(key)
                .is_some_and(|known| only_known_json_keys(value, known))
        }),
        (Value::Array(source), Value::Array(normalized)) => {
            source.len() == normalized.len()
                && source
                    .iter()
                    .zip(normalized)
                    .all(|(source, normalized)| only_known_json_keys(source, normalized))
        }
        _ => true,
    }
}

fn write_new_private(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    velune_telemetry::protect_private_path(path, false)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    let temp = path.with_file_name(format!(".{name}.beta-migrate.tmp"));
    let _ = fs::remove_file(&temp);
    write_new_private(&temp, bytes)?;
    fs::rename(&temp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests;

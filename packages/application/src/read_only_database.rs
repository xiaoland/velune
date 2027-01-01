//! Reads another application's live SQLite database without creating sidecars,
//! taking write locks or changing a byte of it.

use rusqlite::{Connection, OpenFlags};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

mod read_only_vfs;

pub(crate) fn read<T>(
    path: &Path,
    query: impl Fn(&Connection) -> rusqlite::Result<T>,
) -> Option<T> {
    let mut uri = url::Url::from_file_path(path).ok()?;
    let Some(stamp) = checkpoint_stamp(path) else {
        // The Unix VFS otherwise opens the WAL index read/write even for a read-only DB.
        uri.set_query(Some("mode=ro&readonly_shm=1"));
        return open(uri.as_str()).and_then(|db| query(&db)).ok();
    };
    // With no sidecars, read the checkpointed file and discard the result
    // if a writer was active.
    uri.set_query(Some("mode=ro&immutable=1"));
    let value = open(uri.as_str()).and_then(|db| query(&db)).ok()?;
    (checkpoint_stamp(path)? == stamp).then_some(value)
}

pub(crate) fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

fn checkpoint_stamp(path: &Path) -> Option<(u64, SystemTime)> {
    for suffix in ["-wal", "-shm", "-journal"] {
        if sidecar(path, suffix).try_exists().ok()? {
            return None;
        }
    }
    let metadata = path.metadata().ok()?;
    Some((metadata.len(), metadata.modified().ok()?))
}

fn open(uri: &str) -> rusqlite::Result<Connection> {
    let db = Connection::open_with_flags_and_vfs(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        read_only_vfs::name()?,
    )?;
    db.busy_timeout(Duration::ZERO)?;
    Ok(db)
}

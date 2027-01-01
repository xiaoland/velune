use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::net::UnixStream;

fn uid() -> u32 {
    // SAFETY: geteuid reads the calling process's effective user ID.
    unsafe { libc::geteuid() }
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "MCP 套接字不属于当前用户或权限不正确",
    )
}

pub fn default_socket() -> PathBuf {
    PathBuf::from(format!("/tmp/velune-mcp-{}/stdio.sock", uid()))
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .filter(|_| path.is_absolute() && path.file_name().is_some())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "MCP 套接字须使用绝对路径"))
}

fn check_directory(dir: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || metadata.uid() != uid() || metadata.mode() & 0o777 != 0o700 {
        return Err(denied());
    }
    Ok(())
}

fn check_socket(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.file_type().is_socket()
        || metadata.uid() != uid()
        || metadata.mode() & 0o777 != 0o600
    {
        return Err(denied());
    }
    Ok(())
}

pub fn check_peer(stream: &UnixStream) -> io::Result<()> {
    if stream.peer_cred()?.uid() != uid() {
        return Err(denied());
    }
    Ok(())
}

pub struct Socket {
    path: PathBuf,
    lock: File,
}

impl Socket {
    pub fn bind(path: PathBuf) -> io::Result<(Self, std::os::unix::net::UnixListener)> {
        let dir = parent(&path)?;
        match DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        check_directory(dir)?;
        let mut lock_path = path.as_os_str().to_owned();
        lock_path.push(".lock");
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(lock_path)?;
        lock.try_lock().map_err(|error| match error {
            fs::TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::AddrInUse,
                "另一个 Velune 宿主已使用该 MCP 套接字",
            ),
            fs::TryLockError::Error(error) => error,
        })?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_socket() && metadata.uid() == uid() => {
                fs::remove_file(&path)?;
            }
            Ok(_) => return Err(denied()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = std::os::unix::net::UnixListener::bind(&path)?;
        let socket = Self { path, lock };
        fs::set_permissions(&socket.path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok((socket, listener))
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        // Closing our descriptor alone can leave the lock alive until a
        // concurrently spawned child execs. Release only after unlinking.
        let _ = self.lock.unlock();
    }
}

pub async fn connect(path: &Path) -> io::Result<UnixStream> {
    check_directory(parent(path)?)?;
    check_socket(path)?;
    let stream = UnixStream::connect(path).await?;
    check_peer(&stream)?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarting_host_releases_ownership_even_with_an_inherited_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ipc/host.sock");
        let (host, listener) = Socket::bind(path.clone()).unwrap();
        // Model the descriptor in another thread's child between fork and exec.
        let inherited = host.lock.try_clone().unwrap();
        let conflict = Socket::bind(path.clone()).err().unwrap();
        assert_eq!(conflict.kind(), io::ErrorKind::AddrInUse);
        drop((listener, host));
        let replacement = Socket::bind(path).unwrap();
        drop((inherited, replacement));
    }
}

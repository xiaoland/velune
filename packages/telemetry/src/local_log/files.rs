use super::*;

fn check_type(meta: &std::fs::Metadata, directory: bool) -> io::Result<()> {
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(())
}

fn resolve_system_root(path: &Path) -> io::Result<Cow<'_, Path>> {
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "android"))]
    {
        use std::os::unix::fs::MetadataExt;

        // Only translate verified OS aliases. The caller still checks every
        // component of the resulting path, including the application directory.
        // iOS app containers are also reported under /var.
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        let aliases = [
            ("/var", "private/var"),
            ("/tmp", "private/tmp"),
            ("/etc", "private/etc"),
        ];
        // Android's isolated app mount namespace can expose user zero through
        // this root-owned link, even when the same path is a directory for adb.
        #[cfg(target_os = "android")]
        let aliases = [("/data/user/0", "/data/data")];

        for (alias, target) in aliases {
            let Ok(suffix) = path.strip_prefix(alias) else {
                continue;
            };
            if suffix.as_os_str().is_empty() {
                break;
            }
            let meta = std::fs::symlink_metadata(alias)?;
            if !meta.is_symlink() {
                break;
            }
            if meta.uid() != 0
                || std::fs::read_link(alias)?.as_os_str() != std::ffi::OsStr::new(target)
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            return Ok(Cow::Owned(Path::new("/").join(target).join(suffix)));
        }
    }
    Ok(Cow::Borrowed(path))
}

fn check_directory_chain(path: &Path) -> io::Result<()> {
    let mut prefix = PathBuf::new();
    for part in path.components() {
        if part == std::path::Component::ParentDir {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        prefix.push(part);
        if matches!(part, std::path::Component::Normal(_)) {
            check_type(&std::fs::symlink_metadata(&prefix)?, true)?;
        }
    }
    Ok(())
}

fn private_open(path: &Path, directory: bool, options: &OpenOptions) -> io::Result<File> {
    let resolved = resolve_system_root(path)?;
    let path = resolved.as_ref();
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    check_directory_chain(if directory { path } else { parent })?;
    match std::fs::symlink_metadata(path) {
        Ok(meta) => check_type(&meta, directory)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let file = options.open(path)?;
    let actual = file.metadata()?;
    check_type(&actual, directory)?;
    let named = std::fs::symlink_metadata(path)?;
    check_type(&named, directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // SAFETY: geteuid only reads the effective user ID.
        let uid = unsafe { libc::geteuid() };
        let valid = |m: &std::fs::Metadata| {
            m.dev() == named.dev()
                && m.ino() == named.ino()
                && m.uid() == uid
                && if directory {
                    m.nlink() > 0
                } else {
                    m.nlink() == 1
                }
        };
        if !valid(&actual) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mode = if directory { 0o700 } else { 0o600 };
        if actual.mode() & 0o7777 != mode {
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        let meta = file.metadata()?;
        if !valid(&meta) || meta.mode() & 0o7777 != mode {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    #[cfg(windows)]
    crate::windows_private::protect(path, directory)?;
    Ok(file)
}

pub(crate) fn read_log(path: &Path) -> io::Result<File> {
    private_open(path, false, &options())
}

fn private_dir(path: &Path) -> io::Result<File> {
    let mut opts = options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT
        opts.custom_flags(0x02000000 | 0x00200000);
    }
    private_open(path, true, &opts)
}

fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    options.read(true);
    options
}

pub(crate) fn lock_directory(directory: &Path) -> io::Result<File> {
    let lock = directory_lock_file(directory)?;
    lock.lock()?;
    Ok(lock)
}

fn directory_lock_file(directory: &Path) -> io::Result<File> {
    let _dir = private_dir(directory)?;
    let path = directory.join(".velune-log.lock");
    match private_open(&path, false, options().write(true).create_new(true)) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            private_open(&path, false, options().write(true))
        }
        other => other,
    }
}

pub(crate) fn logical_log_path(path: &Path) -> PathBuf {
    if path.extension().is_some_and(|ext| ext == "zlib") {
        path.with_extension("")
    } else {
        path.to_owned()
    }
}

pub(crate) fn read_archive(mut file: File) -> io::Result<Vec<u8>> {
    let mut compressed = Vec::new();
    Read::by_ref(&mut file)
        .take(FILE_BYTES + 1)
        .read_to_end(&mut compressed)?;
    if compressed.len() as u64 > FILE_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&compressed, FILE_BYTES as usize)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid diagnostic archive"))
}

pub(crate) fn ordered_logs(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let resolved = resolve_system_root(directory)?;
    let directory = resolved.as_ref();
    check_directory_chain(directory)?;
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("velune.")
            && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zlib"))
        {
            // A crash between archive publication and raw removal leaves the raw shard authoritative.
            if name.ends_with(".zlib") && logical_log_path(&entry.path()).exists() {
                continue;
            }
            read_log(&entry.path())?;
            files.push(entry.path());
        }
    }
    files.sort();
    Ok(files)
}

pub(super) enum JournalStart {
    RequireStorage,
    AllowOffline,
}

pub(super) struct LogFiles {
    directory: PathBuf,
    recover: bool,
    diagnostic: bool,
    retry_at: Option<Instant>,
    #[cfg(test)]
    fail_sync: bool,
}
impl LogFiles {
    pub(super) fn journal(directory: &Path, start: JournalStart) -> io::Result<Self> {
        if !directory.is_absolute() || directory.file_name().is_none() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut files = match Self::new(directory.into()) {
            Ok(files) => files,
            Err(_) if matches!(start, JournalStart::AllowOffline) => Self::cold(directory.into()),
            Err(error) => return Err(error),
        };
        files.recover = true;
        Ok(files)
    }

    pub(super) fn recovers_after_failure(&self) -> bool {
        self.recover
    }
    pub(super) fn awaiting_reopen(&self) -> bool {
        self.retry_at.is_some()
    }

    #[cfg(test)]
    pub(super) fn directory(&self) -> &Path {
        &self.directory
    }

    #[cfg(test)]
    pub(super) fn simulate_sync_failure(&mut self) {
        self.fail_sync = true;
    }

    fn cold(directory: PathBuf) -> Self {
        Self {
            directory,
            recover: true,
            diagnostic: false,
            retry_at: Some(Instant::now()),
            #[cfg(test)]
            fail_sync: false,
        }
    }

    pub(super) fn diagnostics(directory: PathBuf) -> io::Result<Self> {
        let mut files = Self::new(directory)?;
        files.diagnostic = true;
        Ok(files)
    }

    pub(super) fn new(directory: PathBuf) -> io::Result<Self> {
        let directory = match resolve_system_root(&directory)? {
            Cow::Borrowed(_) => directory,
            Cow::Owned(resolved) => resolved,
        };
        let parent = directory.parent().ok_or(io::ErrorKind::InvalidInput)?;
        check_directory_chain(parent)?;
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;

            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        match builder.create(&directory) {
            Ok(()) => {
                #[cfg(unix)]
                options().open(parent)?.sync_all()?;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
        // Do not block startup behind a different writer. Every write repeats
        // the private-file checks under the exclusive lock on the disk thread.
        let lock = directory_lock_file(&directory)?;
        match lock.try_lock() {
            Ok(()) => {
                ordered_logs(&directory)?;
            }
            Err(std::fs::TryLockError::WouldBlock) => (),
            Err(std::fs::TryLockError::Error(e)) => return Err(e),
        }
        Ok(Self {
            directory,
            recover: false,
            diagnostic: false,
            retry_at: None,
            #[cfg(test)]
            fail_sync: false,
        })
    }

    fn next_path(
        files: &[PathBuf],
        directory: &Path,
        now: time::OffsetDateTime,
    ) -> io::Result<PathBuf> {
        let last = files
            .last()
            .and_then(|path| path.file_name())
            .and_then(|name| name.to_str());
        let sequence = match last.and_then(|name| name.strip_prefix("velune.~")) {
            Some(suffix) => suffix
                .split('.')
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .and_then(|n| n.checked_add(1))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "local diagnostic sequence exhausted or invalid",
                    )
                })?,
            None => 0,
        };
        let name = format!("velune.~{sequence:020}.{}.jsonl", now.date());
        let path = directory.join(name);
        if files.last().is_some_and(|last| path <= *last) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "cannot order local diagnostic shard after unknown filename",
            ));
        }
        Ok(path)
    }

    pub(super) fn append(
        &mut self,
        bytes: &[u8],
        receipt: Option<&Receipt>,
    ) -> Result<(), JournalError> {
        if self
            .retry_at
            .is_some_and(|deadline| Instant::now() < deadline)
        {
            return Err(io::Error::from(io::ErrorKind::NotConnected).into());
        }
        let result = (|| {
            if self.retry_at.is_some() {
                self.directory = Self::new(self.directory.clone())?.directory;
                self.retry_at = None;
            }
            self.write(bytes, receipt)
        })();
        if self.recover && result.is_err() {
            self.retry_at = Some(Instant::now() + Duration::from_secs(2));
        }
        result
    }

    fn write(&mut self, bytes: &[u8], receipt: Option<&Receipt>) -> Result<(), JournalError> {
        let flush =
            matches!(receipt, Some(Receipt::Durable(_) | Receipt::Flush(_))) || bytes.is_empty();
        let _lock = lock_directory(&self.directory)?;
        if self.diagnostic {
            let part = self.directory.join(".velune-log-archive.part");
            if part.exists() {
                read_log(&part)?;
                std::fs::remove_file(part)?;
            }
        }
        let mut files = ordered_logs(&self.directory)?;
        if self.diagnostic {
            for raw in files
                .iter()
                .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            {
                let duplicate = raw.with_extension("jsonl.zlib");
                if duplicate.exists() {
                    read_log(&duplicate)?;
                    std::fs::remove_file(duplicate)?;
                }
            }
        }
        if bytes.is_empty() {
            if flush
                && let Some(path) = files
                    .last()
                    .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
            {
                private_open(path, false, options().append(true))?.flush()?;
            }
            return Ok(());
        }
        let now = time::OffsetDateTime::now_utc();
        let mut file = match files.last() {
            Some(path) if path.extension().is_some_and(|ext| ext == "jsonl") => {
                Some(private_open(path, false, options().append(true))?)
            }
            Some(_) => None,
            None => None,
        };
        let length = file
            .as_ref()
            .map(|file| file.metadata().map(|m| m.len()))
            .transpose()?
            .unwrap_or(0);
        let fence = if length != 0 {
            let file = file.as_mut().unwrap();
            file.seek(SeekFrom::End(-1))?;
            let mut last = [0];
            file.read_exact(&mut last)?;
            if last[0] == b'\n' { 0 } else { 2 }
        } else {
            0
        };
        let current_day = files.last().is_some_and(|path| {
            path.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .ends_with(&format!(".{}.jsonl", now.date()))
                    && name.to_string_lossy().starts_with("velune.~")
            })
        });
        let rotate = !current_day || length.saturating_add(fence + bytes.len() as u64) > FILE_BYTES;
        if rotate {
            let next = Self::next_path(&files, &self.directory, now)?;
            drop(file.take());
            if self.diagnostic {
                if let Some(path) = files
                    .last()
                    .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
                {
                    self.archive(path, &files)?;
                }
                files = ordered_logs(&self.directory)?;
            }
            self.retain(&files, 1, FILE_BYTES)?;
            file = Some(private_open(
                &next,
                false,
                options().append(true).create_new(true),
            )?);
        } else {
            self.retain(&files, 0, fence + bytes.len() as u64)?;
        }
        let data = file.as_mut().unwrap();
        if !rotate && fence != 0 {
            data.write_all(b"\0\n")?;
        }
        // write_all can partially append before failing. From here on even a
        // failed receipt does not establish that no bytes made it to disk.
        data.write_all(bytes).map_err(JournalError::Unconfirmed)?;
        if flush {
            data.flush().map_err(JournalError::Unconfirmed)?;
        }
        if matches!(receipt, Some(Receipt::Durable(_))) {
            #[cfg(test)]
            if self.fail_sync {
                return Err(JournalError::Unconfirmed(io::Error::other(
                    "injected sync failure",
                )));
            }
            data.sync_data().map_err(JournalError::Unconfirmed)?;
            // An earlier best-effort write may have created this shard.
            #[cfg(unix)]
            private_dir(&self.directory)
                .and_then(|dir| dir.sync_all())
                .map_err(JournalError::Unconfirmed)?;
        }
        drop(file);
        Ok(())
    }

    pub(super) fn flush(&mut self) -> Result<(), JournalError> {
        self.write(&[], None)
    }

    fn archive(&self, path: &Path, files: &[PathBuf]) -> io::Result<()> {
        let mut file = read_log(path)?;
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(FILE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > FILE_BYTES {
            return Ok(());
        }
        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&bytes, 3);
        if compressed.len() >= bytes.len() {
            return Ok(());
        }
        let destination = path.with_extension("jsonl.zlib");
        // The raw shard is authoritative if interrupted after publication.
        if destination.exists() {
            read_log(&destination)?;
            std::fs::remove_file(&destination)?;
        }
        self.retain(files, 0, compressed.len() as u64)?;
        let part = self.directory.join(".velune-log-archive.part");
        let mut output = private_open(&part, false, options().write(true).create_new(true))?;
        output.write_all(&compressed)?;
        output.sync_all()?;
        drop(output);
        std::fs::rename(&part, &destination)?;
        #[cfg(unix)]
        private_dir(&self.directory)?.sync_all()?;
        std::fs::remove_file(path)?;
        Ok(())
    }

    fn retain(&self, files: &[PathBuf], extra_files: usize, extra_bytes: u64) -> io::Result<()> {
        let mut sizes = Vec::with_capacity(files.len());
        let mut total = extra_bytes;
        for path in files {
            let size = std::fs::metadata(path)?.len();
            total = total.saturating_add(size);
            sizes.push(size);
        }
        let mut count = files.len() + extra_files;
        let limit = if self.diagnostic { 128 } else { RETAIN_FILES };
        for (path, size) in files.iter().zip(sizes) {
            if count <= limit && total <= RETAIN_BYTES {
                return Ok(());
            }
            std::fs::remove_file(path)?;
            count -= 1;
            total = total.saturating_sub(size);
        }
        if count <= limit && total <= RETAIN_BYTES {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "local diagnostic append exceeds file budget",
            ))
        }
    }
}

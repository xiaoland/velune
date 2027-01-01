//! Freshness of a successful local Claude index. The bridge still owns file
//! interpretation, including continued sessions, duplicate ids and cwd hints.

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;

#[cfg(target_os = "macos")]
mod bulk;

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
pub(in crate::local) struct ClaudeStamp(Vec<(std::ffi::OsString, FileStamp)>);

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
struct FileStamp {
    device: u64,
    inode: u64,
    mode: u32,
    bytes: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

#[cfg(unix)]
impl From<std::fs::Metadata> for FileStamp {
    fn from(file: std::fs::Metadata) -> Self {
        Self {
            device: file.dev(),
            inode: file.ino(),
            mode: file.mode(),
            bytes: file.size(),
            modified: (file.mtime(), file.mtime_nsec()),
            changed: (file.ctime(), file.ctime_nsec()),
        }
    }
}

#[cfg(unix)]
impl ClaudeStamp {
    pub(super) fn read_with_jobs(root: &Path, home: &Path) -> Option<Self> {
        let mut stamp = Self::read(root)?;
        let jobs = home.join("jobs");
        match std::fs::symlink_metadata(&jobs) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(stamp),
            Ok(info) if info.is_dir() => stamp.0.push((jobs.clone().into(), info.into())),
            _ => return None,
        }
        for entry in std::fs::read_dir(jobs).ok()? {
            let entry = entry.ok()?;
            let path = if entry.file_type().ok()?.is_dir() {
                entry.path().join("state.json")
            } else if entry.file_name() == "pins.json" {
                entry.path()
            } else {
                continue;
            };
            match std::fs::symlink_metadata(&path) {
                Ok(info) => stamp.0.push((path.into(), info.into())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return None,
            }
        }
        Some(stamp)
    }

    pub(super) fn read(root: &Path) -> Option<Self> {
        #[cfg(target_os = "macos")]
        if let Some(stamp) = bulk::read(root) {
            return Some(stamp);
        }
        Self::read_portable(root)
    }

    fn read_portable(root: &Path) -> Option<Self> {
        let mut files = vec![(Default::default(), std::fs::metadata(root).ok()?.into())];
        Self::read_directory(root, &mut files).ok()?;
        Some(Self(files))
    }

    fn read_directory(
        directory: &Path,
        files: &mut Vec<(std::ffi::OsString, FileStamp)>,
    ) -> std::io::Result<()> {
        let mut children = Vec::new();
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                if name != "subagents" {
                    children.push(entry);
                }
            } else if Path::new(&name)
                .extension()
                .is_some_and(|ext| ext == "jsonl")
            {
                files.push((name, entry.metadata()?.into()));
            }
        }
        for child in children {
            files.push((child.file_name(), child.metadata()?.into()));
            Self::read_directory(&child.path(), files)?;
        }
        Ok(())
    }
}

#[cfg(not(unix))]
#[derive(PartialEq, Eq)]
pub(in crate::local) struct ClaudeStamp;

#[cfg(not(unix))]
impl ClaudeStamp {
    pub(super) fn read_with_jobs(_: &Path, _: &Path) -> Option<Self> {
        None
    }
}

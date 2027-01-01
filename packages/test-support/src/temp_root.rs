use super::wait_until;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

/// An isolated fixture directory. Set VELUNE_TEST_KEEP to retain it for inspection.
pub struct TempRoot {
    path: PathBuf,
    _dir: Option<tempfile::TempDir>,
}

impl TempRoot {
    #[track_caller]
    pub fn new(label: &str) -> Self {
        let dir = tempfile::Builder::new()
            .prefix(&format!("velune-{label}-"))
            .tempdir()
            .unwrap_or_else(|error| panic!("create test temporary directory {}: {error}", label));
        let path = dir.path().canonicalize().unwrap_or_else(|error| {
            panic!(
                "canonicalize test temporary directory {}: {error}",
                dir.path().display()
            )
        });
        if std::env::var_os("VELUNE_TEST_KEEP").is_some() {
            eprintln!("VELUNE_TEST_KEEP: {}", path.display());
            let _ = dir.keep();
            return Self { path, _dir: None };
        }
        Self {
            path,
            _dir: Some(dir),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn join(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.path.join(relative)
    }

    #[track_caller]
    pub fn dir(&self, relative: impl AsRef<Path>) -> PathBuf {
        let path = self.join(relative);
        fs::create_dir_all(&path)
            .unwrap_or_else(|error| panic!("create test directory {}: {error}", path.display()));
        path
    }

    #[track_caller]
    pub fn write(&self, relative: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap_or_else(|error| {
                panic!("create test file parent {}: {error}", parent.display())
            });
        }
        // Replace by rename so a script that a parallel child is still executing is never
        // opened for writing (ETXTBSY); the old inode stays intact for that child.
        let mut staged = path.clone().into_os_string();
        staged.push(format!(".{}.tmp", std::process::id()));
        let staged = PathBuf::from(staged);
        fs::write(&staged, contents)
            .and_then(|()| fs::rename(&staged, &path))
            .unwrap_or_else(|error| panic!("write test file {}: {error}", path.display()));
        path
    }

    #[track_caller]
    pub fn executable(&self, relative: impl AsRef<Path>, script: impl AsRef<[u8]>) -> PathBuf {
        let path = self.write(relative, script);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap_or_else(|error| {
                panic!("mark test script executable {}: {error}", path.display())
            });
        }
        path
    }

    #[track_caller]
    pub fn touch(&self, relative: impl AsRef<Path>) -> PathBuf {
        self.write(relative, [])
    }

    pub fn exists(&self, relative: impl AsRef<Path>) -> bool {
        self.join(relative).exists()
    }

    #[track_caller]
    pub fn read(&self, relative: impl AsRef<Path>) -> String {
        let path = self.join(relative);
        fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    pub fn wait_for(&self, relative: impl AsRef<Path>, timeout: Duration) -> bool {
        let path = self.join(relative);
        wait_until(timeout, || path.exists())
    }
}

impl AsRef<Path> for TempRoot {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl serde::Serialize for TempRoot {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.path.serialize(serializer)
    }
}

impl std::ops::Deref for TempRoot {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "fixture-target")]
    fn fixture_error_identifies_the_requested_directory() {
        let root = TempRoot::new("fixture-error");
        root.touch("blocked");
        root.dir("blocked/fixture-target");
    }
}

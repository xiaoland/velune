use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct FileChanges {
    pub(super) paths: BTreeSet<PathBuf>,
    pub(super) rescan: bool,
}

impl FileChanges {
    pub(super) fn touches(&self, path: &Path) -> bool {
        if self.paths.is_empty() {
            return self.rescan;
        }
        let path = event_path(path);
        self.rescan
            || self
                .paths
                .iter()
                .any(|event| path.starts_with(event) || event.starts_with(&path))
    }

    /// Whether these events may change one conversation of `store`, judged by
    /// event paths. `None` when the format cannot tell identity from a path.
    pub(super) fn touches_session(
        &self,
        store: &velune_agent_runtime::activity::SessionStore,
        native_id: &str,
    ) -> Option<bool> {
        if self.rescan || self.paths.is_empty() {
            return Some(self.rescan);
        }
        let root = event_path(&store.sessions);
        let mut touched = false;
        for event in &self.paths {
            if root.starts_with(event) {
                return Some(true);
            }
            if let Ok(relative) = event.strip_prefix(&root) {
                touched |= store.event_may_touch(relative, native_id)?;
            }
        }
        Some(touched)
    }
}

fn event_path(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let canonical = ancestor.canonicalize().ok()?;
            Some(canonical.join(path.strip_prefix(ancestor).ok()?))
        })
        .unwrap_or_else(|| path.to_owned())
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
mod platform {
    use super::*;
    use notify::{RecommendedWatcher, RecursiveMode, Watcher};
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
        task::Waker,
    };

    pub(in crate::service) struct NativeFiles {
        watcher: Option<RecommendedWatcher>,
        changes: Arc<Mutex<FileChanges>>,
        registered: BTreeMap<PathBuf, RecursiveMode>,
    }

    impl NativeFiles {
        pub(in crate::service) fn new(waker: Waker) -> Self {
            let changes = Arc::new(Mutex::new(FileChanges::default()));
            let inbox = changes.clone();
            let watcher =
                notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                    if result
                        .as_ref()
                        .is_ok_and(|event| matches!(event.kind, notify::EventKind::Access(_)))
                    {
                        return;
                    }
                    {
                        let mut changes = inbox.lock().unwrap();
                        match result {
                            Ok(event) if !event.need_rescan() => {
                                if !changes.rescan {
                                    changes.paths.extend(event.paths);
                                    if changes.paths.len() > 512 {
                                        changes.paths.clear();
                                        changes.rescan = true;
                                    }
                                }
                            }
                            _ => changes.rescan = true,
                        }
                    }
                    waker.wake_by_ref();
                })
                .map_err(|error| {
                    tracing::warn!(%error, "native history file watcher unavailable");
                })
                .ok();
            Self {
                watcher,
                changes,
                registered: BTreeMap::new(),
            }
        }

        pub(in crate::service) fn reconcile(&mut self, roots: &BTreeSet<PathBuf>) {
            let Some(watcher) = self.watcher.as_mut() else {
                return;
            };
            let mut wanted = BTreeMap::new();
            for root in roots.iter().map(|root| event_path(root)) {
                if root.is_dir() {
                    wanted.insert(root, RecursiveMode::Recursive);
                } else if let Some(parent) = root.ancestors().skip(1).find(|path| path.is_dir()) {
                    wanted
                        .entry(parent.to_owned())
                        .or_insert(RecursiveMode::NonRecursive);
                }
            }
            for path in self
                .registered
                .keys()
                .filter(|path| wanted.get(*path) != self.registered.get(*path))
                .cloned()
                .collect::<Vec<_>>()
            {
                let _ = watcher.unwatch(&path);
                self.registered.remove(&path);
            }
            for (path, mode) in wanted {
                if !self.registered.contains_key(&path) && watcher.watch(&path, mode).is_ok() {
                    self.registered.insert(path, mode);
                }
            }
        }

        pub(in crate::service) fn covers(&self, path: &Path) -> bool {
            self.registered.contains_key(&event_path(path))
        }

        pub(in crate::service) fn take(&self) -> FileChanges {
            let changes = std::mem::take(&mut *self.changes.lock().unwrap());
            // ReadDirectoryChangesW may use an 8.3 name for a modified file.
            // If that name is gone, invalidate its nearest remaining directory.
            #[cfg(windows)]
            let changes = FileChanges {
                paths: changes
                    .paths
                    .into_iter()
                    .map(|path| {
                        path.ancestors()
                            .find_map(|ancestor| ancestor.canonicalize().ok())
                            .unwrap_or(path)
                    })
                    .collect(),
                rescan: changes.rescan,
            };
            changes
        }

        #[cfg(all(test, target_os = "macos"))]
        pub(in crate::service) fn inject_path(&self, path: PathBuf) {
            self.changes.lock().unwrap().paths.insert(path);
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod platform {
    use super::*;
    pub(in crate::service) struct NativeFiles;
    impl NativeFiles {
        pub(in crate::service) fn new(_: std::task::Waker) -> Self {
            Self
        }
        pub(in crate::service) fn reconcile(&mut self, _: &BTreeSet<PathBuf>) {}
        pub(in crate::service) fn covers(&self, _: &Path) -> bool {
            false
        }
        pub(in crate::service) fn take(&self) -> FileChanges {
            FileChanges::default()
        }
    }
}

pub(super) use platform::NativeFiles;

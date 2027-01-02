use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default)]
pub(super) struct FileChanges {
    pub(super) paths: BTreeSet<PathBuf>,
    pub(super) rescan: bool,
    aliases: Arc<BTreeMap<PathBuf, PathBuf>>,
}

impl FileChanges {
    fn resolved_path(&self, path: &Path) -> PathBuf {
        path.ancestors()
            .find_map(|ancestor| {
                let canonical = self.aliases.get(ancestor)?;
                Some(canonical.join(path.strip_prefix(ancestor).ok()?))
            })
            .unwrap_or_else(|| path.to_owned())
    }

    pub(super) fn touches(&self, path: &Path) -> bool {
        if self.paths.is_empty() {
            return self.rescan;
        }
        let path = self.resolved_path(path);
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
        let root = self.resolved_path(&store.sessions);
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

#[cfg(test)]
thread_local! {
    static PATH_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(any(test, target_os = "macos", target_os = "linux", windows))]
fn event_path(path: &Path) -> PathBuf {
    #[cfg(test)]
    PATH_RESOLUTIONS.with(|count| count.set(count.get() + 1));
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
        sync::{Arc, Mutex, mpsc},
        task::Waker,
    };

    #[derive(Default)]
    struct Coverage {
        aliases: Arc<BTreeMap<PathBuf, PathBuf>>,
        watched: BTreeSet<PathBuf>,
    }

    pub(in crate::service) struct NativeFiles {
        changes: Arc<Mutex<FileChanges>>,
        coverage: Arc<Mutex<Coverage>>,
        desired: Arc<Mutex<BTreeSet<PathBuf>>>,
        reconcile: mpsc::SyncSender<()>,
    }

    impl NativeFiles {
        pub(in crate::service) fn new(waker: Waker) -> Self {
            let changes = Arc::new(Mutex::new(FileChanges::default()));
            let coverage = Arc::new(Mutex::new(Coverage::default()));
            let desired = Arc::new(Mutex::new(BTreeSet::<PathBuf>::new()));
            let (reconcile, receive) = mpsc::sync_channel(1);
            let worker_changes = changes.clone();
            let worker_coverage = coverage.clone();
            let worker_desired = desired.clone();
            let _ = std::thread::Builder::new()
                .name("velune-native-files".into())
                .spawn(move || {
                    let inbox = worker_changes.clone();
                    let notify = waker.clone();
                    let mut watcher = notify::recommended_watcher(
                        move |result: notify::Result<notify::Event>| {
                            if result.as_ref().is_ok_and(|event| {
                                matches!(event.kind, notify::EventKind::Access(_))
                            }) {
                                return;
                            }
                            // A watcher may report a short Windows path or an alias.
                            // Resolve it before acquiring the inbox lock.
                            let paths =
                                result
                                    .ok()
                                    .filter(|event| !event.need_rescan())
                                    .map(|event| {
                                        event
                                            .paths
                                            .into_iter()
                                            .map(|path| {
                                                #[cfg(windows)]
                                                {
                                                    // A removed short path cannot be expanded. Invalidate its nearest remaining parent.
                                                    path.ancestors()
                                                        .find_map(|ancestor| {
                                                            ancestor.canonicalize().ok()
                                                        })
                                                        .unwrap_or(path)
                                                }
                                                #[cfg(not(windows))]
                                                event_path(&path)
                                            })
                                            .collect::<Vec<_>>()
                                    });
                            {
                                let mut changes = inbox.lock().unwrap();
                                match paths {
                                    Some(paths) if !changes.rescan => {
                                        changes.paths.extend(paths);
                                        if changes.paths.len() > 512 {
                                            changes.paths.clear();
                                            changes.rescan = true;
                                        }
                                    }
                                    None => changes.rescan = true,
                                    _ => {}
                                }
                            }
                            notify.wake_by_ref();
                        },
                    )
                    .map_err(|error| {
                        tracing::warn!(%error, "native history file watcher unavailable");
                    })
                    .ok();
                    let mut registered = BTreeMap::new();
                    while receive.recv().is_ok() {
                        let roots = worker_desired.lock().unwrap().clone();
                        let aliases: BTreeMap<_, _> = roots
                            .into_iter()
                            .map(|root| {
                                let canonical = event_path(&root);
                                (root, canonical)
                            })
                            .collect();
                        if let Some(watcher) = &mut watcher {
                            reconcile_watches(watcher, &mut registered, aliases.values());
                        }
                        let watched = aliases
                            .iter()
                            .filter(|(_, canonical)| registered.contains_key(*canonical))
                            .map(|(alias, _)| alias.clone())
                            .collect();
                        let next = Coverage {
                            aliases: Arc::new(aliases),
                            watched,
                        };
                        let changed = {
                            let mut current = worker_coverage.lock().unwrap();
                            let changed =
                                current.aliases != next.aliases || current.watched != next.watched;
                            *current = next;
                            changed
                        };
                        if changed {
                            // Cover the gap between capturing a desired root and
                            // installing its watch. A second reconcile is harmless.
                            worker_changes.lock().unwrap().rescan = true;
                            waker.wake_by_ref();
                        }
                    }
                });
            Self {
                changes,
                coverage,
                desired,
                reconcile,
            }
        }

        pub(in crate::service) fn reconcile(&mut self, roots: &BTreeSet<PathBuf>) {
            *self.desired.lock().unwrap() = roots.clone();
            let _ = self.reconcile.try_send(());
        }

        pub(in crate::service) fn covers(&self, path: &Path) -> bool {
            self.coverage.lock().unwrap().watched.contains(path)
        }

        pub(in crate::service) fn take(&self) -> FileChanges {
            let mut changes = std::mem::take(&mut *self.changes.lock().unwrap());
            changes.aliases = self.coverage.lock().unwrap().aliases.clone();
            changes
        }

        #[cfg(all(test, target_os = "macos"))]
        pub(in crate::service) fn inject_path(&self, path: PathBuf) {
            // The injection runs on the owner. Match the same path aliases
            // as the callback without doing file I/O here.
            let aliases = self.coverage.lock().unwrap().aliases.clone();
            let canonical = FileChanges {
                aliases,
                ..Default::default()
            }
            .resolved_path(&path);
            self.changes.lock().unwrap().paths.insert(canonical);
        }
    }

    fn reconcile_watches<'a>(
        watcher: &mut RecommendedWatcher,
        registered: &mut BTreeMap<PathBuf, RecursiveMode>,
        roots: impl Iterator<Item = &'a PathBuf>,
    ) {
        let mut wanted = BTreeMap::new();
        for root in roots {
            if root.is_dir() {
                wanted.insert(root.clone(), RecursiveMode::Recursive);
            } else if let Some(parent) = root.ancestors().skip(1).find(|path| path.is_dir()) {
                wanted
                    .entry(parent.to_owned())
                    .or_insert(RecursiveMode::NonRecursive);
            }
        }
        for path in registered
            .keys()
            .filter(|path| wanted.get(*path) != registered.get(*path))
            .cloned()
            .collect::<Vec<_>>()
        {
            let _ = watcher.unwatch(&path);
            registered.remove(&path);
        }
        for (path, mode) in wanted {
            if !registered.contains_key(&path) && watcher.watch(&path, mode).is_ok() {
                registered.insert(path, mode);
            }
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

#[cfg(test)]
mod stalls {
    use super::*;
    use velune_agent_runtime::activity::{SessionFormat, SessionStore};
    use velune_test_support::TempRoot;

    #[test]
    fn owner_stalls_eval_one_file_change_does_not_resolve_each_watch_path() {
        let temp = TempRoot::new("changes-path-scaling");
        let sessions = temp.join("projects");
        std::fs::create_dir_all(sessions.join("project")).unwrap();
        let event = sessions.join("project/one.jsonl");
        let changes = FileChanges {
            paths: BTreeSet::from([event_path(&event)]),
            aliases: Arc::new(BTreeMap::from([(sessions.clone(), event_path(&sessions))])),
            ..Default::default()
        };
        let store = SessionStore {
            format: SessionFormat::ClaudeCode,
            agent_dir: temp.to_path_buf(),
            sessions,
        };
        let measure = |n: usize| {
            PATH_RESOLUTIONS.with(|count| count.set(0));
            let changed = (0..n)
                .filter(|index| {
                    let id = if *index == 0 {
                        "one".to_owned()
                    } else {
                        format!("other-{index}")
                    };
                    changes.touches_session(&store, &id) == Some(true)
                })
                .count();
            assert_eq!(changed, 1);
            PATH_RESOLUTIONS.with(|count| count.get())
        };
        let one = measure(1);
        let many = measure(32);
        eprintln!(
            "owner_stalls_eval watched=1 path_resolutions={one}; watched=32 path_resolutions={many}"
        );
        assert_eq!(one, many);
    }
}

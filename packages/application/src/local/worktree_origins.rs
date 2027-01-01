use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::task::Waker;
use std::time::Duration;
use velune_agent_runtime::execution::{DirectoryObservation, ExecutionTarget};
use velune_agent_runtime::probe::ProbeBudget;

const READ_WAIT: Duration = Duration::from_millis(100);
const MAX_READS: usize = 4;
type Answer = velune_agent_runtime::execution::Result<Option<DirectoryObservation>>;
type Read = fn(&ExecutionTarget, &Path) -> Answer;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct OriginKey {
    pub(super) namespace: String,
    pub(super) folder: String,
}

pub(super) enum ObservationProbe {
    Pending,
    Ready(Option<DirectoryObservation>),
}

enum Origin {
    Known {
        value: Option<DirectoryObservation>,
        refresh: bool,
    },
    Reading {
        previous: Option<DirectoryObservation>,
        answer: Receiver<Answer>,
    },
    Waiting {
        previous: Option<DirectoryObservation>,
    },
}

pub(super) struct WorktreeOrigins {
    folders: BTreeMap<OriginKey, Origin>,
    targets: BTreeMap<String, ExecutionTarget>,
    waiting: VecDeque<OriginKey>,
    reading: BTreeSet<OriginKey>,
    in_flight: Arc<AtomicUsize>,
    read: Read,
    wake: Option<Waker>,
    changed: bool,
    completed: Vec<(OriginKey, Option<DirectoryObservation>)>,
    cache_path: Option<PathBuf>,
    writer: Option<Receiver<()>>,
    dirty: bool,
}

fn read(target: &ExecutionTarget, path: &Path) -> Answer {
    target
        .observe_directory(path, &ProbeBudget::new(Duration::from_secs(5)))
        .map(Some)
}

impl Default for WorktreeOrigins {
    fn default() -> Self {
        Self::with_read(read)
    }
}

impl WorktreeOrigins {
    pub(super) fn load(home: &Path) -> Self {
        let path = home.join("directory-observations-v1.json");
        let mut cache = Self::default();
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok(rows) =
                serde_json::from_slice::<Vec<(OriginKey, Option<DirectoryObservation>)>>(&bytes)
        {
            cache.folders = rows
                .into_iter()
                .map(|(key, value)| {
                    (
                        key,
                        Origin::Known {
                            value,
                            refresh: true,
                        },
                    )
                })
                .collect();
        }
        cache.cache_path = Some(path);
        cache
    }

    fn with_read(read: Read) -> Self {
        Self {
            folders: BTreeMap::new(),
            targets: BTreeMap::from([("local".into(), ExecutionTarget::Local)]),
            waiting: VecDeque::new(),
            reading: BTreeSet::new(),
            in_flight: Arc::new(AtomicUsize::new(0)),
            read,
            wake: None,
            changed: false,
            completed: Vec::new(),
            cache_path: None,
            writer: None,
            dirty: false,
        }
    }

    pub(super) fn targets(&mut self, targets: impl IntoIterator<Item = (String, ExecutionTarget)>) {
        self.targets.extend(targets);
    }

    pub(super) fn attach(&mut self, wake: Waker) {
        self.wake = Some(wake);
    }

    pub(super) fn begin_batch(&mut self) {
        if self.wake.is_none() {
            self.folders.clear();
            self.waiting.clear();
            self.reading.clear();
            return;
        }
        for origin in self.folders.values_mut() {
            if let Origin::Known { refresh, .. } = origin {
                *refresh = true;
            }
        }
    }

    pub(super) fn take_changes(&mut self) -> bool {
        self.reading.retain(|key| {
            if let Some(origin) = self.folders.get_mut(key) {
                if !Self::collect(origin, &mut self.changed) {
                    return true;
                }
                if let Origin::Known { value, .. } = origin {
                    self.completed.push((key.clone(), value.clone()));
                }
            }
            false
        });
        while self.in_flight.load(Ordering::Acquire) < MAX_READS {
            let Some(key) = self.waiting.pop_front() else {
                break;
            };
            if let Some(Origin::Waiting { previous }) = self.folders.remove(&key) {
                self.start_read(key, previous);
            }
        }
        let changed = std::mem::take(&mut self.changed);
        self.dirty |= changed;
        self.persist_if_idle();
        changed
    }

    fn persist_if_idle(&mut self) {
        if self
            .writer
            .as_ref()
            .is_some_and(|writer| matches!(writer.try_recv(), Err(TryRecvError::Empty)))
        {
            return;
        }
        self.writer = None;
        if !self.dirty || self.in_flight.load(Ordering::Acquire) != 0 || !self.waiting.is_empty() {
            return;
        }
        let Some(path) = self.cache_path.clone() else {
            return;
        };
        let rows: Vec<_> = self
            .folders
            .iter()
            .filter_map(|(key, value)| match value {
                Origin::Known { value, .. } => Some((key.clone(), value.clone())),
                _ => None,
            })
            .collect();
        let (done, writer) = mpsc::channel();
        let wake = self.wake.clone();
        let started = std::thread::Builder::new().name("velune-repository-cache".into()).spawn(move || {
            let result = serde_json::to_vec(&rows)
                .map_err(super::RuntimeError::from)
                .and_then(|bytes| crate::repository::commit(&path, &bytes));
            if let Err(error) = result {
                tracing::warn!(target: "velune_application", event = "repository_cache_write_failed", detail = %error);
            }
            let _ = done.send(());
            if let Some(wake) = wake {
                wake.wake();
            }
        });
        if started.is_ok() {
            self.dirty = false;
            self.writer = Some(writer);
        }
    }

    fn collect(origin: &mut Origin, changed: &mut bool) -> bool {
        let Origin::Reading { previous, answer } = origin else {
            return false;
        };
        let (value, refresh) = match answer.try_recv() {
            Ok(Ok(value)) => {
                *changed |= value != *previous;
                (value, false)
            }
            Err(TryRecvError::Empty) => return false,
            Ok(Err(_)) | Err(TryRecvError::Disconnected) => {
                *changed |= previous.is_some();
                (None, false)
            }
        };
        *origin = Origin::Known { value, refresh };
        true
    }

    pub(super) fn take_completed(&mut self) -> Vec<(OriginKey, Option<DirectoryObservation>)> {
        std::mem::take(&mut self.completed)
    }

    pub(super) fn observation(&mut self, key: &OriginKey) -> ObservationProbe {
        if !self.targets.contains_key(&key.namespace) || !Path::new(&key.folder).is_absolute() {
            return ObservationProbe::Ready(None);
        }
        let observation = self.resolve(key);
        if matches!(self.folders.get(key), Some(Origin::Known { .. })) {
            ObservationProbe::Ready(observation)
        } else {
            ObservationProbe::Pending
        }
    }

    fn resolve(&mut self, key: &OriginKey) -> Option<DirectoryObservation> {
        let previous = match self.folders.get_mut(key) {
            Some(origin) => {
                if Self::collect(origin, &mut self.changed)
                    && let Origin::Known { value, .. } = origin
                {
                    self.reading.remove(key);
                    self.completed.push((key.clone(), value.clone()));
                }
                match origin {
                    Origin::Reading { previous, .. } | Origin::Waiting { previous } => {
                        return previous.clone();
                    }
                    Origin::Known {
                        value,
                        refresh: false,
                    } => return value.clone(),
                    Origin::Known {
                        value,
                        refresh: true,
                    } => value.clone(),
                }
            }
            None => None,
        };
        if self.in_flight.load(Ordering::Acquire) >= MAX_READS {
            if self.wake.is_some() {
                self.folders.insert(
                    key.clone(),
                    Origin::Waiting {
                        previous: previous.clone(),
                    },
                );
                self.waiting.push_back(key.clone());
            }
            return previous;
        }
        self.start_read(key.clone(), previous)
    }

    fn start_read(
        &mut self,
        key: OriginKey,
        previous: Option<DirectoryObservation>,
    ) -> Option<DirectoryObservation> {
        let Some(target) = self.targets.get(&key.namespace).cloned() else {
            return previous;
        };
        let (send, answer) = mpsc::sync_channel(1);
        let in_flight = self.in_flight.clone();
        let read = self.read;
        let path = PathBuf::from(&key.folder);
        let wake = self.wake.clone();
        in_flight.fetch_add(1, Ordering::AcqRel);
        let started = std::thread::Builder::new()
            .name("velune-worktree-read".into())
            .spawn({
                let in_flight = in_flight.clone();
                move || {
                    let _ = send.send(read(&target, &path));
                    in_flight.fetch_sub(1, Ordering::AcqRel);
                    if let Some(wake) = wake {
                        wake.wake();
                    }
                }
            });
        if started.is_err() {
            in_flight.fetch_sub(1, Ordering::AcqRel);
            self.folders.insert(
                key.clone(),
                Origin::Known {
                    value: None,
                    refresh: false,
                },
            );
            self.completed.push((key, None));
            return None;
        }
        let waited = if self.wake.is_none() {
            answer.recv_timeout(READ_WAIT)
        } else {
            Err(RecvTimeoutError::Timeout)
        };
        let known = match waited {
            Ok(Ok(found)) => found,
            Err(RecvTimeoutError::Timeout) => {
                self.reading.insert(key.clone());
                self.folders.insert(
                    key,
                    Origin::Reading {
                        previous: previous.clone(),
                        answer,
                    },
                );
                return previous;
            }
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => None,
        };
        self.folders.insert(
            key,
            Origin::Known {
                value: known.clone(),
                refresh: false,
            },
        );
        known
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::{Condvar, Mutex};
    use std::time::Instant;
    use velune_agent_runtime::execution::RepositoryCheckout;
    use velune_test_support::TempRoot;

    #[test]
    fn linked_worktree_resolves_to_its_repository() {
        let root = TempRoot::new("worktree-origin");
        let repository = root.dir("repo");
        let worktree = repository.join(".claude/worktrees/feature");
        let git = |args: &[&str]| {
            let result = velune_process::command("git")
                .current_dir(&repository)
                .args([
                    "-c",
                    "user.name=Velune Test",
                    "-c",
                    "user.email=velune@example.invalid",
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "git {}", args[0]);
        };
        git(&["init", "--template="]);
        git(&["commit", "--allow-empty", "-m", "fixture"]);
        git(&["worktree", "add", "--detach", worktree.to_str().unwrap()]);
        let plain = root.dir("plain");
        let copied = root.dir("copied");
        std::fs::copy(worktree.join(".git"), copied.join(".git")).unwrap();

        let linked = read_checkout(&worktree).unwrap().unwrap();
        let main = read_checkout(&repository).unwrap().unwrap();
        assert_eq!(linked.common_dir, main.common_dir);
        assert_eq!(linked.root, worktree);
        assert_eq!(linked.main_root, None);
        assert_eq!(main.main_root, Some(repository));
        assert_eq!(read_checkout(&plain).unwrap(), None);
        assert_eq!(read_checkout(&copied).unwrap(), None);
    }

    fn read_checkout(
        path: &Path,
    ) -> velune_agent_runtime::execution::Result<Option<RepositoryCheckout>> {
        read(&ExecutionTarget::Local, path).map(|value| value.and_then(|value| value.checkout))
    }

    fn test_answer(path: String) -> Answer {
        let root = PathBuf::from(path);
        Ok(Some(DirectoryObservation {
            canonical_cwd: root.clone(),
            checkout: Some(RepositoryCheckout {
                common_dir: root.join(".git"),
                root: root.clone(),
                main_root: Some(root),
                branch: None,
            }),
            repository_origin: None,
        }))
    }

    impl WorktreeOrigins {
        fn test_origin(&mut self, path: &str) -> Option<String> {
            if !self.targets.contains_key("local") || !Path::new(path).is_absolute() {
                return None;
            }
            let key = OriginKey {
                namespace: "local".into(),
                folder: path.into(),
            };
            self.resolve(&key)
                .and_then(|observation| observation.checkout)
                .and_then(|checkout| checkout.main_root)
                .map(|path| path.to_str().unwrap().to_owned())
        }
    }

    static GATE: Mutex<bool> = Mutex::new(false);
    static OPENED: Condvar = Condvar::new();

    fn blocked_read(_: &ExecutionTarget, folder: &Path) -> Answer {
        let mut open = GATE.lock().unwrap();
        while !*open {
            open = OPENED.wait(open).unwrap();
        }
        test_answer(format!("{}-repository", folder.display()))
    }

    struct ReadFinished(mpsc::Sender<()>);

    impl std::task::Wake for ReadFinished {
        fn wake(self: Arc<Self>) {
            let _ = self.0.send(());
        }
    }

    #[test]
    fn a_blocked_read_never_holds_the_owner_and_is_collected_later() {
        let mut origins = WorktreeOrigins::with_read(blocked_read);
        let (send, wake) = mpsc::channel();
        origins.attach(Waker::from(Arc::new(ReadFinished(send))));
        let started = Instant::now();
        assert_eq!(origins.test_origin("/stuck"), None);
        for index in 0..20 {
            assert_eq!(origins.test_origin(&format!("/later-{index}")), None);
        }
        assert!(
            started.elapsed() < READ_WAIT * 3,
            "owner waited {:?}",
            started.elapsed()
        );
        assert_eq!(origins.in_flight.load(Ordering::Acquire), MAX_READS);

        *GATE.lock().unwrap() = true;
        OPENED.notify_all();
        for _ in 0..21 {
            wake.recv_timeout(Duration::from_secs(5)).unwrap();
            origins.take_changes();
        }
        assert_eq!(
            origins.test_origin("/stuck").as_deref(),
            Some("/stuck-repository")
        );
        assert_eq!(
            origins.test_origin("/later-19").as_deref(),
            Some("/later-19-repository")
        );
    }

    static OLD_READ: Mutex<bool> = Mutex::new(false);
    static RELEASE_OLD: Condvar = Condvar::new();
    static READS: AtomicUsize = AtomicUsize::new(0);

    fn changing_origin(_: &ExecutionTarget, _: &Path) -> Answer {
        if READS.fetch_add(1, Ordering::AcqRel) > 0 {
            return test_answer("/current".into());
        }
        let open = OLD_READ.lock().unwrap();
        drop(RELEASE_OLD.wait_while(open, |open| !*open).unwrap());
        test_answer("/prior".into())
    }

    #[test]
    fn old_observation_cannot_enter_the_next_batch() {
        let mut origins = WorktreeOrigins::with_read(changing_origin);
        assert_eq!(origins.test_origin("/worktree"), None);
        origins.begin_batch();
        *OLD_READ.lock().unwrap() = true;
        RELEASE_OLD.notify_all();
        let deadline = Instant::now() + Duration::from_secs(5);
        while origins.in_flight.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            origins.test_origin("/worktree").as_deref(),
            Some("/current")
        );
    }
}

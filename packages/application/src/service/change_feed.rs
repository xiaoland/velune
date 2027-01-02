use super::*;
use crate::local::OwnerEvent;
use std::collections::BTreeSet;
use velune_application_api::{
    ChangeNotice, ConversationChange, ConversationWatch, DataCursor, MAX_CHANGE_WAIT_MS,
    MAX_WATCHED_CONVERSATIONS, SnapshotUpdate, TranscriptCursor,
};

mod activity;
mod diagnostics;
mod observation;
use observation::{ColdCheck, WatchObservation};

const MAX_CHANGE_WAITS: usize = 32;
const UNWATCHABLE_SOURCE_RETRY: Duration = Duration::from_secs(10);
pub(super) struct WaitOrigin {
    pub(super) view: ClientView,
    pub(super) context: Option<ExecutionContext>,
    pub(super) dispatch: tracing::Dispatch,
    pub(super) span: tracing::Span,
}

pub(super) struct ChangeWait {
    origin: WaitOrigin,
    list: Option<u64>,
    composer: Option<u64>,
    watches: Vec<ConversationWatch>,
    topics: Vec<DataCursor>,
    deadline: Instant,
    reply: CommandReply,
}

type WatchKey = (ClientViewId, String, String);
type TranscriptTarget = (String, String);
type ColdReadKey = (WatchKey, u64, u64);

#[derive(Clone, Copy, PartialEq, Eq)]
struct SourceVersion {
    revision: Revision,
    file_event: u64,
}

#[derive(Clone)]
struct RetainedTranscript {
    runtime: String,
    failure: Option<Failure>,
}

const WATCH_LEASE: Duration = Duration::from_secs(6);

struct FileWatch {
    context: Option<ExecutionContext>,
    expires: Instant,
}

#[derive(Default)]
pub(super) struct WatchFeed {
    cold_reads: BTreeMap<ColdReadKey, SourceVersion>,
    checking: BTreeMap<ColdReadKey, ColdCheck>,
    observations: BTreeMap<TranscriptTarget, WatchObservation>,
    retained: BTreeMap<TranscriptTarget, Result<Option<RetainedTranscript>, Failure>>,
    files: BTreeMap<WatchKey, FileWatch>,
    lists: BTreeMap<ClientViewId, FileWatch>,
    subscriptions: BTreeMap<ClientViewId, Instant>,
    initial_reads: std::collections::BTreeSet<WatchKey>,
    roots: std::collections::BTreeSet<std::path::PathBuf>,
    file_events: BTreeMap<TranscriptTarget, u64>,
    sources: BTreeMap<TranscriptTarget, TranscriptTarget>,
    source_retries: BTreeMap<TranscriptTarget, Instant>,
    file_epoch: u64,
    last_slow_pass: Option<Instant>,
    native_stores: Option<(
        Revision,
        BTreeMap<String, velune_agent_runtime::activity::SessionStore>,
    )>,
}

impl WatchFeed {
    pub(super) fn observed(&self, now: Instant) -> impl Iterator<Item = TranscriptTarget> + '_ {
        self.files
            .iter()
            .filter(move |(_, watch)| watch.expires > now)
            .map(|((_, runtime, id), _)| (runtime.clone(), id.clone()))
    }

    pub(super) fn release(&mut self, view: &ClientViewId) {
        self.cold_reads
            .retain(|((owner, _, _), _, _), _| owner != view);
        self.checking
            .retain(|((owner, _, _), _, _), _| owner != view);
        self.files.retain(|(owner, _, _), _| owner != view);
        self.initial_reads.retain(|(owner, _, _)| owner != view);
        self.lists.remove(view);
        self.subscriptions.remove(view);
    }
}

pub(super) struct ListFeed {
    token: u64,
    revision: Revision,
    activity: Vec<crate::ConversationActivityFact>,
    side_chats: Vec<crate::SideChatActivity>,
}

impl ListFeed {
    pub(super) fn new(revision: Revision) -> Self {
        let token = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |elapsed| elapsed.as_nanos() as u64);
        Self {
            token,
            revision,
            activity: Vec::new(),
            side_chats: Vec::new(),
        }
    }

    pub(super) fn advance(&mut self) {
        self.token = self.token.wrapping_add(1);
    }
}

impl Owner {
    pub(super) fn park_changes(
        &mut self,
        origin: WaitOrigin,
        command: Command,
        reply: CommandReply,
    ) {
        let Command::AwaitChanges {
            list,
            composer,
            conversations,
            topics,
            wait_ms,
        } = command
        else {
            unreachable!("only AwaitChanges parks");
        };
        if conversations.len() > MAX_WATCHED_CONVERSATIONS {
            let _ = reply.send(Err(Failure::invalid("同时等待的会话过多")));
            return;
        }
        let unique: std::collections::BTreeSet<_> =
            topics.iter().map(|watch| watch.topic).collect();
        if unique.len() != topics.len() {
            let _ = reply.send(Err(Failure::invalid("数据主题重复或过多")));
            return;
        }
        if self.change_waits.len() >= MAX_CHANGE_WAITS {
            let _ = reply.send(Err(Failure::new(
                FailureClass::Busy,
                "等待变化的请求过多，请稍后重试",
            )));
            return;
        }
        let now = Instant::now();
        self.ensure_view(origin.view.id(), origin.view.is_isolated());
        self.watch_feed
            .subscriptions
            .retain(|_, expires| *expires > now);
        if self
            .watch_feed
            .subscriptions
            .insert(
                origin.view.id().clone(),
                now + Duration::from_millis(wait_ms.min(MAX_CHANGE_WAIT_MS).into()) + WATCH_LEASE,
            )
            .is_none()
        {
            self.application.runtime.request_codex_sample();
        }
        let make_file_watch = || FileWatch {
            context: origin.context.clone(),
            expires: now + WATCH_LEASE,
        };
        let mut added = false;
        for watch in &conversations {
            let key = watch_key(&origin, watch);
            let target = self.watch_target(&watch.runtime_id, &watch.conversation_id);
            let observed = self
                .watch_feed
                .files
                .iter()
                .any(|((_, runtime, id), lease)| {
                    lease.expires > now && self.watch_target(runtime, id) == target
                });
            let new_lease = self
                .watch_feed
                .files
                .insert(key.clone(), make_file_watch())
                .is_none_or(|previous| previous.expires <= now);
            added |= new_lease;
            if !observed || !self.watch_feed.file_events.contains_key(&target) {
                self.watch_feed.initial_reads.insert(key);
            }
        }
        if added {
            self.sync_observed_conversations();
        }
        if list.is_some() {
            self.watch_feed
                .lists
                .insert(origin.view.id().clone(), make_file_watch());
        }
        let watches = conversations;
        self.change_waits.push(ChangeWait {
            origin,
            list,
            composer,
            watches,
            topics,
            deadline: now + Duration::from_millis(wait_ms.min(MAX_CHANGE_WAIT_MS).into()),
            reply,
        });
    }

    pub(super) fn transcript_state_changed(&mut self) {
        self.watch_feed.retained.clear();
        if !self.change_waits.is_empty() {
            self.signal(OwnerEvent::Changes);
        }
    }

    pub(super) fn change_deadline(&self) -> Option<Instant> {
        self.change_waits
            .iter()
            .map(|wait| wait.deadline)
            .chain(self.watch_feed.source_retries.values().copied())
            .chain(
                self.watch_feed
                    .files
                    .values()
                    .chain(self.watch_feed.lists.values())
                    .map(|watch| watch.expires),
            )
            .chain(self.external_activity_deadline())
            .chain(
                (!self.change_waits.is_empty())
                    .then(|| self.application.runtime.codex_list_deadline())
                    .flatten(),
            )
            .min()
    }

    fn external_activity_deadline(&self) -> Option<Instant> {
        (!self.watch_feed.lists.is_empty() || !self.watch_feed.files.is_empty())
            .then(|| self.application.runtime.external_activity_deadline())
            .flatten()
    }

    fn watch_target(&self, runtime: &str, id: &str) -> TranscriptTarget {
        self.application
            .runtime
            .conversation_read_address(runtime, id)
            .map(|address| (address.source_runtime_id, address.logical_id))
            .unwrap_or_else(|_| (runtime.to_owned(), id.to_owned()))
    }

    fn source_version(&self, watch: &ConversationWatch) -> SourceVersion {
        SourceVersion {
            revision: self.revision,
            file_event: self
                .watch_feed
                .file_events
                .get(&self.watch_target(&watch.runtime_id, &watch.conversation_id))
                .copied()
                .unwrap_or_default(),
        }
    }

    pub(super) fn advance_change_waits(&mut self) {
        let started = Instant::now();
        if self.application.runtime.collect_external_turns() {
            self.watch_feed.retained.clear();
        }
        self.publish_list_activity();
        let stores = self
            .watch_feed
            .native_stores
            .get_or_insert_with(|| (self.revision, self.application.runtime.native_file_stores()));
        if stores.0 != self.revision {
            *stores = (self.revision, self.application.runtime.native_file_stores());
        }
        let stores = stores.1.clone();
        let activity_and_stores = started.elapsed();
        let now = Instant::now();
        self.watch_feed.lists.retain(|_, watch| watch.expires > now);
        self.watch_feed.files.retain(|_, watch| watch.expires > now);
        self.sync_observed_conversations();
        self.application.runtime.observe_cage_activity(
            !self.watch_feed.lists.is_empty() || !self.watch_feed.files.is_empty(),
        );
        let activity_due = self
            .external_activity_deadline()
            .is_some_and(|deadline| deadline <= now);
        let targets: BTreeMap<_, _> = self
            .watch_feed
            .files
            .iter()
            .map(|((view, runtime, id), watch)| {
                let key = self.watch_target(runtime, id);
                let source = self
                    .application
                    .runtime
                    .conversation_read_address(runtime, id)
                    .map(|address| (address.context_runtime_id, address.native_id))
                    .unwrap_or_else(|_| (runtime.clone(), id.clone()));
                (key, (source, view.clone(), watch.context.clone()))
            })
            .collect();
        let mut roots: BTreeSet<_> = stores
            .iter()
            .filter(|(runtime, _)| {
                !self.watch_feed.lists.is_empty()
                    || targets.values().any(|((id, _), _, _)| id == *runtime)
            })
            .map(|(_, store)| store.sessions.clone())
            .collect();
        let account_paths = self.application.runtime.same_account_watch_paths();
        roots.extend(account_paths.iter().cloned());
        let files = self.native_files.take();
        let new_account_paths: BTreeSet<_> = account_paths
            .difference(&self.watch_feed.roots)
            .cloned()
            .collect();
        if self.watch_feed.roots != roots
            || files.rescan
            || roots.iter().any(|root| files.touches(root))
        {
            self.native_files.reconcile(&roots);
            self.watch_feed.roots = roots;
        }
        self.application.runtime.same_account_files_changed(|path| {
            files.touches(path) || new_account_paths.contains(path)
        });
        let recovered = self.application.runtime.take_recovered_history_sources();
        let mut changed = recovered.clone();
        let (codex_changed, drafts) = self.application.runtime.changed_codex_lists(
            now,
            !self.change_waits.is_empty(),
            self.application.composer.native_draft_conversations(),
        );
        if !self.watch_feed.lists.is_empty() {
            changed.extend(codex_changed);
        }
        if let Err(error) = self.application.composer.observe_native_drafts(drafts) {
            tracing::warn!(target: "velune_application", event = "native_draft_sync_failed", detail = %error);
        }
        let mut refresh_activity = activity_due;
        for (id, store) in &stores {
            if self.watch_feed.roots.contains(&store.sessions) && files.touches(&store.sessions) {
                refresh_activity = true;
                changed.insert(id.clone());
            }
        }
        if !changed.is_empty() {
            // A desktop archive and an active mobile list can observe the same
            // source. Join their reads, but select the window for each view.
            let views: Vec<_> = self
                .watch_feed
                .lists
                .iter()
                .filter(|(view, _)| self.views.incarnation(view).is_some())
                .map(|(view, watch)| (view.clone(), watch.context.is_some()))
                .collect();
            for (view, remote) in views {
                let (reply, _) = mpsc::channel();
                self.start_list_read(
                    view,
                    remote,
                    list_refresh::ListReply::ChangedSources(changed.clone()),
                    reply.into(),
                    self.owner_sender.clone(),
                );
            }
        }
        let file_planning = started.elapsed() - activity_and_stores;
        self.watch_feed
            .file_events
            .retain(|key, _| targets.contains_key(key));
        self.watch_feed
            .source_retries
            .retain(|key, _| targets.contains_key(key));
        self.watch_feed
            .retained
            .retain(|key, _| targets.contains_key(key));
        self.watch_feed
            .sources
            .retain(|key, _| targets.contains_key(key));
        self.watch_feed.observations.retain(|key, _| {
            targets.contains_key(key)
                || self
                    .application
                    .runtime
                    .has_published_snapshot(&key.0, &key.1)
        });
        self.watch_feed
            .checking
            .retain(|(key, _, _), _| self.watch_feed.files.contains_key(key));
        let initial: std::collections::BTreeSet<_> =
            std::mem::take(&mut self.watch_feed.initial_reads)
                .into_iter()
                .map(|(_, runtime, id)| self.watch_target(&runtime, &id))
                .collect();
        let control_history_changes = self.control_history_changes();
        let target_count = targets.len();
        let wait_count = self.change_waits.len();
        let runtime_count = stores.len();
        for (key, ((runtime, native_id), view, context)) in targets {
            let id = &key.1;
            let source = (runtime.clone(), native_id.clone());
            let source_changed = self
                .watch_feed
                .sources
                .insert(key.clone(), source.clone())
                .as_ref()
                != Some(&source);
            if self.application.runtime.cage_history_blocked(&runtime) {
                self.watch_feed.source_retries.remove(&key);
                continue;
            }
            let initial_read = initial.contains(&key) || source_changed;
            let needs_fallback = self
                .watch_feed
                .source_retries
                .get(&key)
                .is_some_and(|at| *at <= now);
            if self.application.runtime.owns_observed_projection(id)
                || stores
                    .get(&runtime)
                    .is_some_and(|store| self.native_files.covers(&store.sessions))
            {
                self.watch_feed.source_retries.remove(&key);
            } else if !self.watch_feed.source_retries.contains_key(&key) || needs_fallback {
                self.watch_feed
                    .source_retries
                    .insert(key.clone(), now + UNWATCHABLE_SOURCE_RETRY);
            }
            let changed = stores.get(&runtime).is_some_and(|store| {
                let by_path = native_id
                    .strip_prefix(runtime.as_str())
                    .and_then(|id| id.strip_prefix(':'))
                    .and_then(|native_id| files.touches_session(store, native_id));
                if let Some(changed) = by_path {
                    return changed;
                }
                files.touches(&store.sessions)
                    && self
                        .application
                        .runtime
                        .observed_source_path(&runtime, &native_id)
                        .is_none_or(|path| files.touches(&path))
            });
            if changed {
                self.application
                    .runtime
                    .observed_control_source_changed(&runtime, &native_id);
            }
            if initial_read
                || changed
                || needs_fallback
                || recovered.contains(&runtime)
                || control_history_changes.contains(&key)
            {
                refresh_activity |= stores.contains_key(&runtime);
                self.watch_feed.retained.remove(&key);
                self.watch_feed.file_epoch = self.watch_feed.file_epoch.wrapping_add(1);
                self.watch_feed
                    .file_events
                    .insert(key.clone(), self.watch_feed.file_epoch);
                self.application.runtime.observed_source_changed(id);
            }
            let request = self.application.runtime.take_observed_source_refresh(id);
            self.submit_source_refresh(view, context, self.owner_sender.clone(), request);
        }
        if refresh_activity {
            self.application.runtime.native_files_changed();
        }
        let source_planning = started.elapsed() - activity_and_stores - file_planning;
        let delivery_started = Instant::now();
        self.deliver_change_waits();
        if started.elapsed() >= Duration::from_millis(50)
            && self.watch_feed.last_slow_pass.is_none_or(|last| {
                started.saturating_duration_since(last) >= Duration::from_secs(60)
            })
        {
            self.watch_feed.last_slow_pass = Some(started);
            let targets = self.watch_feed.diagnostic_targets();
            tracing::warn!(target: "velune_application", event = "slow_change_pass",
                phase = "changes", item_count = target_count as u64, runtime_count = runtime_count as u64, wait_count = wait_count as u64, diagnostic_targets = targets.as_str(),
                elapsed_ms = started.elapsed().as_millis() as u64,
                activity_and_stores_ms = activity_and_stores.as_millis() as u64,
                file_planning_ms = file_planning.as_millis() as u64,
                source_planning_ms = source_planning.as_millis() as u64,
                delivery_ms = delivery_started.elapsed().as_millis() as u64);
        }
    }

    fn deliver_change_waits(&mut self) {
        let now = Instant::now();
        let composer = self.application.composer.revision();
        let waits = std::mem::take(&mut self.change_waits);
        for wait in waits {
            let changes: Vec<_> = wait
                .watches
                .iter()
                .filter_map(|watch| {
                    self.observe_transcript(&wait.origin, watch, now, wait.deadline)
                })
                .collect();
            let list_moved = wait.list.is_some_and(|since| since != self.list_feed.token);
            let composer_moved = wait.composer.is_some_and(|since| since != composer);
            if changes
                .iter()
                .any(|change| !matches!(change.update, SnapshotUpdate::Unchanged))
            {
                self.application
                    .runtime
                    .publish_data_change(velune_application_api::DataTopic::SessionInfo);
            }
            let topics = self
                .application
                .runtime
                .data_changes
                .changes_since(&wait.topics);
            if list_moved
                || composer_moved
                || !changes.is_empty()
                || !topics.is_empty()
                || now >= wait.deadline
            {
                let _ = wait.reply.send(Ok(ApplicationReply {
                    revision: self.revision,
                    response: Response::AwaitChanges(ChangeNotice {
                        list: self.list_feed.token,
                        composer,
                        conversations: changes,
                        topics,
                    }),
                    host_clock_unix_ms: None,
                }));
            } else {
                self.change_waits.push(wait);
            }
        }
        self.watch_feed
            .cold_reads
            .retain(|(key, _, _), _| self.watch_feed.files.contains_key(key));
    }

    fn observe_transcript(
        &mut self,
        origin: &WaitOrigin,
        watch: &ConversationWatch,
        now: Instant,
        deadline: Instant,
    ) -> Option<ConversationChange> {
        let target = self.watch_target(&watch.runtime_id, &watch.conversation_id);
        let key = cold_read_key(origin, watch, watch.since);
        let cold = self.finish_cold_read(origin, watch);
        let retained = self.retained_update(origin, watch);
        let cold_completed = cold.is_some();
        let cold_failed = cold.as_ref().is_some_and(Result::is_err);
        let retained_failed = matches!(&retained, Some(Ok((_, Some(_)))));
        let (update, observed) = if let Some(Err(failure)) = cold.as_ref() {
            (
                retained
                    .and_then(Result::ok)
                    .map(|(update, _)| update)
                    .unwrap_or(SnapshotUpdate::Unchanged),
                Some(Some(failure.clone())),
            )
        } else if let Some(result) = retained {
            match result {
                Ok((update, failure)) => (update, Some(failure)),
                Err(failure) => (SnapshotUpdate::Unchanged, Some(Some(failure))),
            }
        } else if let Some(result) = cold {
            match result {
                Ok(update) => (update, Some(None)),
                Err(failure) => (SnapshotUpdate::Unchanged, Some(Some(failure))),
            }
        } else {
            (SnapshotUpdate::Unchanged, None)
        };
        let state = self
            .watch_feed
            .observations
            .entry(target.clone())
            .or_default();
        if retained_failed {
            state.source_owns_retry();
        }
        // A cached healthy projection cannot settle a failed cold read. Retry
        // that read until it succeeds or the retained source takes over.
        let observed =
            if matches!(observed, Some(None)) && state.cold_retry_pending() && !cold_completed {
                None
            } else {
                observed
            };
        let has_observation = observed.is_some();
        if let Some(failure) = observed {
            state.settle(failure);
        }
        if cold_failed && !retained_failed {
            state.cold_failed(now);
        }
        let observation = state.change_since(watch.observation_cursor);
        let retry_ready = state.retry_ready(now);
        let cold_retry = state.cold_retry_pending();
        if !has_observation
            && !self
                .watch_feed
                .checking
                .keys()
                .any(|((_, runtime, id), _, _)| self.watch_target(runtime, id) == target)
            && (cold_retry
                || !self
                    .watch_feed
                    .retained
                    .get(&target)
                    .is_some_and(|value| matches!(value, Ok(Some(_)))))
            && retry_ready
            && now < deadline
        {
            self.start_cold_read(origin, watch, key, now);
        }
        if matches!(update, SnapshotUpdate::Unchanged) && observation.is_none() {
            return None;
        }
        Some(ConversationChange {
            runtime_id: watch.runtime_id.clone(),
            conversation_id: watch.conversation_id.clone(),
            since: watch.since,
            update,
            observation,
        })
    }

    fn start_cold_read(
        &mut self,
        origin: &WaitOrigin,
        watch: &ConversationWatch,
        key: ColdReadKey,
        now: Instant,
    ) {
        let source = self.source_version(watch);
        if self.watch_feed.cold_reads.get(&key) == Some(&source) {
            return;
        }
        let (reply, receiver) = mpsc::channel();
        let job = Job::Execute(CommandRequest {
            view: origin.view.clone(),
            context: origin.context.clone(),
            command: Box::new(Command::ReadSnapshotUpdate {
                runtime_id: watch.runtime_id.clone(),
                conversation_id: watch.conversation_id.clone(),
                since: watch.since,
            }),
            cancellation: None,
            queued_at: now,
            history_completion: self.owner_sender.clone(),
            dispatch: origin.dispatch.clone(),
            span: origin.span.clone(),
            reply: reply.into(),
        });
        if self.owner_sender.send(job).is_ok() {
            self.watch_feed
                .checking
                .insert(key, ColdCheck { source, receiver });
        }
    }

    fn retained_update(
        &mut self,
        origin: &WaitOrigin,
        watch: &ConversationWatch,
    ) -> Option<Result<(SnapshotUpdate, Option<Failure>), Failure>> {
        let key = self.watch_target(&watch.runtime_id, &watch.conversation_id);
        let remote = origin.context.is_some();
        let runtime = if let Some(published) = self.watch_feed.retained.get(&key) {
            published.clone()
        } else {
            let published = self.with_view(origin.view.id(), remote, |application| {
                application
                    .runtime
                    .publish_retained_transcript(&key.0, &key.1)
                    .map(|runtime| {
                        runtime.map(|runtime| RetainedTranscript {
                            runtime,
                            failure: application.runtime.retained_history_failure(&key.0, &key.1),
                        })
                    })
                    .map_err(Failure::from)
            });
            self.watch_feed
                .retained
                .insert(key.clone(), published.clone());
            published
        };
        let retained = match runtime {
            Ok(Some(retained)) => retained,
            Ok(None) => return None,
            Err(_) => return None,
        };
        let Some(update) = self.application.runtime.published_transcript_update(
            &retained.runtime,
            &key.1,
            watch.since,
        ) else {
            // A watch without an observation lease may have lost its delivery
            // entry to retention. Re-materialize it on the next owner pass.
            self.watch_feed.retained.remove(&key);
            return None;
        };
        self.watch_feed
            .cold_reads
            .remove(&cold_read_key(origin, watch, watch.since));
        if !remote || matches!(update, SnapshotUpdate::Unchanged) {
            return Some(Ok((update, retained.failure)));
        }
        Some(
            self.application
                .remote_response(Response::ReadSnapshotUpdate(update))
                .map(|response| {
                    let Response::ReadSnapshotUpdate(update) = response else {
                        unreachable!("snapshot update response");
                    };
                    (update, retained.failure)
                }),
        )
    }

    fn finish_cold_read(
        &mut self,
        origin: &WaitOrigin,
        watch: &ConversationWatch,
    ) -> Option<Result<SnapshotUpdate, Failure>> {
        let key = self
            .watch_feed
            .checking
            .keys()
            .find(|(key, _, _)| key == &watch_key(origin, watch))?
            .clone();
        let checking = self.watch_feed.checking.get(&key)?;
        let response = match checking.receiver.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return None,
            Ok(Ok(ApplicationReply {
                response: Response::ReadSnapshotUpdate(update),
                ..
            })) => Ok(update),
            Ok(Err(failure)) => Err(failure),
            _ => Err(Failure::new(FailureClass::Closed, "会话读取未返回结果")),
        };
        let source = checking.source;
        self.watch_feed.checking.remove(&key);
        if key != cold_read_key(origin, watch, watch.since) {
            return Some(response.map(|_| SnapshotUpdate::Unchanged));
        }
        if let Ok(update) = &response {
            let cursor = match update {
                SnapshotUpdate::Changed { snapshot } => snapshot.cursor,
                _ => watch.since,
            };
            self.watch_feed
                .cold_reads
                .retain(|(previous, _, _), _| previous != &key.0);
            self.watch_feed
                .cold_reads
                .insert(cold_read_key(origin, watch, cursor), source);
        } else {
            self.watch_feed.cold_reads.remove(&key);
        }
        Some(response)
    }
}

fn watch_key(origin: &WaitOrigin, watch: &ConversationWatch) -> WatchKey {
    (
        origin.view.id().clone(),
        watch.runtime_id.clone(),
        watch.conversation_id.clone(),
    )
}

fn cold_read_key(
    origin: &WaitOrigin,
    watch: &ConversationWatch,
    cursor: TranscriptCursor,
) -> ColdReadKey {
    (watch_key(origin, watch), cursor.generation, cursor.sequence)
}

#[cfg(test)]
mod failure_tests;

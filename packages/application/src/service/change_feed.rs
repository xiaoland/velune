use super::*;
use crate::local::OwnerEvent;
use std::collections::BTreeSet;
use velune_application_api::{
    ChangeNotice, ConversationChange, ConversationWatch, DataCursor, MAX_CHANGE_WAIT_MS,
    MAX_WATCHED_CONVERSATIONS, SnapshotUpdate, TranscriptCursor,
};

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
    watches: Vec<WatchProgress>,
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

struct WatchProgress {
    watch: ConversationWatch,
    checking: Option<(
        SourceVersion,
        mpsc::Receiver<Result<ApplicationReply, Failure>>,
    )>,
}

const WATCH_LEASE: Duration = Duration::from_secs(6);

struct FileWatch {
    context: Option<ExecutionContext>,
    expires: Instant,
}

#[derive(Default)]
pub(super) struct WatchFeed {
    cold_reads: BTreeMap<ColdReadKey, SourceVersion>,
    retained: BTreeMap<TranscriptTarget, Result<Option<String>, Failure>>,
    files: BTreeMap<WatchKey, FileWatch>,
    lists: BTreeMap<ClientViewId, FileWatch>,
    subscriptions: BTreeMap<ClientViewId, Instant>,
    initial_reads: std::collections::BTreeSet<WatchKey>,
    roots: std::collections::BTreeSet<std::path::PathBuf>,
    file_events: BTreeMap<TranscriptTarget, u64>,
    sources: BTreeMap<TranscriptTarget, TranscriptTarget>,
    source_retries: BTreeMap<TranscriptTarget, Instant>,
    file_epoch: u64,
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
        let watches = conversations
            .into_iter()
            .map(|watch| WatchProgress {
                watch,
                checking: None,
            })
            .collect();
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

    fn publish_list_activity(&mut self) {
        let mut activity = self.application.runtime.published_activity();
        activity.sort_by(|a, b| {
            (&a.context_runtime_id, &a.conversation_id)
                .cmp(&(&b.context_runtime_id, &b.conversation_id))
        });
        let side_chats = self.application.runtime.side_chat_activity();
        if self.list_feed.revision != self.revision
            || self.list_feed.activity != activity
            || self.list_feed.side_chats != side_chats
        {
            self.list_feed.side_chats = side_chats;
            self.list_feed.revision = self.revision;
            self.list_feed.activity = activity;
            self.list_feed.advance();
            self.application
                .runtime
                .publish_data_change(velune_application_api::DataTopic::SessionInfo);
        }
    }

    pub(super) fn advance_change_waits(&mut self) {
        if self.application.runtime.collect_external_turns() {
            self.watch_feed.retained.clear();
        }
        self.publish_list_activity();
        let stores = self.application.runtime.native_file_stores();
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
                    reply,
                    self.owner_sender.clone(),
                );
            }
        }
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
        let initial: std::collections::BTreeSet<_> =
            std::mem::take(&mut self.watch_feed.initial_reads)
                .into_iter()
                .map(|(_, runtime, id)| self.watch_target(&runtime, &id))
                .collect();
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
            if initial_read || changed || needs_fallback || recovered.contains(&runtime) {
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
        let now = Instant::now();
        let composer = self.application.composer.revision();
        let waits = std::mem::take(&mut self.change_waits);
        'wait: for mut wait in waits {
            let mut changes = Vec::new();
            for progress in &mut wait.watches {
                let retained = self.retained_update(&wait.origin, &progress.watch);
                let response = match retained {
                    Some(result) => {
                        progress.checking = None;
                        result
                    }
                    None => match self.finish_cold_read(&wait.origin, progress) {
                        Some(result) => result,
                        None => continue,
                    },
                };
                match response {
                    Ok(SnapshotUpdate::Unchanged) => {}
                    Ok(update) => changes.push(ConversationChange {
                        runtime_id: progress.watch.runtime_id.clone(),
                        conversation_id: progress.watch.conversation_id.clone(),
                        since: progress.watch.since,
                        update,
                    }),
                    Err(failure) => {
                        let _ = wait.reply.send(Err(failure));
                        continue 'wait;
                    }
                }
            }
            let list_moved = wait.list.is_some_and(|since| since != self.list_feed.token);
            let composer_moved = wait.composer.is_some_and(|since| since != composer);
            if !changes.is_empty() {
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
                }));
                continue;
            }
            for progress in &mut wait.watches {
                if progress.checking.is_some()
                    || self
                        .watch_feed
                        .retained
                        .get(&self.watch_target(
                            &progress.watch.runtime_id,
                            &progress.watch.conversation_id,
                        ))
                        .is_some_and(|projection| matches!(projection, Ok(Some(_))))
                {
                    continue;
                }
                let source = self.source_version(&progress.watch);
                if self.watch_feed.cold_reads.get(&cold_read_key(
                    &wait.origin,
                    &progress.watch,
                    progress.watch.since,
                )) == Some(&source)
                {
                    continue;
                }
                let (reply, receiver) = mpsc::channel();
                let job = Job::Execute(CommandRequest {
                    view: wait.origin.view.clone(),
                    context: wait.origin.context.clone(),
                    command: Box::new(Command::ReadSnapshotUpdate {
                        runtime_id: progress.watch.runtime_id.clone(),
                        conversation_id: progress.watch.conversation_id.clone(),
                        since: progress.watch.since,
                    }),
                    cancellation: None,
                    queued_at: now,
                    history_completion: self.owner_sender.clone(),
                    dispatch: wait.origin.dispatch.clone(),
                    span: wait.origin.span.clone(),
                    reply,
                });
                if self.owner_sender.send(job).is_ok() {
                    progress.checking = Some((source, receiver));
                }
            }
            self.change_waits.push(wait);
        }
        if self.watch_feed.cold_reads.len() > MAX_CHANGE_WAITS * MAX_WATCHED_CONVERSATIONS {
            self.watch_feed.cold_reads.retain(|key, _| {
                self.change_waits.iter().any(|wait| {
                    wait.watches.iter().any(|progress| {
                        cold_read_key(&wait.origin, &progress.watch, progress.watch.since) == *key
                    })
                })
            });
        }
    }
    fn retained_update(
        &mut self,
        origin: &WaitOrigin,
        watch: &ConversationWatch,
    ) -> Option<Result<SnapshotUpdate, Failure>> {
        let key = self.watch_target(&watch.runtime_id, &watch.conversation_id);
        let remote = origin.context.is_some();
        let runtime = if let Some(published) = self.watch_feed.retained.get(&key) {
            published.clone()
        } else {
            let published = self.with_view(origin.view.id(), remote, |application| {
                application
                    .runtime
                    .publish_retained_transcript(&key.0, &key.1)
                    .map_err(Failure::from)
            });
            self.watch_feed
                .retained
                .insert(key.clone(), published.clone());
            published
        };
        let runtime = match runtime {
            Ok(Some(runtime)) => runtime,
            Ok(None) => return None,
            Err(failure) if failure.phase == "history_source_validation" => {
                return Some(Err(failure));
            }
            Err(_) => return None,
        };
        let Some(update) =
            self.application
                .runtime
                .published_transcript_update(&runtime, &key.1, watch.since)
        else {
            // A watch without an observation lease may have lost its delivery
            // entry to retention. Re-materialize it on the next owner pass.
            self.watch_feed.retained.remove(&key);
            return None;
        };
        self.watch_feed
            .cold_reads
            .remove(&cold_read_key(origin, watch, watch.since));
        if !remote || matches!(update, SnapshotUpdate::Unchanged) {
            return Some(Ok(update));
        }
        Some(
            self.application
                .remote_response(Response::ReadSnapshotUpdate(update))
                .map(|response| {
                    let Response::ReadSnapshotUpdate(update) = response else {
                        unreachable!("snapshot update response");
                    };
                    update
                }),
        )
    }

    fn finish_cold_read(
        &mut self,
        origin: &WaitOrigin,
        progress: &mut WatchProgress,
    ) -> Option<Result<SnapshotUpdate, Failure>> {
        let (source, checking) = progress.checking.as_ref()?;
        let response = match checking.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return None,
            Ok(Ok(ApplicationReply {
                response: Response::ReadSnapshotUpdate(update),
                ..
            })) => Ok(update),
            Ok(Err(failure)) if failure.phase == "history_source_validation" => Err(failure),
            _ => Ok(SnapshotUpdate::Unchanged),
        };
        let cursor = match &response {
            Ok(SnapshotUpdate::Changed { snapshot }) => snapshot.cursor,
            _ => progress.watch.since,
        };
        self.watch_feed
            .cold_reads
            .insert(cold_read_key(origin, &progress.watch, cursor), *source);
        progress.checking = None;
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

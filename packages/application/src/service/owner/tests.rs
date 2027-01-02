use super::*;
use crate::ClientView;
use crate::{Options, service::CommandRequest};
use std::time::Duration;
use velune_test_support::TempRoot;

mod intents;
mod requests;
mod storage;

#[test]
fn owner_waits_without_ticks_and_wakes_for_parked_change_deadline() {
    let root = TempRoot::new("owner-events");
    let application = Application::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let (send, receive) = mpsc::channel();
    let mut owner = Owner::new(
        application,
        send.clone(),
        Default::default(),
        HistoryWorkers::start().unwrap(),
        CatalogWorker::start().unwrap(),
    );
    let receives = owner.receives.clone();
    let thread = std::thread::spawn(move || owner.run(receive, None));
    let fence = || {
        let (reply, impact) = mpsc::channel();
        send.send(Job::ShutdownImpact(reply)).unwrap();
        impact.recv_timeout(Duration::from_secs(5)).unwrap();
    };
    fence();
    fence();
    let before_idle = receives.load(Ordering::Relaxed);
    std::thread::sleep(Duration::from_millis(180));
    assert_eq!(receives.load(Ordering::Relaxed), before_idle);

    let (reply, notice) = mpsc::channel();
    let wait_ms = 125;
    let started = Instant::now();
    send.send(Job::Execute(CommandRequest {
        view: ClientView::Primary(ClientViewId("wait".into())),
        context: None,
        command: Box::new(Command::AwaitChanges {
            list: None,
            composer: None,
            conversations: Vec::new(),
            topics: Vec::new(),
            wait_ms,
        }),
        cancellation: None,
        queued_at: started,
        history_completion: send.clone(),
        dispatch: tracing::dispatcher::get_default(Clone::clone),
        span: tracing::Span::none(),
        reply: reply.into(),
    }))
    .unwrap();
    let deadline = started + Duration::from_millis(wait_ms.into());
    let response = notice
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(Instant::now() >= deadline);
    assert!(matches!(response.response, Response::AwaitChanges(_)));

    let (reply, closed) = mpsc::channel();
    send.send(Job::Close {
        stop_work: true,
        reply,
    })
    .unwrap();
    closed
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    thread.join().unwrap();
}

#[cfg(unix)]
thread_local! {
    static EVAL_STEPS: std::cell::RefCell<Option<mpsc::Sender<(&'static str, Duration)>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(unix)]
pub(super) fn eval_step_kind(job: &Job) -> Option<&'static str> {
    use crate::service::history_workers::HistoryResult;

    Some(match job {
        Job::HistoryFinished(job) => match job.result {
            HistoryResult::ListSourceIndexed(..) => "list_source_indexed",
            HistoryResult::ListSourceSummarized(_) => "list_source_summarized",
            HistoryResult::ListRefreshed => "list_refreshed",
            HistoryResult::ListWindowRead(_) => "list_window_read",
            HistoryResult::TurnFailures(_) => "turn_failures_installed",
            _ => "other_history_completion",
        },
        Job::Execute(request) => match *request.command {
            Command::ReadConfiguration => "first_page_execute",
            Command::ReadIndexedConversationDirectory => "indexed_directory_step",
            Command::SearchConversations { .. } => "search_step",
            Command::ShowArchivedConversations { archived: true } => "show_archived_step",
            Command::ShowArchivedConversations { archived: false } => "show_active_step",
            Command::ProbeAgentRuntime { .. } => "probe",
            Command::ReadAgentRuntime { .. } => "auth_read",
            Command::ListAgentRuntimes => "auth_list",
            Command::RunRuntimeCommand { .. } => "runtime_command",
            Command::UploadAttachment { .. } => "attachment",
            _ => "other_execute",
        },
        Job::ListProjection(_) => "list_projection",
        Job::Progress(_) => "progress",
        Job::McpContinuation(_) => "continuation",
        _ => return None,
    })
}

#[cfg(target_os = "macos")]
mod receipts;

#[cfg(unix)]
pub(super) fn record_eval_step(kind: &'static str, elapsed: Duration) {
    EVAL_STEPS.with_borrow(|sender| {
        if let Some(sender) = sender {
            let _ = sender.send((kind, elapsed));
        }
    });
}

#[cfg(unix)]
fn report_samples(eval: &str, case: &str, rows: usize, samples: &mut [Duration]) {
    samples.sort_unstable();
    let percentile = |percent: usize| {
        samples[(samples.len() * percent).div_ceil(100) - 1].as_secs_f64() * 1000.0
    };
    eprintln!(
        "{eval} case={case} rows={rows} samples={} p50_ms={:.3} p95_ms={:.3} max_ms={:.3}",
        samples.len(),
        percentile(50),
        percentile(95),
        percentile(100),
    );
}

#[cfg(unix)]
fn synthetic_id(index: usize) -> String {
    format!("00000000-0000-4000-8000-{index:012x}")
}

/// Isolated synthetic Claude history shared by the async evals.
#[cfg(unix)]
struct SyntheticClaude {
    agent: std::path::PathBuf,
    workspace: std::path::PathBuf,
    history: std::path::PathBuf,
    binary: std::path::PathBuf,
}

#[cfg(unix)]
impl SyntheticClaude {
    fn new(root: &TempRoot) -> Self {
        let agent = root.join("claude");
        let workspace = root.join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let project = workspace
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>();
        let history = agent.join("projects").join(project);
        std::fs::create_dir_all(&history).unwrap();
        let binary = root.executable(
            "unused-claude",
            "#!/bin/sh\nprintf '2.1.286 (Claude Code)\\n'\n",
        );
        Self {
            agent,
            workspace,
            history,
            binary,
        }
    }

    fn write_history(&self, from: usize, to: usize) {
        for index in from..to {
            let native_id = synthetic_id(index);
            let record = serde_json::json!({
                "uuid": native_id, "sessionId": native_id, "cwd": self.workspace,
                "type": "user", "timestamp": "2026-01-01T00:00:00Z",
                "message": { "role": "user", "content": "synthetic history entry" },
            });
            std::fs::write(
                self.history.join(format!("{native_id}.jsonl")),
                format!("{record}\n"),
            )
            .unwrap();
        }
    }

    fn open(&self, root: &TempRoot) -> crate::service::ApplicationService {
        let app = crate::service::ApplicationService::open(Options {
            home_directory: root.to_path_buf(),
            resources_directory: root.to_path_buf(),
        })
        .unwrap();
        app.execute(
            ClientViewId("async-browser".into()),
            Command::UpsertRuntimeWithExecution {
                runtime: serde_json::from_value(serde_json::json!({
                    "id": "claude", "name": "Claude fixture", "enabled": true,
                    "typeId": "claude-code-2.1", "gatewayId": "default",
                    "settings": { "binary": self.binary, "agentDir": self.agent },
                }))
                .unwrap(),
                execution: crate::RuntimeExecution {
                    home: crate::RuntimeHome::Existing {
                        path: root.to_string_lossy().into_owned(),
                    },
                    ..Default::default()
                },
            },
        )
        .unwrap();
        app
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "collect owner and first-page timings using an isolated history directory"]
fn async_slice1_eval() {
    use velune_application_api::{ConversationWatch, TranscriptCursor};

    fn report(case: &str, rows: usize, samples: &mut [Duration]) {
        report_samples("async_slice1_eval", case, rows, samples);
    }

    const SAMPLES: usize = 30;
    let root = TempRoot::new("async-slice1");
    let state_file = root.join("synthetic-state.json");
    for size in [4_096, 32_768, 262_144] {
        let bytes = format!("{{\"state\":\"{}\"}}", "x".repeat(size - 12));
        assert_eq!(bytes.len(), size);
        crate::repository::commit(&state_file, bytes.as_bytes()).unwrap();
        let mut writes = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let started = Instant::now();
            crate::repository::commit(&state_file, bytes.as_bytes()).unwrap();
            writes.push(started.elapsed());
        }
        report("json_write_bytes", size, &mut writes);
    }

    let fixture = SyntheticClaude::new(&root);
    let history = fixture.history.clone();
    let id = synthetic_id;
    let mut written = 0;
    for rows in [40, 10_000, 50_000] {
        fixture.write_history(written, rows);
        written = rows;

        let app = fixture.open(&root);
        let view = ClientViewId("async-browser".into());
        let execute = |command| app.execute(view.clone(), command).unwrap();
        let (send_step, steps) = mpsc::channel();
        app.sender
            .send(Job::McpContinuation(Box::new(move |_| {
                EVAL_STEPS.replace(Some(send_step));
            })))
            .unwrap();
        let mut first_page = Vec::with_capacity(SAMPLES);
        let mut directory = Vec::with_capacity(SAMPLES);
        for sample in 0..=SAMPLES {
            let started = Instant::now();
            let configuration = app
                .execute(
                    ClientViewId(format!("async-first-page-{sample}")),
                    Command::ReadConfiguration,
                )
                .unwrap();
            let elapsed = started.elapsed();
            let Response::ReadConfiguration(configuration) = configuration else {
                panic!("expected first page");
            };
            assert!(!configuration.conversations.is_empty());
            if sample == 0 {
                report("first_page_first_read", rows, &mut [elapsed]);
            } else {
                first_page.push(elapsed);
            }

            let started = Instant::now();
            let result = execute(Command::ReadIndexedConversationDirectory);
            let elapsed = started.elapsed();
            let Response::ReadIndexedConversationDirectory(
                crate::IndexedDirectory::Complete { snapshot }
                | crate::IndexedDirectory::Partial { snapshot, .. },
            ) = result
            else {
                panic!("expected an indexed first page");
            };
            assert!(!snapshot.conversations.is_empty());
            if sample != 0 {
                directory.push(elapsed);
            } else {
                // Flush the warmup timings after the owner has finished the command.
                app.shutdown_impact().unwrap();
                for _ in steps.try_iter() {}
            }
        }
        let (done, fence) = mpsc::channel();
        app.sender
            .send(Job::McpContinuation(Box::new(move |_| {
                EVAL_STEPS.replace(None);
                let _ = done.send(());
            })))
            .unwrap();
        fence.recv_timeout(Duration::from_secs(20)).unwrap();
        let mut measured_steps = std::collections::BTreeMap::<_, Vec<_>>::new();
        for (kind, elapsed) in steps.try_iter() {
            measured_steps.entry(kind).or_default().push(elapsed);
        }
        for (kind, mut durations) in measured_steps {
            report(kind, rows, &mut durations);
        }

        let conversations: Vec<_> = (0..8)
            .map(|index| ConversationWatch {
                observation_cursor: 0,
                runtime_id: "claude".into(),
                conversation_id: format!("claude:{}", id(index)),
                since: TranscriptCursor {
                    generation: 0,
                    sequence: 0,
                },
            })
            .collect();
        let measure = |file: Option<std::path::PathBuf>| {
            // Renew the eight file subscriptions without keeping a long poll parked.
            execute(Command::AwaitChanges {
                list: None,
                composer: None,
                conversations: conversations.clone(),
                topics: Vec::new(),
                wait_ms: 0,
            });
            let (report, result) = mpsc::channel();
            let started = Instant::now();
            app.sender
                .send(Job::McpContinuation(Box::new(move |owner| {
                    if let Some(path) = file {
                        owner.native_files.inject_path(path);
                    }
                    let began = Instant::now();
                    owner.advance_event(OwnerEvent::Changes);
                    let _ = report.send((began - started, began.elapsed()));
                })))
                .unwrap();
            result.recv_timeout(Duration::from_secs(20)).unwrap()
        };
        measure(None);
        let mut idle = Vec::with_capacity(SAMPLES);
        let mut idle_queue = Vec::with_capacity(SAMPLES);
        let mut changed = Vec::with_capacity(SAMPLES);
        let mut changed_queue = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let (queued, step) = measure(None);
            idle.push(step);
            idle_queue.push(queued);
        }
        let path = history.join(format!("{}.jsonl", id(0)));
        for _ in 0..SAMPLES {
            let (queued, step) = measure(Some(path.clone()));
            changed.push(step);
            changed_queue.push(queued);
        }
        report("first_page", rows, &mut first_page);
        report("indexed_directory", rows, &mut directory);
        report("no_file_step", rows, &mut idle);
        report("no_file_queue", rows, &mut idle_queue);
        report("file_step", rows, &mut changed);
        report("file_queue", rows, &mut changed_queue);
        app.close(true).unwrap();
    }
}

/// Measures search, archive-view and active-view owner steps, the end-to-end
/// replies and a light request from a second view while each one runs.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "collect owner timings for search and archive views using an isolated history directory"]
fn async_slice2_eval() {
    use crate::config::{ConversationMarks, ConversationOrganization};
    use crate::service::ApplicationService;

    fn report(case: &str, rows: usize, samples: &mut [Duration]) {
        report_samples("async_slice2_eval", case, rows, samples);
    }

    fn work() -> (u64, u64) {
        use std::sync::atomic::Ordering::Relaxed;
        (
            crate::local::PROJECTED_ROWS.load(Relaxed),
            crate::local::LISTED_REBUILT.load(Relaxed),
        )
    }

    /// Runs `operation` on its own thread and times a second view's light request
    /// issued while the owner is busy with it.
    fn measured(
        app: &ApplicationService,
        view: &ClientViewId,
        command: Command,
        light: &mut Vec<Duration>,
    ) -> (Duration, Response) {
        let started = Instant::now();
        let (response, light_time) = std::thread::scope(|scope| {
            let operation = scope.spawn(|| app.execute(view.clone(), command).unwrap());
            std::thread::sleep(Duration::from_millis(2));
            let light_started = Instant::now();
            app.execute(
                ClientViewId("async-light".into()),
                Command::ReadComposerOwner,
            )
            .unwrap();
            let light_time = light_started.elapsed();
            (operation.join().unwrap(), light_time)
        });
        light.push(light_time);
        (started.elapsed(), response)
    }

    fn drain(
        app: &ApplicationService,
        steps: &mpsc::Receiver<(&'static str, Duration)>,
        rows: usize,
        prefix: &str,
    ) {
        app.shutdown_impact().unwrap();
        let mut grouped = std::collections::BTreeMap::<_, Vec<_>>::new();
        for (kind, elapsed) in steps.try_iter() {
            grouped.entry(kind).or_default().push(elapsed);
        }
        for (kind, mut durations) in grouped {
            report_samples(
                "async_slice2_eval",
                &format!("{prefix}_{kind}"),
                rows,
                &mut durations,
            );
        }
    }

    fn observe(app: &ApplicationService) -> mpsc::Receiver<(&'static str, Duration)> {
        let (send_step, steps) = mpsc::channel();
        app.sender
            .send(Job::McpContinuation(Box::new(move |_| {
                EVAL_STEPS.replace(Some(send_step));
            })))
            .unwrap();
        steps
    }

    let root = TempRoot::new("async-slice2");
    let fixture = SyntheticClaude::new(&root);
    let mut written = 0;
    // `VELUNE_EVAL_ROWS=10000,50000` selects the tiers when profiling one of them.
    let tiers: Vec<usize> = std::env::var("VELUNE_EVAL_ROWS").map_or_else(
        |_| vec![40, 10_000, 50_000],
        |rows| rows.split(',').map(|rows| rows.parse().unwrap()).collect(),
    );
    for rows in tiers {
        let samples = std::env::var("VELUNE_EVAL_SAMPLES")
            .map_or(if rows > 10_000 { 10 } else { 30 }, |samples| {
                samples.parse().unwrap()
            });
        fixture.write_history(written, rows);
        written = rows;
        let (repository, _) = crate::repository::Repository::open(&root).unwrap();
        let marks = |index: usize, archived: bool| ConversationMarks {
            conversation_id: format!("claude:{}", synthetic_id(index)),
            archived_at_unix_ms: archived.then_some(1),
            marked_unread: !archived,
            ..Default::default()
        };
        repository
            .store_conversation_organization(&ConversationOrganization {
                // The baseline can see the sole workspace. Give the candidate the same visible rows.
                read_baseline_unix_ms: crate::local::unix_ms_now(),
                conversations: (0..rows)
                    .step_by(25)
                    .map(|index| marks(index, true))
                    .chain((7..rows).step_by(50).map(|index| marks(index, false)))
                    .collect(),
                ..Default::default()
            })
            .unwrap();
        drop(repository);

        let view = ClientViewId("async-browser".into());
        let search = || Command::SearchConversations {
            text: "synthetic".into(),
        };
        let mut sink = Vec::new();

        // Cold: a fresh application whose history index was never read.
        let app = cold::open_for_list_eval(&fixture, &root);
        let steps = observe(&app);
        let (elapsed, response) = measured(&app, &view, search(), &mut sink);
        let Response::SearchConversations(found) = response else {
            panic!("expected search results");
        };
        eprintln!(
            "async_slice2_eval shape rows={rows} op=search_cold hits={} coverage={:?}",
            found.conversations.len(),
            std::mem::discriminant(&found.coverage)
        );
        report("search_cold_e2e", rows, &mut [elapsed]);
        report("search_cold_light", rows, &mut sink);
        cold::finish_list_preview(&app, &view, Response::SearchConversations(found));
        drain(&app, &steps, rows, "search_cold");
        app.close(true).unwrap();

        let app = cold::open_for_list_eval(&fixture, &root);
        let steps = observe(&app);
        let mut sink = Vec::new();
        let (elapsed, response) = measured(
            &app,
            &view,
            Command::ShowArchivedConversations { archived: true },
            &mut sink,
        );
        let Response::ShowArchivedConversations(shown) = response else {
            panic!("expected archive view");
        };
        eprintln!(
            "async_slice2_eval shape rows={rows} op=archive_cold rows_listed={}",
            shown.conversations.len()
        );
        report("archive_cold_e2e", rows, &mut [elapsed]);
        report("archive_cold_light", rows, &mut sink);
        cold::finish_list_preview(&app, &view, Response::ShowArchivedConversations(shown));
        drain(&app, &steps, rows, "archive_cold");
        app.close(true).unwrap();

        // Warm: the first list is installed before the measured requests.
        let app = cold::open_for_list_eval(&fixture, &root);
        app.execute(view.clone(), Command::ReadConfiguration)
            .unwrap();
        let steps = observe(&app);
        let mut first_search = Vec::new();
        let mut first_light = Vec::new();
        let (elapsed, first) = measured(&app, &view, search(), &mut first_light);
        first_search.push(elapsed);
        report("search_first_after_list_e2e", rows, &mut first_search);
        report("search_first_after_list_light", rows, &mut first_light);
        cold::finish_list_preview(&app, &view, first);
        let (mut hot, mut hot_light) = (Vec::new(), Vec::new());
        let (mut archived, mut archived_light) = (Vec::new(), Vec::new());
        let (mut active, mut active_light) = (Vec::new(), Vec::new());
        let (mut search_work, mut archive_work, mut active_work) = ((0, 0), (0, 0), (0, 0));
        let counted = |before: (u64, u64), total: &mut (u64, u64)| {
            let after = work();
            total.0 += after.0 - before.0;
            total.1 += after.1 - before.1;
        };
        for sample in 0..=samples {
            let before = work();
            let (elapsed, response) = measured(&app, &view, search(), &mut hot_light);
            if sample != 0 {
                counted(before, &mut search_work);
            }
            let Response::SearchConversations(found) = response else {
                panic!("expected search results");
            };
            assert!(!found.conversations.is_empty());
            let before = work();
            let (elapsed_archived, response) = measured(
                &app,
                &view,
                Command::ShowArchivedConversations { archived: true },
                &mut archived_light,
            );
            let Response::ShowArchivedConversations(shown) = response else {
                panic!("expected archive view");
            };
            assert!(!shown.conversations.is_empty());
            if sample != 0 {
                counted(before, &mut archive_work);
            }
            let before = work();
            let (elapsed_active, _) = measured(
                &app,
                &view,
                Command::ShowArchivedConversations { archived: false },
                &mut active_light,
            );
            if sample == 0 {
                hot_light.clear();
                archived_light.clear();
                active_light.clear();
                app.shutdown_impact().unwrap();
                for _ in steps.try_iter() {}
            } else {
                counted(before, &mut active_work);
                hot.push(elapsed);
                archived.push(elapsed_archived);
                active.push(elapsed_active);
            }
        }
        // The first screen and the hot directory share the installed list.
        for (case, total) in [
            ("search_hot", search_work),
            ("archive_open", archive_work),
            ("active_return", active_work),
        ] {
            eprintln!(
                "async_slice2_eval work case={case} rows={rows} requests={samples} projected_per_request={} rebuilt_per_request={}",
                total.0 / samples as u64,
                total.1 / samples as u64,
            );
        }
        let (mut first_screen, mut directory, mut directory_light) =
            (Vec::new(), Vec::new(), Vec::new());
        let (mut first_work, mut directory_work) = ((0, 0), (0, 0));
        for sample in 0..=samples {
            let before = work();
            let started = Instant::now();
            let Response::ReadConfiguration(page) = app
                .execute(
                    ClientViewId(format!("async-first-screen-{sample}")),
                    Command::ReadConfiguration,
                )
                .unwrap()
            else {
                panic!("expected first screen");
            };
            assert!(!page.conversations.is_empty());
            let elapsed = started.elapsed();
            let between = work();
            let (elapsed_directory, _) = measured(
                &app,
                &view,
                Command::ReadIndexedConversationDirectory,
                &mut directory_light,
            );
            if sample == 0 {
                directory_light.clear();
            } else {
                counted(before, &mut first_work);
                // The first screen's share is subtracted below; keep the directory's.
                let after = work();
                directory_work.0 += after.0 - between.0;
                directory_work.1 += after.1 - between.1;
                first_screen.push(elapsed);
                directory.push(elapsed_directory);
            }
        }
        first_work.0 -= directory_work.0;
        first_work.1 -= directory_work.1;
        for (case, total) in [
            ("list_first_screen", first_work),
            ("directory_hot", directory_work),
        ] {
            eprintln!(
                "async_slice2_eval work case={case} rows={rows} requests={samples} projected_per_request={} rebuilt_per_request={}",
                total.0 / samples as u64,
                total.1 / samples as u64,
            );
        }
        report("list_first_screen_e2e", rows, &mut first_screen);
        report("directory_hot_e2e", rows, &mut directory);
        report("directory_hot_light", rows, &mut directory_light);
        report("search_hot_e2e", rows, &mut hot);
        report("search_hot_light", rows, &mut hot_light);
        report("archive_open_e2e", rows, &mut archived);
        report("archive_open_light", rows, &mut archived_light);
        report("active_switch_e2e", rows, &mut active);
        report("active_switch_light", rows, &mut active_light);
        drain(&app, &steps, rows, "warm");
        app.close(true).unwrap();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn unchanged_claude_history_preserves_pages_and_external_writes_refresh_them() {
    use crate::config::{ConversationMarks, ConversationOrganization};

    let root = TempRoot::new("unchanged-claude-history");
    let fixture = SyntheticClaude::new(&root);
    fixture.write_history(0, 5);
    let (repository, _) = crate::repository::Repository::open(&root).unwrap();
    let id = |index| format!("claude:{}", synthetic_id(index));
    repository
        .store_conversation_organization(&ConversationOrganization {
            read_baseline_unix_ms: crate::local::unix_ms_now(),
            conversations: vec![
                ConversationMarks {
                    conversation_id: id(0),
                    archived_at_unix_ms: Some(1),
                    marked_unread: true,
                    ..Default::default()
                },
                ConversationMarks {
                    conversation_id: id(1),
                    pinned_at_unix_ms: Some(1),
                    marked_unread: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        })
        .unwrap();
    drop(repository);

    let app = fixture.open(&root);
    let view = ClientViewId("archive-semantics".into());
    let list = |archived| {
        let Response::ShowArchivedConversations(snapshot) = app
            .execute(
                view.clone(),
                Command::ShowArchivedConversations { archived },
            )
            .unwrap()
        else {
            panic!("expected browser snapshot");
        };
        snapshot
    };
    let snapshot = |page: &crate::ConfigurationSnapshot| {
        serde_json::json!({
            "conversations": page.conversations,
            "groups": page.conversation_groups,
            "projects": page.conversation_projects,
            "directoryProjects": page.working_directory_projects,
            "archived": page.shows_archived,
            "failures": page.history_failures,
        })
    };

    let active = list(false);
    assert_eq!(active.conversations.len(), 4);
    assert!(
        active
            .conversations
            .iter()
            .any(|row| row.pinned && row.unread)
    );
    let archived = list(true);
    assert_eq!(archived.conversations.len(), 1);
    assert!(archived.conversations[0].archived && !archived.conversations[0].unread);
    assert_eq!(snapshot(&active), snapshot(&list(false)));
    assert_eq!(snapshot(&archived), snapshot(&list(true)));

    std::fs::remove_file(fixture.history.join(format!("{}.jsonl", synthetic_id(0)))).unwrap();
    fixture.write_history(5, 6);
    let native_id = synthetic_id(1);
    let record = serde_json::json!({
        "uuid": native_id, "sessionId": native_id, "cwd": fixture.workspace,
        "type": "user", "timestamp": "2026-01-01T00:00:00Z",
        "message": { "role": "user", "content": "updated by the native runtime" },
    });
    std::fs::write(
        fixture.history.join(format!("{native_id}.jsonl")),
        format!("{record}\n"),
    )
    .unwrap();

    assert!(list(true).conversations.is_empty());
    let refreshed = list(false);
    assert!(
        refreshed
            .conversations
            .iter()
            .any(|row| row.conversation.id == id(5))
    );
    let Response::SearchConversations(search) = app
        .execute(
            view,
            Command::SearchConversations {
                text: "updated by the native runtime".into(),
            },
        )
        .unwrap()
    else {
        panic!("expected search results");
    };
    assert_eq!(search.conversations.len(), 1);
    assert_eq!(search.conversations[0].conversation.id, id(1));
    assert!(search.conversations[0].pinned);
    app.close(true).unwrap();
}

#[cfg(unix)]
mod cold;

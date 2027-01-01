use super::{requests::test_request, *};
use crate::SearchCoverage;
use crate::config::{ConversationMarks, ConversationOrganization};
use crate::service::ApplicationService;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering::Relaxed;

fn observe(app: &ApplicationService) -> mpsc::Receiver<(&'static str, Duration)> {
    let (sender, receiver) = mpsc::channel();
    app.sender
        .send(Job::McpContinuation(Box::new(move |_| {
            EVAL_STEPS.replace(Some(sender));
        })))
        .unwrap();
    receiver
}

fn work() -> (u64, u64) {
    (
        crate::local::PROJECTED_ROWS.load(Relaxed),
        crate::local::LISTED_REBUILT.load(Relaxed),
    )
}

pub(super) fn open_for_list_eval(fixture: &SyntheticClaude, root: &TempRoot) -> ApplicationService {
    let app = fixture.open(root);
    // Compare the same first-page size with the historical 200-row baseline.
    let page = std::env::var("VELUNE_EVAL_PAGE").map_or(200, |value| value.parse().unwrap());
    app.execute(
        ClientViewId("async-browser".into()),
        Command::SetConversationBrowserLimits {
            limits: crate::ConversationBrowserLimits { page, total: page },
        },
    )
    .unwrap();
    app
}

pub(super) fn finish_list_preview(app: &ApplicationService, view: &ClientViewId, first: Response) {
    let command = match first {
        Response::SearchConversations(found) if matches!(found.coverage, SearchCoverage::Partial { ref pending, .. } if !pending.is_empty()) => {
            Command::SearchConversations {
                text: "synthetic".into(),
            }
        }
        Response::ShowArchivedConversations(list) if list.history_pending => {
            Command::ShowArchivedConversations { archived: true }
        }
        _ => return,
    };
    app.execute(view.clone(), command).unwrap();
}

#[test]
#[ignore = "measure cold archive and search with synthetic history"]
fn cold_first_page_eval() {
    let rows = std::env::var("VELUNE_EVAL_ROWS").map_or(10_000, |value| value.parse().unwrap());
    let samples = std::env::var("VELUNE_EVAL_SAMPLES").map_or(7, |value| value.parse().unwrap());
    let root = TempRoot::new("cold-first-page");
    let fixture = SyntheticClaude::new(&root);
    fixture.write_history(0, rows);
    let (repository, _) = crate::repository::Repository::open(&root).unwrap();
    repository
        .store_conversation_organization(&ConversationOrganization {
            read_baseline_unix_ms: crate::local::unix_ms_now(),
            conversations: (0..rows)
                .step_by(25)
                .map(|index| ConversationMarks {
                    conversation_id: format!("claude:{}", synthetic_id(index)),
                    archived_at_unix_ms: Some(1),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .unwrap();
    drop(repository);

    let view = ClientViewId("async-browser".into());
    let search = || Command::SearchConversations {
        text: "synthetic".into(),
    };
    let archive = || Command::ShowArchivedConversations { archived: true };
    let mut timings = BTreeMap::<String, Vec<Duration>>::new();
    for _ in 0..samples {
        for (name, command) in [("archive", archive()), ("search", search())] {
            let app = open_for_list_eval(&fixture, &root);
            let steps = observe(&app);
            let before = work();
            let started = Instant::now();
            let first = app.execute(view.clone(), command).unwrap();
            timings
                .entry(format!("{name}_first"))
                .or_default()
                .push(started.elapsed());
            let after = work();
            let (count, partial) = match first {
                Response::ShowArchivedConversations(list) => {
                    assert!(list.shows_archived);
                    assert!(list.conversations.iter().all(|row| row.archived));
                    (list.conversations.len(), list.history_pending)
                }
                Response::SearchConversations(found) => {
                    assert!(found.conversations.iter().all(|row| !row.archived));
                    (
                        found.conversations.len(),
                        matches!(found.coverage, SearchCoverage::Partial { .. }),
                    )
                }
                _ => panic!("unexpected first page"),
            };
            assert!(count > 0);
            eprintln!(
                "cold_first_page work case={name} count={count} partial={partial} projected={} rebuilt={}",
                after.0 - before.0,
                after.1 - before.1
            );

            match name {
                "search" => {
                    let Response::SearchConversations(found) =
                        app.execute(view.clone(), search()).unwrap()
                    else {
                        panic!("expected completed search");
                    };
                    assert_complete(&found.coverage);
                }
                _ => {
                    let Response::ShowArchivedConversations(list) =
                        app.execute(view.clone(), archive()).unwrap()
                    else {
                        panic!("expected completed archive");
                    };
                    assert!(
                        list.shows_archived
                            && !list.history_pending
                            && !list.conversations.is_empty()
                    );
                }
            }
            timings
                .entry(format!("{name}_complete"))
                .or_default()
                .push(started.elapsed());
            if name == "search" {
                app.execute(view.clone(), Command::ReadIndexedConversationDirectory)
                    .unwrap();
            }
            app.shutdown_impact().unwrap();
            for (kind, elapsed) in steps.try_iter() {
                timings
                    .entry(format!("{name}_{kind}"))
                    .or_default()
                    .push(elapsed);
            }
            app.close(true).unwrap();
        }
    }
    for (case, durations) in &mut timings {
        if case == "search_complete" {
            let milliseconds: Vec<_> = durations
                .iter()
                .map(|time| time.as_secs_f64() * 1000.0)
                .collect();
            eprintln!("cold_first_page raw case={case} rows={rows} values={milliseconds:?}");
        }
        report_samples("cold_first_page", case, rows, durations);
    }
    if std::env::var_os("VELUNE_EVAL_ENFORCE").is_some() {
        for case in ["archive_first", "search_first"] {
            let values = &timings[case];
            assert!(
                values[(values.len() * 95).div_ceil(100) - 1] < Duration::from_secs(1),
                "{case} missed the one-second first-page budget"
            );
        }
    }
}

fn assert_complete(coverage: &SearchCoverage) {
    if let SearchCoverage::Partial {
        pending, failures, ..
    } = coverage
    {
        let mut counts = BTreeMap::new();
        for failure in failures {
            *counts
                .entry(format!("{:?}/{:?}", failure.stage, failure.failure.code))
                .or_insert(0) += 1;
        }
        let pending: Vec<_> = pending
            .iter()
            .map(|item| (item.stage, item.conversation_ids.as_ref().map(Vec::len)))
            .collect();
        panic!("search completion still partial: pending={pending:?} failures={counts:?}");
    }
}

#[test]
fn search_arriving_during_other_scope_projection_completes() {
    const ROWS: usize = 4_800;
    let root = TempRoot::new("cold-late-search");
    let fixture = SyntheticClaude::new(&root);
    fixture.write_history(0, ROWS);
    let (repository, _) = crate::repository::Repository::open(&root).unwrap();
    repository
        .store_conversation_organization(&ConversationOrganization {
            conversations: (0..ROWS)
                .step_by(2)
                .map(|index| ConversationMarks {
                    conversation_id: format!("claude:{}", synthetic_id(index)),
                    archived_at_unix_ms: Some(1),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .unwrap();
    drop(repository);

    let app = fixture.open(&root);
    let archived = ClientViewId("late-archived".into());
    let archive = Command::ShowArchivedConversations { archived: true };
    let first = app.execute(archived.clone(), archive).unwrap();
    finish_list_preview(&app, &archived, first);
    let search = || Command::SearchConversations {
        text: "synthetic history entry".into(),
    };
    let (request, late_reply) = test_request(&app, archived, search());
    app.sender
        .send(Job::McpContinuation(Box::new(move |owner| {
            owner.on_list_projection = Some(Box::new(move |owner| owner.dispatch_command(request)));
        })))
        .unwrap();
    let active = ClientViewId("projecting-active".into());
    let first = app.execute(active.clone(), search()).unwrap();
    finish_list_preview(&app, &active, first);
    let Response::SearchConversations(found) = late_reply
        .recv_timeout(Duration::from_secs(30))
        .unwrap()
        .unwrap()
        .response
    else {
        panic!("expected archived search");
    };
    assert_complete(&found.coverage);
    assert_eq!(
        found.groups.iter().map(|group| group.total).sum::<u32>(),
        (ROWS / 2) as u32
    );
    assert!(found.conversations.iter().all(|row| row.archived));
    app.close(true).unwrap();
}

#[test]
fn cold_preview_preserves_archive_scope_and_finishes_search_coverage() {
    let root = TempRoot::new("cold-scope");
    let fixture = SyntheticClaude::new(&root);
    fixture.write_history(0, 800);
    let (repository, _) = crate::repository::Repository::open(&root).unwrap();
    repository
        .store_conversation_organization(&ConversationOrganization {
            conversations: (0..800)
                .step_by(2)
                .map(|index| ConversationMarks {
                    conversation_id: format!("claude:{}", synthetic_id(index)),
                    archived_at_unix_ms: Some(1),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .unwrap();
    drop(repository);

    let app = fixture.open(&root);
    let view = ClientViewId("async-browser".into());
    let search = || Command::SearchConversations {
        text: "synthetic history entry".into(),
    };
    let Response::SearchConversations(first) = app.execute(view.clone(), search()).unwrap() else {
        panic!("expected search");
    };
    let SearchCoverage::Partial {
        scope: crate::SearchScope::Active,
        pending,
        failures,
    } = first.coverage
    else {
        panic!("the preview must advertise pending index coverage");
    };
    assert!(failures.is_empty());
    assert!(
        pending
            .iter()
            .any(|item| item.stage == crate::HistoryReadStage::Index)
    );
    assert!(first.conversations.iter().all(|row| !row.archived));
    assert!(!first.conversations.is_empty());

    let Response::SearchConversations(complete) = app.execute(view, search()).unwrap() else {
        panic!("expected the completed search");
    };
    assert!(matches!(
        complete.coverage,
        SearchCoverage::Complete {
            scope: crate::SearchScope::Active
        }
    ));
    assert_eq!(
        complete.groups.iter().map(|group| group.total).sum::<u32>(),
        400
    );
    assert!(complete.conversations.iter().all(|row| !row.archived));
    app.close(true).unwrap();

    let app = fixture.open(&root);
    let view = ClientViewId("archive-scope".into());
    let archive = || Command::ShowArchivedConversations { archived: true };
    let Response::ShowArchivedConversations(first) = app.execute(view.clone(), archive()).unwrap()
    else {
        panic!("expected the archive");
    };
    assert!(first.history_pending);
    assert!(!first.conversations.is_empty());
    assert!(first.conversations.iter().all(|row| row.archived));
    let Response::ShowArchivedConversations(complete) = app.execute(view, archive()).unwrap()
    else {
        panic!("expected the completed archive");
    };
    assert!(!complete.history_pending);
    assert_eq!(
        complete
            .conversation_groups
            .iter()
            .map(|group| group.total)
            .sum::<u32>(),
        400
    );
    assert!(complete.conversations.iter().all(|row| row.archived));
    app.close(true).unwrap();

    let paired = ClientViewId("paired-search".into());
    let app = fixture.open(&root);
    let Response::SearchConversations(found) = app
        .execute_checked(paired, crate::ExecutionContext::default(), search())
        .unwrap()
        .response
    else {
        panic!("expected the paired search");
    };
    assert!(matches!(
        found.coverage,
        SearchCoverage::Complete {
            scope: crate::SearchScope::Active
        }
    ));
    assert_eq!(
        found.groups.iter().map(|group| group.total).sum::<u32>(),
        400
    );
    app.close(true).unwrap();
}

#[test]
fn reopening_an_unchanged_archive_reuses_its_loaded_page() {
    let root = TempRoot::new("warm-archive-page");
    let fixture = SyntheticClaude::new(&root);
    fixture.write_history(0, 12);
    let (repository, _) = crate::repository::Repository::open(&root).unwrap();
    repository
        .store_conversation_organization(&ConversationOrganization {
            conversations: (0..12)
                .step_by(2)
                .map(|index| ConversationMarks {
                    conversation_id: format!("claude:{}", synthetic_id(index)),
                    archived_at_unix_ms: Some(1),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .unwrap();
    drop(repository);

    let app = fixture.open(&root);
    let view = ClientViewId("async-browser".into());
    app.execute(
        view.clone(),
        Command::SetConversationBrowserLimits {
            limits: crate::ConversationBrowserLimits { page: 2, total: 2 },
        },
    )
    .unwrap();
    app.execute(view.clone(), Command::ReadConfiguration)
        .unwrap();
    let show = |archived| {
        let Response::ShowArchivedConversations(snapshot) = app
            .execute(
                view.clone(),
                Command::ShowArchivedConversations { archived },
            )
            .unwrap()
        else {
            panic!("expected the switched list");
        };
        assert!(!snapshot.history_pending);
        assert_eq!(snapshot.conversations.len(), 2);
        snapshot
            .conversations
            .into_iter()
            .map(|row| row.native_id)
            .collect::<Vec<_>>()
    };
    let archived = show(true);
    show(false);
    let steps = observe(&app);
    assert_eq!(show(true), archived);
    app.shutdown_impact().unwrap();
    assert!(
        !steps.try_iter().any(|(kind, _)| kind == "list_window_read"),
        "a full archived page must not read off-screen summaries when reopened"
    );
    let changed = (0..12)
        .step_by(2)
        .map(synthetic_id)
        .find(|id| !archived.contains(id))
        .unwrap();
    let first = serde_json::json!({
        "uuid": changed, "sessionId": changed, "cwd": fixture.workspace,
        "type": "user", "timestamp": "2026-01-01T00:00:00Z",
        "message": { "role": "user", "content": "synthetic history entry" },
    });
    let update = serde_json::json!({
        "uuid": format!("{changed}-update"), "sessionId": changed, "cwd": fixture.workspace,
        "type": "assistant", "timestamp": "2026-12-22T00:00:00Z",
        "message": { "role": "assistant", "content": "updated archived history" },
    });
    std::fs::write(
        fixture.history.join(format!("{changed}.jsonl")),
        format!("{first}\n{update}\n"),
    )
    .unwrap();
    assert_eq!(
        show(true),
        archived,
        "a history update must not reorder the loaded archive page"
    );
    let Response::ShowArchivedConversations(page) = app
        .execute(
            view.clone(),
            Command::ShowArchivedConversations { archived: true },
        )
        .unwrap()
    else {
        panic!("expected the archive page");
    };
    let group = page.conversation_groups.first().unwrap().key.clone();
    let Response::LoadMoreConversations(next) = app
        .execute(view.clone(), Command::LoadMoreConversations { group })
        .unwrap()
    else {
        panic!("expected the next archive page");
    };
    let row = next
        .conversations
        .iter()
        .find(|row| row.native_id == changed)
        .expect("a changed index must surface the updated row when its page loads");
    assert_eq!(row.conversation.updated_at_unix_ms, Some(1_797_897_600_000));
    app.close(true).unwrap();
}

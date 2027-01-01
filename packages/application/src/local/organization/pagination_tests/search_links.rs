use super::*;
use crate::config::{
    ConversationCutoff, ConversationLink, ConversationMarks, ConversationOrganization,
    ConversationSegmentReference,
};
use crate::{HistoryReadStage, SearchCoverage, SearchScope};

fn link(head: &str, tail: &str) -> ConversationLink {
    ConversationLink {
        id: head.to_owned(),
        segments: [head, tail]
            .into_iter()
            .map(|id| ConversationSegmentReference {
                runtime_instance_id: id.split_once(':').unwrap().0.to_owned(),
                runtime_type_id: RuntimeKind::DeepSeek,
                native_conversation_id: id.to_owned(),
                cwd: None,
                cutoff: (id == head).then(|| ConversationCutoff {
                    message_count: 1,
                    prefix_digest: "a".repeat(64),
                }),
                handoff: None,
                imported: None,
                excluded_message_ids: Vec::new(),
                message_origins: BTreeMap::new(),
                deleted: false,
            })
            .collect(),
    }
}

fn paired_search(app: &ApplicationService, text: &str) -> ConversationSearch {
    let reply = app
        .execute_checked(
            ClientViewId("paired-search".into()),
            crate::ExecutionContext::default(),
            Command::SearchConversations { text: text.into() },
        )
        .unwrap();
    let Response::SearchConversations(search) = reply.response else {
        panic!("expected paired search results")
    };
    search
}

#[test]
fn paired_search_keeps_healthy_hits_when_a_linked_harness_was_disabled() {
    let fixture = Fixture::new(false);
    let (repository, mut config) = crate::repository::Repository::open(&fixture.0).unwrap();
    let mut retired = config.agent_harnesses[0].clone();
    retired.id = "retired".into();
    retired.name = "Retired".into();
    retired.enabled = false;
    config.agent_harnesses.push(retired);
    repository.store(&config).unwrap();
    repository
        .store_conversation_links(&[
            link("retired:0-0", "synthetic:1-1"),
            link("retired:2-0", "retired:2-1"),
        ])
        .unwrap();
    drop(repository);
    let app = fixture.open();
    for (query, expected) in [
        ("Group 5 row 3", vec!["synthetic:5-3"]),
        ("no such title", vec![]),
    ] {
        let result = paired_search(&app, query);
        assert_eq!(
            result
                .conversations
                .iter()
                .map(|row| row.conversation.id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        let SearchCoverage::Partial {
            scope: SearchScope::Active,
            failures,
            pending,
        } = result.coverage
        else {
            panic!("a disabled segment must not certify a complete search")
        };
        assert!(pending.is_empty(), "{pending:?}");
        assert_eq!(failures.len(), 3);
        assert!(failures.iter().all(|f| f.runtime_id == "retired"
            && f.stage == HistoryReadStage::LinkedSegment
            && f.failure.code == "runtime_disabled"));
    }
    assert_eq!(fixture.scan_count(), 1);
    app.close(true).unwrap();
}

#[test]
fn paired_search_keeps_a_verified_title_when_the_last_segment_is_not_listed() {
    let fixture = Fixture::new(false);
    let (repository, _) = crate::repository::Repository::open(&fixture.0).unwrap();
    repository
        .store_conversation_links(&[link("synthetic:5-3", "synthetic:missing")])
        .unwrap();
    drop(repository);
    let app = fixture.open();
    let result = paired_search(&app, "Group 5 row 3");
    assert_eq!(result.conversations.len(), 1);
    assert_eq!(result.conversations[0].conversation.id, "synthetic:5-3");
    let SearchCoverage::Partial {
        failures, pending, ..
    } = result.coverage
    else {
        panic!("the last segment is missing")
    };
    assert!(pending.is_empty(), "{pending:?}");
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].stage, HistoryReadStage::LinkedSegment);
    assert_eq!(failures[0].failure.code, "history_linked_segment_unlisted");
    assert_eq!(
        failures[0].conversation_id.as_deref(),
        Some("synthetic:missing")
    );
    app.close(true).unwrap();
}

#[test]
fn removed_archived_segments_do_not_poison_active_search_or_hide_other_archives() {
    let fixture = Fixture::new(false);
    let (repository, _) = crate::repository::Repository::open(&fixture.0).unwrap();
    repository
        .store_conversation_links(&[link("gone:0", "gone:1")])
        .unwrap();
    repository
        .store_conversation_organization(&ConversationOrganization {
            conversations: ["gone:0", "synthetic:5-3"]
                .into_iter()
                .map(|id| ConversationMarks {
                    conversation_id: id.to_owned(),
                    archived_at_unix_ms: Some(1),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })
        .unwrap();
    drop(repository);
    let app = fixture.open();
    let active = paired_search(&app, "Group 5 row 3");
    assert!(active.conversations.is_empty());
    assert!(matches!(
        active.coverage,
        SearchCoverage::Complete {
            scope: SearchScope::Active
        }
    ));
    app.execute_checked(
        ClientViewId("paired-search".into()),
        crate::ExecutionContext::default(),
        Command::ShowArchivedConversations { archived: true },
    )
    .unwrap();
    let archived = paired_search(&app, "Group 5 row 3");
    assert_eq!(archived.conversations.len(), 1);
    assert_eq!(archived.conversations[0].conversation.id, "synthetic:5-3");
    let SearchCoverage::Partial {
        scope: SearchScope::Archived,
        failures,
        pending,
    } = archived.coverage
    else {
        panic!("the deleted source must be reported in its own scope")
    };
    assert!(pending.is_empty());
    assert_eq!(failures.len(), 2);
    assert!(
        failures
            .iter()
            .all(|f| f.failure.code == "history_linked_runtime_missing"
                && f.runtime_id == "gone"
                && f.stage == HistoryReadStage::LinkedSegment)
    );
    app.close(true).unwrap();
}

#[test]
fn a_linked_source_outage_is_reported_once_and_recovery_restores_coverage() {
    let fixture = Fixture::new(false);
    let (repository, _) = crate::repository::Repository::open(&fixture.0).unwrap();
    repository
        .store_conversation_links(&[link("synthetic:5-3", "synthetic:5-2")])
        .unwrap();
    drop(repository);
    fs::write(fixture.0.join("fail"), "").unwrap();
    let app = fixture.open();
    let result = paired_search(&app, "Group 5 row 3");
    let SearchCoverage::Partial {
        failures, pending, ..
    } = result.coverage
    else {
        panic!("index failed")
    };
    assert!(pending.is_empty());
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].stage, HistoryReadStage::Index);
    fs::remove_file(fixture.0.join("fail")).unwrap();
    let recovered = paired_search(&app, "Group 5 row 3");
    assert!(
        matches!(recovered.coverage, SearchCoverage::Complete { .. }),
        "{:?}",
        recovered.coverage
    );
    assert_eq!(recovered.conversations.len(), 1);
    app.close(true).unwrap();
}

#[test]
fn reusing_a_runtime_id_must_not_match_a_different_native_history() {
    let fixture = Fixture::new(false);
    let (repository, _) = crate::repository::Repository::open(&fixture.0).unwrap();
    let mut changed = link("synthetic:5-3", "synthetic:5-2");
    changed.segments[0].runtime_type_id = RuntimeKind::Cohub;
    repository.store_conversation_links(&[changed]).unwrap();
    drop(repository);
    let app = fixture.open();
    let result = paired_search(&app, "Group 5 row 3");
    assert!(
        result.conversations.is_empty(),
        "the native ID now belongs to a different runtime type"
    );
    let SearchCoverage::Partial {
        failures, pending, ..
    } = result.coverage
    else {
        panic!("the original type is no longer configured")
    };
    assert!(pending.is_empty());
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].failure.code, "runtime_type_changed");
    app.close(true).unwrap();
}

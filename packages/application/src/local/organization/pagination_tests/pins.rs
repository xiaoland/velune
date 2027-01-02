use super::*;
use velune_application_api::{OrganizationEvidence, OrganizationItemStatus};

#[test]
fn external_job_pins_cross_page_boundaries_and_native_unpin_is_not_shadowed() {
    let fixture = cold_fixture(4);
    let jobs = fixture.0.join("state/jobs");
    let native = "00000000-0000-4000-8000-000005000003";
    let id = format!("synthetic:{native}");
    fs::create_dir_all(jobs.join("job-a")).unwrap();
    fs::write(
        jobs.join("job-a/state.json"),
        serde_json::json!({"sessionId":native}).to_string(),
    )
    .unwrap();
    let pins = jobs.join("pins.json");
    fs::write(&pins, r#"["other","job-a"]"#).unwrap();
    let app = fixture.open();
    let initial = Fixture::read(&app, "view");
    let top = initial
        .conversations
        .iter()
        .find(|row| row.conversation.id == id)
        .expect("native pin outside page budget");
    assert!(top.pinned);
    assert_eq!(top.group, Some(ConversationGroupKey::Pinned));
    let local = initial
        .conversations
        .iter()
        .find(|row| row.conversation.id != id)
        .unwrap();
    let organize = |change, mixed| {
        let mut targets = vec![top];
        if mixed {
            targets.push(local);
        }
        let Response::OrganizeConversations(receipt) = app
            .execute(
                ClientViewId("view".into()),
                Command::OrganizeConversations {
                    conversations: targets
                        .iter()
                        .map(|row| crate::ConversationReference {
                            runtime_id: row.conversation.runtime_id.clone(),
                            conversation_id: row.conversation.id.clone(),
                            native_read_state: None,
                            displayed_activity_unix_ms: None,
                            displayed_content_version: None,
                        })
                        .collect(),
                    change,
                },
            )
            .unwrap()
        else {
            panic!("expected organization receipt")
        };
        receipt.items
    };
    let lock = jobs.join("pins.json.lock");
    fs::create_dir(&lock).unwrap();
    let rejected = organize(ConversationOrganizationChange::Unpin, false);
    assert!(matches!(
        rejected[0].status,
        OrganizationItemStatus::Rejected { .. }
    ));
    assert!(
        Fixture::read(&app, "view")
            .conversations
            .iter()
            .any(|row| row.pinned && row.conversation.id == id)
    );
    fs::remove_dir(&lock).unwrap();
    let items = organize(ConversationOrganizationChange::Unpin, false);
    assert!(
        matches!(
            items[0].status,
            OrganizationItemStatus::Applied {
                evidence: OrganizationEvidence::NativeApplied
            }
        ),
        "{items:?}"
    );
    assert_eq!(
        serde_json::from_slice::<Vec<String>>(&fs::read(&pins).unwrap()).unwrap(),
        ["other"]
    );
    let items = organize(ConversationOrganizationChange::Pin, true);
    assert!(
        matches!(
            items[0].status,
            OrganizationItemStatus::Applied {
                evidence: OrganizationEvidence::NativeApplied
            }
        ),
        "{items:?}"
    );
    assert!(matches!(
        items[1].status,
        OrganizationItemStatus::Applied {
            evidence: OrganizationEvidence::LocalCommitted
        }
    ));
    assert_eq!(
        serde_json::from_slice::<Vec<String>>(&fs::read(&pins).unwrap()).unwrap(),
        ["other", "job-a"]
    );
    let other = Fixture::read(&app, "second");
    assert_eq!(
        other.conversations.iter().filter(|row| row.pinned).count(),
        2
    );
    // Only the jobs registry changes, not the transcript or its revision.
    fs::write(&pins, r#"["other"]"#).unwrap();
    let changed = Fixture::read(&app, "view");
    let pinned: Vec<_> = changed
        .conversations
        .iter()
        .filter(|row| row.pinned)
        .map(|row| row.conversation.id.as_str())
        .collect();
    assert_eq!(pinned, [local.conversation.id.as_str()]);
    app.close(false).unwrap();
}

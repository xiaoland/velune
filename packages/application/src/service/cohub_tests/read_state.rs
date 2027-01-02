use super::*;

// Every operation reports the activity written to the `activity` file, which starts in the
// future so the read baseline cannot hide it.
const READ_HELPER: &str = r#"
import json, pathlib, sys
request = json.load(sys.stdin)
op = request["operation"]
root = pathlib.Path(__file__).parent
activity = int((root / "activity").read_text())
summary = {"initiator":"human","id":"cohub-1:space/session","runtimeId":"cohub-1","updatedAtUnixMs":activity,
    "title":{"source":"native","text":"Synthetic"}}
if op == "list":
    result = {"projects":[{"id":"space","name":"Test Space","kind":{"kind":"cohubSpace",
        "runtime":{"kind":"local","connected":True,"runtimeId":"rt-9","harnesses":["claude"],"approvalModes":{"claude":[]}}}}],
        "assignments":{summary["id"]:"space"},"conversations":[summary]}
elif op == "list_active":
    result = {"activeConversationIds":[]}
elif op == "summary":
    result = {"summary":summary,"archived":False}
elif op in ("read", "read_page"):
    result = {"summary":summary,"history":{"nativeId":"space/session","title":summary["title"],
        "messages":[{"id":"cohub-user:one","role":"user","completed":True,"blocks":[{"kind":"text","text":"hello"}]}]}}
else:
    raise AssertionError(op)
print(json.dumps(result))
"#;

const ID: &str = "cohub-1:space/session";

struct ReadFixture {
    root: TempRoot,
    app: ApplicationService,
    view: ClientViewId,
}

impl ReadFixture {
    fn new(activity: i64) -> Self {
        let root = TempRoot::new("cohub-read-state");
        let fixture = Self {
            app: {
                root.write("activity", activity.to_string().as_bytes());
                fs::write(root.join("cohub_history.mjs"), READ_HELPER).unwrap();
                open_cohub_agent_fixture(&root)
            },
            view: ClientViewId("cohub-read-state".into()),
            root,
        };
        import_cohub_fixture_agent(&fixture.root, &fixture.app, &fixture.view);
        fixture
    }

    fn set_activity(&self, activity: i64) {
        self.root.write("activity", activity.to_string().as_bytes());
    }

    fn unread(&self) -> bool {
        let Response::ReadConfiguration(page) = self
            .app
            .execute(self.view.clone(), Command::ReadConfiguration)
            .unwrap()
        else {
            panic!("expected the directory");
        };
        let row = page
            .conversations
            .iter()
            .find(|row| row.conversation.id == ID);
        row.expect("the Cohub conversation is listed").unread
    }

    fn shown_activity(&self) -> Option<i64> {
        let Response::OpenConversation(opened) = self
            .app
            .execute(
                self.view.clone(),
                Command::OpenConversation {
                    runtime_id: "cohub-1".into(),
                    conversation_id: ID.into(),
                },
            )
            .unwrap()
        else {
            panic!("expected the transcript");
        };
        opened.snapshot.unwrap().conversation.updated_at_unix_ms
    }

    fn mark_read(&self, displayed: Option<i64>) -> Result<(), crate::FailureClass> {
        let command = Command::OrganizeConversations {
            conversations: vec![crate::ConversationReference {
                runtime_id: "cohub-1".into(),
                conversation_id: ID.into(),
                native_read_state: None,
                displayed_activity_unix_ms: displayed,
                displayed_content_version: None,
            }],
            change: crate::ConversationOrganizationChange::MarkRead,
        };
        match self.app.execute(self.view.clone(), command) {
            Ok(_) => Ok(()),
            Err(failure) => Err(failure.class()),
        }
    }
}

#[test]
fn cohub_cold_failure_reason_reaches_the_snapshot_classified_and_redacted() {
    let helper = READ_HELPER.replace(
        r#""messages":[{"id":"cohub-user:one","role":"user","completed":True,"blocks":[{"kind":"text","text":"hello"}]}]"#,
        r#""messages":[{"id":"cohub-failure:one","role":"system","completed":True,"blocks":[{"kind":"runtimeFailure","failure":"other","detail":"Provider rate limit reached Authorization: Bearer cohub-secret","retry":None}]}]"#,
    );
    assert_ne!(
        helper, READ_HELPER,
        "failure fixture did not replace the read message"
    );
    let root = TempRoot::new("cohub-cold-failure-read");
    root.write("activity", b"1");
    fs::write(root.join("cohub_history.mjs"), helper).unwrap();
    let app = open_cohub_agent_fixture(&root);
    let view = ClientViewId("cohub-cold-failure-read".into());
    import_cohub_fixture_agent(&root, &app, &view);

    let Response::OpenConversation(opened) = app
        .execute(
            view,
            Command::OpenConversation {
                runtime_id: "cohub-1".into(),
                conversation_id: ID.into(),
            },
        )
        .unwrap()
    else {
        panic!("expected the transcript");
    };
    let snapshot = opened.snapshot.unwrap();
    let block = snapshot
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .find_map(|block| match block {
            crate::DeliveredBlock::RuntimeFailure {
                failure, detail, ..
            } => Some((*failure, detail)),
            _ => None,
        })
        .expect("cold Cohub history keeps the runtime failure");
    assert_eq!(
        block.0,
        velune_conversation::RuntimeFailureKind::RateLimited
    );
    assert_eq!(
        block.1,
        "Provider rate limit reached Authorization: Bearer [redacted]"
    );
    app.close(false).unwrap();
}

#[test]
fn cohub_read_stays_read_when_a_directory_refresh_reports_activity_it_already_showed() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let shown = now.as_millis() as i64 + 3_600_000;
    let fixture = ReadFixture::new(shown);
    assert!(fixture.unread(), "unseen activity starts unread");
    assert_eq!(fixture.shown_activity(), Some(shown));
    assert_eq!(fixture.mark_read(Some(shown)), Ok(()));
    assert!(!fixture.unread());

    // One refresh lists an older activity and the open Tab confirms what it now shows.
    fixture.set_activity(shown - 1_000);
    assert!(!fixture.unread());
    assert_eq!(fixture.shown_activity(), Some(shown - 1_000));
    assert_eq!(fixture.mark_read(Some(shown - 1_000)), Ok(()));
    // The next refresh lists the activity the user had already read.
    fixture.set_activity(shown);
    assert!(
        !fixture.unread(),
        "Cohub 会话标为已读后，经过一次目录刷新又变回未读"
    );

    // Counter-example: a reply the Tab has not shown keeps the conversation unread.
    let reply = shown + 1_000;
    fixture.set_activity(reply);
    assert!(fixture.unread(), "new activity after the read is unread");
    assert_eq!(
        fixture.mark_read(Some(shown)),
        Ok(()),
        "evidence of the older content is accepted without marking the new reply read"
    );
    assert!(fixture.unread());
    assert_eq!(fixture.shown_activity(), Some(reply));
    assert_eq!(fixture.mark_read(Some(reply)), Ok(()));
    assert!(!fixture.unread());
    fixture.app.close(false).unwrap();
}

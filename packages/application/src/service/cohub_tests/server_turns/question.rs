use super::*;

#[test]
fn question_reply_steers_cohub_through_imported_agent_address() {
    use velune_conversation::{InteractionAnswer, RuntimeInteractionReply};
    let root = TempRoot::new("cohub-question-steer");
    fs::write(root.join("async-question"), []).unwrap();
    let app = open_server_queue(&root);
    let view = ClientViewId("cohub-question-tab".into());
    let execute = |command| app.execute(view.clone(), command);
    let runtime_id = "cloud#claude@rt-9";
    let conversation_id = "cloud:space/session";
    let Response::OpenConversation(opened) = execute(Command::OpenConversation {
        runtime_id: runtime_id.into(),
        conversation_id: conversation_id.into(),
    })
    .unwrap() else {
        panic!("open Cohub question");
    };
    let opened = opened.snapshot.unwrap();
    assert!(opened.follow_up.can_steer);
    assert_eq!(opened.pending_interactions[0].id, "codex-async:question");
    let reply = || Command::ReplyRuntimeInteraction {
        runtime_id: runtime_id.into(),
        conversation_id: conversation_id.into(),
        interaction_id: "codex-async:question".into(),
        reply: RuntimeInteractionReply::Answers {
            answers: vec![InteractionAnswer {
                question_id: "0".into(),
                values: vec!["Synthetic answer".into()],
            }],
        },
    };
    assert!(matches!(
        execute(reply()).unwrap(),
        Response::ReplyRuntimeInteraction(_)
    ));
    assert!(velune_test_support::wait_until(
        Duration::from_secs(8),
        || {
            fs::read_to_string(root.join("commands"))
                .is_ok_and(|log| log.lines().any(|line| line == "space/session steer"))
        }
    ));
    assert!(execute(reply()).is_err());
    app.close(false).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("commands"))
            .unwrap()
            .lines()
            .filter(|line| *line == "space/session steer")
            .count(),
        1
    );
}

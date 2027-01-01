use super::*;
use crate::native::question_reconciliation_tests::{Fixture, pending};

fn claude_question(session: &mut NativeSession, id: &str) -> String {
    session.claude_handle_record(json!({"type":"control_request","request_id":id,
        "request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"Native question?","options":[{"label":"Yes"}]}]}}})).unwrap();
    pending(session).last().unwrap().id.clone()
}
#[test]
fn claude_actual_control_handler_removes_answered_cancelled_and_disconnected_native_requests() {
    let mut f = Fixture::new();
    let session = &mut f.session;
    session.config.kind = NativeKind::ClaudeCode;
    let cancelled = claude_question(session, "cancel-me");
    let answered = claude_question(session, "answer-me");
    session
        .claude_handle_record(json!({"type":"control_cancel_request","request_id":"unknown"}))
        .unwrap();
    assert_eq!(pending(session).len(), 2);
    session
        .claude_handle_record(json!({"type":"control_cancel_request","request_id":"cancel-me"}))
        .unwrap();
    assert!(
        !pending(session)
            .iter()
            .any(|interaction| interaction.id == cancelled)
    );
    assert!(
        session
            .reply(&cancelled, RuntimeInteractionReply::Cancel)
            .is_err()
    );
    assert!(
        session
            .reply(
                &answered,
                RuntimeInteractionReply::Answers { answers: vec![] }
            )
            .is_err()
    );
    assert_eq!(
        pending(session).len(),
        1,
        "invalid answers keep their native request"
    );
    session
        .reply(
            &answered,
            RuntimeInteractionReply::Answers {
                answers: vec![InteractionAnswer {
                    question_id: "Native question?".into(),
                    values: vec!["Yes".into()],
                }],
            },
        )
        .unwrap();
    assert!(pending(session).is_empty());
    let disconnected = claude_question(session, "disconnect");
    session.fail_connection("test");
    assert!(pending(session).is_empty());
    assert!(
        session
            .reply(&disconnected, RuntimeInteractionReply::Cancel)
            .is_err()
    );
}

fn decision(option: &str) -> RuntimeInteractionReply {
    RuntimeInteractionReply::Decision {
        option_id: option.into(),
    }
}

#[test]
fn approval_cannot_consume_a_question_or_an_incomplete_answer() {
    let mut f = Fixture::new();
    let session = &mut f.session;
    session.config.kind = NativeKind::ClaudeCode;
    let id = claude_question(session, "question-1");
    let answer = |values: &[&str]| RuntimeInteractionReply::Answers {
        answers: vec![InteractionAnswer {
            question_id: "Native question?".into(),
            values: values.iter().map(|v| v.to_string()).collect(),
        }],
    };
    for invalid in [
        decision("allow"),
        decision("deny"),
        answer(&[" "]),
        answer(&["Yes", "different"]),
    ] {
        assert!(session.reply(&id, invalid).is_err());
        assert_eq!(pending(session)[0].id, id);
    }
    session.reply(&id, answer(&["Other text"])).unwrap();
    assert!(pending(session).is_empty());
}

#[test]
fn plan_and_custom_interactions_never_offer_a_one_click_decision() {
    let mut f = Fixture::new();
    let session = &mut f.session;
    session.config.kind = NativeKind::ClaudeCode;
    for (name, input, expected) in [
        ("ExitPlanMode", json!({}), None),
        (
            "ExitPlanMode",
            json!({"plan":"read the actual plan","allowedPrompts":["local"]}),
            Some("read the actual plan"),
        ),
        (
            "OtherTool",
            json!({"file":"untrusted-path"}),
            Some("untrusted-path"),
        ),
    ] {
        session
            .claude_handle_record(json!({"type":"control_request","request_id":"unique",
            "request":{"subtype":"can_use_tool","tool_name":name,"input":input,
            "description":"scope of request","requires_user_interaction":name!="ExitPlanMode"}}))
            .unwrap();
        let request = pending(session).pop().unwrap();
        let InteractionKind::Approval {
            mode,
            options,
            detail,
            ..
        } = request.kind
        else {
            panic!("expected a plan or custom permission")
        };
        assert_eq!(mode, ApprovalMode::NativeOnly);
        assert!(options.is_empty());
        assert!(detail.contains("scope of request"));
        assert!(expected.is_none_or(|expected| detail.contains(expected)));
        for option in ["allow", "deny"] {
            assert!(session.reply(&request.id, decision(option)).is_err());
            assert_eq!(pending(session).len(), 1);
        }
        session
            .reply(&request.id, RuntimeInteractionReply::Cancel)
            .unwrap();
        assert!(pending(session).is_empty());
    }
}

#[test]
fn default_to_no_requires_an_explicit_choice_and_only_advertised_ids_work() {
    let mut f = Fixture::new();
    let session = &mut f.session;
    session.config.kind = NativeKind::ClaudeCode;
    for explicit in [true, false] {
        session
            .claude_handle_record(json!({"type":"control_request","request_id":"review",
            "request":{"subtype":"can_use_tool","tool_name":"Edit","input":{"path":"example"},
            "default_to_no":explicit}}))
            .unwrap();
        let request = pending(session).pop().unwrap();
        let InteractionKind::Approval { mode, options, .. } = request.kind else {
            panic!()
        };
        assert_eq!(
            mode,
            if explicit {
                ApprovalMode::Explicit
            } else {
                ApprovalMode::Standard
            }
        );
        assert_eq!(options[0].id, if explicit { "deny" } else { "allow" });
        assert!(session.reply(&request.id, decision("allowAlways")).is_err());
        assert!(
            session
                .reply(
                    &request.id,
                    RuntimeInteractionReply::Answers { answers: vec![] }
                )
                .is_err()
        );
        assert_eq!(pending(session).len(), 1);
        session.reply(&request.id, decision("deny")).unwrap();
        assert!(pending(session).is_empty());
    }
}

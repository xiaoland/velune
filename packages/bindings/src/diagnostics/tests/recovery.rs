use super::*;

#[test]
fn unknown_send_outcome_can_open_the_conversation() {
    use velune_application_api::{Failure, RecoveryAction};

    let root = TempRoot::new("send-recovery-conversation");
    let app = open(&root);
    let conversation_id = "codex:recovery-target";
    let error = app
        .diagnostics
        .run_command(
            "bindings.send_turn",
            None,
            Command::SendTurn {
                submission_id: None,
                source_runtime_id: "codex".into(),
                conversation_id: conversation_id.into(),
                target_runtime_id: "codex".into(),
                selection: None,
                turn: ComposedTurn {
                    ignore_daily_limit: false,
                    text: "测试消息".into(),
                    effort: None,
                    permission_mode: None,
                    attachments: Vec::new(),
                },
            },
            |_| -> Result<(), _> {
                Err(
                    Failure::new(FailureClass::OutcomeUnknown, "运行时连接已断开")
                        .with_code("runtime_operation_indeterminate")
                        .into(),
                )
            },
        )
        .unwrap_err();
    let copy = assert_failure_class(&app, &root, error, FailureClass::OutcomeUnknown);
    assert_eq!(
        copy.recovery,
        [RecoveryAction::ViewConversation {
            conversation_id: conversation_id.into(),
        }]
    );
}

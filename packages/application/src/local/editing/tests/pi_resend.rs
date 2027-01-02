use super::mutation_preconditions::prepare_mutation;
use super::*;

#[test]
fn pi_resend_chain_across_success_failure_and_core_restart() {
    for first in [true, false] {
        let mode = if first { "resend-first" } else { "resend" };
        let (mut app, root, id) = prepare_mutation(mode, false, None);
        let runtimes = app.runtime.runtime_instances.clone();
        for count in 1..=3 {
            let failed = count != 2;
            if failed {
                if root.join("success").exists() {
                    std::fs::remove_file(root.join("success")).unwrap();
                }
            } else {
                std::fs::write(root.join("success"), "").unwrap();
            }
            let core = &mut app.runtime;
            let before = settled_edit_snapshot(core);
            let user = before
                .messages
                .iter()
                .rev()
                .find(|m| m.role == MessageRole::User)
                .unwrap();
            let choice = before
                .follow_up
                .editable
                .iter()
                .find(|choice| choice.message_id == user.id)
                .unwrap();
            assert!(choice.in_place);
            assert_eq!(
                core.mcp_editing_runtime(&before, &user.id, EditPlacement::InPlace)
                    .unwrap(),
                "pi"
            );
            core.edit_message_for_test(
                "pi",
                &id,
                &user.id,
                EditPlacement::InPlace,
                None,
                choice.revision.as_deref(),
                None,
                crate::ComposedTurn {
                    text: message_text(user),
                    attachments: vec![],
                    effort: None,
                    permission_mode: None,
                    ignore_daily_limit: false,
                },
                None,
            )
            .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            let live = loop {
                core.drain_runtime().unwrap();
                let fresh = core.current_snapshot().unwrap();
                if fresh.run_state
                    == if failed {
                        RunState::Failed
                    } else {
                        RunState::Idle
                    }
                    && !core.session.work_pending()
                    && std::fs::read_to_string(root.join("control.log"))
                        .is_ok_and(|log| log.matches("send").count() == count)
                {
                    break fresh;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "resend {count}: {:?}; {:?}",
                    fresh.run_state,
                    fresh.messages
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            let users = |view: &ConversationSnapshot| {
                view.messages
                    .iter()
                    .filter(|m| m.role == MessageRole::User)
                    .map(|m| (m.id.clone(), message_text(m)))
                    .collect::<Vec<_>>()
            };
            let live_users = users(&live);
            assert_eq!(
                live_users
                    .iter()
                    .map(|(_, text)| text.as_str())
                    .collect::<Vec<_>>(),
                if first {
                    vec!["original"]
                } else {
                    vec!["retained prompt", "original"]
                }
            );
            if count == 2 {
                app.close_stopping_work().unwrap();
                drop(app);
                app = crate::Application::open(crate::Options {
                    home_directory: root.clone(),
                    resources_directory: root.clone(),
                })
                .unwrap();
                app.runtime.runtime_instances = runtimes.clone();
                app.runtime.index_history(&runtimes[0]).unwrap();
            } else {
                core.invalidate_execution().unwrap();
            }
            let core = &mut app.runtime;
            let history = core.read_history("pi", &id).unwrap();
            core.present_history(history, None);
            let cold = settled_edit_snapshot(core);
            assert_eq!(
                live_users,
                users(&cold),
                "resend {count}: cold user identities"
            );
            let target = &live_users.last().unwrap().0;
            assert!(
                cold.follow_up
                    .editable
                    .iter()
                    .any(|choice| &choice.message_id == target && choice.in_place),
                "resend {count}: live {target}, fresh {:?}",
                cold.follow_up.editable
            );
        }
        assert_eq!(
            std::fs::read_to_string(root.join("control.log")).unwrap(),
            "branch\nsend\nbranch\nsend\nbranch\nsend\n"
        );
        app.close_stopping_work().unwrap();
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
}

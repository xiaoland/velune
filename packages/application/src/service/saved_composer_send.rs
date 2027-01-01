use super::*;
use velune_application_api::{ComposerContextKey, ComposerTargetRequest};

impl ApplicationService {
    /// Resolve the saved target and user choices before submitting an ordinary
    /// send. The turn resolver in the runtime owns all execution defaults and
    /// validation; this step only reads the user's persisted intent.
    pub fn execute_saved_composer_send(
        &self,
        view: ClientViewId,
        command: Command,
    ) -> Result<ApplicationReply, Failure> {
        let Command::SendTurn {
            submission_id,
            source_runtime_id,
            conversation_id,
            mut selection,
            mut turn,
            ..
        } = command
        else {
            return Err(Failure::invalid("此命令不支持跟随输入框执行目标"));
        };
        let execute =
            |command| self.execute_checked(view.clone(), ExecutionContext::default(), command);
        let unexpected = || Failure::new(FailureClass::Unavailable, "无法读取下一轮执行配置");
        let Response::ReadComposerOwner(owner) = execute(Command::ReadComposerOwner)?.response
        else {
            return Err(unexpected());
        };
        let choices = if let Some(context) =
            ComposerContextKey::of_conversation(Some(owner), conversation_id.clone())
        {
            let Response::ReadComposerTarget(target) =
                execute(Command::ReadComposerTarget { context })?.response
            else {
                return Err(unexpected());
            };
            target.map(|target| target.choices)
        } else {
            None
        };
        let Response::ReadComposerTargetBasis(basis) = execute(Command::ReadComposerTargetBasis {
            request: ComposerTargetRequest {
                runtime_id: source_runtime_id.clone(),
                conversation_id: Some(conversation_id.clone()),
            },
            choices,
        })?
        .response
        else {
            return Err(unexpected());
        };
        if let Some(choice) = basis.input.kept {
            if selection.is_none() || selection == choice.model {
                turn.effort = turn.effort.or(choice.effort);
            }
            selection = selection.or(choice.model);
            turn.permission_mode = turn.permission_mode.or(choice.permission_mode);
        }
        execute(Command::SendTurn {
            submission_id,
            source_runtime_id,
            conversation_id,
            target_runtime_id: basis.input.runtime_id,
            selection,
            turn,
        })
    }
}

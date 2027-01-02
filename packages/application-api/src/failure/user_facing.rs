use super::{FailureClass, FailureDetails};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct LocalizedText {
    pub template: String,
    pub args: Vec<String>,
}

impl LocalizedText {
    pub fn new(template: &str, args: impl IntoIterator<Item = String>) -> Self {
        Self {
            template: template.into(),
            args: args.into_iter().collect(),
        }
    }

    pub fn plain(template: &str) -> Self {
        Self::new(template, [])
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RecoveryAction {
    Retry,
    Refresh,
    Reconnect,
    OpenSettings { target: String },
    SignIn { target: String },
    StopWork { conversation_id: String },
    ViewConversation { conversation_id: String },
    CopyDiagnostics,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct UserFacing {
    pub title: LocalizedText,
    pub explanation: LocalizedText,
    pub recovery: Vec<RecoveryAction>,
}

#[derive(Clone, Copy, Default)]
pub struct RecoveryContext<'a> {
    pub conversation_id: Option<&'a str>,
    pub target: Option<&'a str>,
}

impl UserFacing {
    pub fn for_class(
        title: LocalizedText,
        class: FailureClass,
        field: Option<&str>,
        context: RecoveryContext<'_>,
    ) -> Self {
        use RecoveryAction::*;
        let (explanation, recovery) = match class {
            FailureClass::Defect => (
                LocalizedText::plain("这是 Velune 的问题，不是你的操作有误。"),
                vec![CopyDiagnostics],
            ),
            FailureClass::RejectedInput => (
                LocalizedText::new("请检查「{0}」后再试。", field.map(str::to_owned)),
                vec![],
            ),
            FailureClass::NotFound => (
                LocalizedText::plain("这项内容已不存在。请刷新后查看最新状态。"),
                vec![Refresh],
            ),
            FailureClass::Stale => (
                LocalizedText::plain("状态已改变。请刷新后重试。"),
                vec![Refresh, Retry],
            ),
            FailureClass::Busy => (
                LocalizedText::plain("还有工作正在进行。请等它结束后重试。"),
                context
                    .conversation_id
                    .map(|id| StopWork {
                        conversation_id: id.into(),
                    })
                    .into_iter()
                    .collect(),
            ),
            FailureClass::Unsupported => (
                LocalizedText::plain("当前代理或运行环境不支持此操作。"),
                vec![],
            ),
            FailureClass::NeedsAuth => (
                LocalizedText::plain("请先登录对应的代理或提供商，再试一次。"),
                context
                    .target
                    .map(|target| SignIn {
                        target: target.into(),
                    })
                    .into_iter()
                    .collect(),
            ),
            FailureClass::Unavailable => (
                LocalizedText::plain("暂时无法连接设备或外部服务。请稍后重试。"),
                vec![Retry],
            ),
            FailureClass::OutcomeUnknown => (
                LocalizedText::plain("无法确认操作结果。请先查看状态，避免重复提交。"),
                context
                    .conversation_id
                    .map(|id| ViewConversation {
                        conversation_id: id.into(),
                    })
                    .into_iter()
                    .collect(),
            ),
            FailureClass::Io => (
                LocalizedText::plain("无法读写所需文件。请检查磁盘空间和访问权限后重试。"),
                vec![Retry],
            ),
            FailureClass::Closed => (LocalizedText::plain("Velune 正在关闭。"), vec![]),
        };
        Self {
            title,
            explanation,
            recovery,
        }
    }

    pub fn for_failure(
        failure: &FailureDetails,
        title: LocalizedText,
        context: RecoveryContext<'_>,
    ) -> Self {
        let mut copy = Self::for_class(
            title,
            failure.class(),
            failure.rejected_field.as_deref(),
            context,
        );
        copy.apply_outcome(failure.class(), &failure.code, &failure.phase, context);
        if let Some(message) = &failure.external_message {
            copy.explanation = LocalizedText::new("外部服务报告：{0}", [message.clone()]);
        }
        copy
    }

    pub fn apply_outcome(
        &mut self,
        class: FailureClass,
        code: &str,
        phase: &str,
        context: RecoveryContext<'_>,
    ) {
        if matches!(code, "share.unmounted" | "cage_share_required") {
            self.explanation = LocalizedText::plain(
                "Cage 的下载共享已断开。重新连接需要重启 Cage，会中断正在运行的会话。",
            );
            self.recovery.clear();
            return;
        }
        if code == "cage_guest_unavailable" {
            self.explanation = LocalizedText::plain(
                "无法连接 Cage 客机。已缓存的会话仍可查看，连接恢复后会自动更新。",
            );
            self.recovery.clear();
            return;
        }
        if code == "history_read_pending" || code == "portable_summary_required" {
            if !self.recovery.contains(&RecoveryAction::Retry) {
                self.recovery.push(RecoveryAction::Retry);
            }
            return;
        }
        if code == "cohub_runtime_offline" || code.starts_with("cohub_capabilities_") {
            self.recovery = vec![RecoveryAction::Refresh];
            return;
        }
        if phase == "remote"
            && matches!(
                code,
                "unavailable" | "timeout" | "server_restarted" | "closed"
            )
        {
            if class == FailureClass::OutcomeUnknown {
                if !self.recovery.contains(&RecoveryAction::Reconnect) {
                    self.recovery.push(RecoveryAction::Reconnect);
                }
            } else {
                self.recovery = vec![RecoveryAction::Reconnect];
            }
            return;
        }
        let explanation = match code {
            "message_delivery_accepted" => {
                LocalizedText::plain("输入已受理，但刷新结果失败；请先查看会话，不要重复提交")
            }
            "runtime_operation_completed" => {
                LocalizedText::plain("运行时操作已完成，但刷新结果失败；请先查看会话，不要重复提交")
            }
            "runtime_environment_lifecycle_accepted" => {
                LocalizedText::plain("运行环境已接受操作，请重新探测运行环境状态")
            }
            "handoff_already_delivered" => {
                LocalizedText::plain("此请求已提交；请刷新会话状态，避免重复发送")
            }
            _ => return,
        };
        self.explanation = explanation;
        self.recovery = context
            .conversation_id
            .map(|id| RecoveryAction::ViewConversation {
                conversation_id: id.into(),
            })
            .into_iter()
            .collect();
        self.recovery.push(RecoveryAction::Refresh);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contextual_failures_carry_the_actions_clients_need() {
        let mut portable = UserFacing::for_class(
            LocalizedText::plain("发送"),
            FailureClass::Unsupported,
            None,
            RecoveryContext::default(),
        );
        portable.apply_outcome(
            FailureClass::Unsupported,
            "portable_summary_required",
            "",
            RecoveryContext::default(),
        );
        assert_eq!(portable.recovery, [RecoveryAction::Retry]);

        for code in ["cohub_runtime_offline", "cohub_capabilities_unreported"] {
            let mut permission = UserFacing::for_class(
                LocalizedText::plain("准备输入目标"),
                FailureClass::Unavailable,
                None,
                RecoveryContext::default(),
            );
            permission.apply_outcome(
                FailureClass::Unavailable,
                code,
                "cohub_permission_read",
                RecoveryContext::default(),
            );
            assert_eq!(permission.recovery, [RecoveryAction::Refresh], "{code}");
        }

        let mut remote = UserFacing::for_class(
            LocalizedText::plain("读取会话"),
            FailureClass::Closed,
            None,
            RecoveryContext::default(),
        );
        remote.apply_outcome(
            FailureClass::Closed,
            "closed",
            "remote",
            RecoveryContext::default(),
        );
        assert_eq!(remote.recovery, [RecoveryAction::Reconnect]);

        let mut unknown = UserFacing::for_class(
            LocalizedText::plain("发送"),
            FailureClass::OutcomeUnknown,
            None,
            RecoveryContext {
                conversation_id: Some("conversation"),
                ..RecoveryContext::default()
            },
        );
        unknown.apply_outcome(
            FailureClass::OutcomeUnknown,
            "timeout",
            "remote",
            RecoveryContext::default(),
        );
        assert_eq!(
            unknown.recovery,
            [
                RecoveryAction::ViewConversation {
                    conversation_id: "conversation".into()
                },
                RecoveryAction::Reconnect
            ]
        );
    }
}

//! 一次应用没有完全成功时给人看的说明。三端共用，不各自拼写。

use super::{ResourceFileEffect, TemplateApplyOutcome, TemplateApplyReport};
use crate::LocalizedText;

/// 空表示该目标已完整处理。冲突也算未完成：保存本身不会覆盖原生内容。
/// 每段独立翻译，客户端用「；」连接。无参数的段可能是核心诊断，客户端按诊断翻译。
pub fn incomplete_detail(report: &TemplateApplyReport) -> Vec<LocalizedText> {
    match &report.outcome {
        TemplateApplyOutcome::Failed { reason } | TemplateApplyOutcome::Skipped { reason } => {
            vec![LocalizedText::plain(reason)]
        }
        TemplateApplyOutcome::Partial { failure } => {
            let mut parts = vec![LocalizedText::plain(&failure.message)];
            parts.extend(report.files.iter().map(|file| {
                let template = match file.effect {
                    ResourceFileEffect::Written => "{0}（已写入）",
                    ResourceFileEffect::Removed => "{0}（已移除）",
                    ResourceFileEffect::AlreadySatisfied => "{0}（已符合）",
                    ResourceFileEffect::Rejected { .. } => "{0}（失败）",
                    ResourceFileEffect::Unknown { .. } => "{0}（待核对）",
                    ResourceFileEffect::NotAttempted => "{0}（尚未尝试）",
                };
                LocalizedText::new(template, [file.key.path.clone()])
            }));
            parts
        }
        TemplateApplyOutcome::Conflict { .. } => {
            vec![LocalizedText::plain("有同名的原生内容，未写入")]
        }
        TemplateApplyOutcome::NotAttempted => vec![LocalizedText::plain("尚未尝试")],
        TemplateApplyOutcome::Create
        | TemplateApplyOutcome::Update
        | TemplateApplyOutcome::Unchanged => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Failure, FailureClass, ResourceBindingCommit, ResourceFileResult, RuntimeResourceKey,
        RuntimeResourceKind,
    };

    fn report(
        outcome: TemplateApplyOutcome,
        files: Vec<ResourceFileResult>,
    ) -> TemplateApplyReport {
        TemplateApplyReport {
            runtime_id: "r".into(),
            outcome,
            notes: Vec::new(),
            files,
            binding: ResourceBindingCommit::NotAttempted,
        }
    }

    #[test]
    fn handled_targets_have_nothing_to_explain() {
        for outcome in [
            TemplateApplyOutcome::Create,
            TemplateApplyOutcome::Update,
            TemplateApplyOutcome::Unchanged,
        ] {
            assert!(incomplete_detail(&report(outcome, Vec::new())).is_empty());
        }
    }

    #[test]
    fn a_conflict_is_incomplete_because_saving_cannot_overwrite() {
        let detail = incomplete_detail(&report(
            TemplateApplyOutcome::Conflict {
                unmanaged: vec!["a".into()],
                drifted: Vec::new(),
            },
            Vec::new(),
        ));
        assert_eq!(detail, [LocalizedText::plain("有同名的原生内容，未写入")]);
    }

    #[test]
    fn a_partial_write_lists_what_each_file_ended_up_as() {
        let key = |path: &str| RuntimeResourceKey {
            kind: RuntimeResourceKind::Skills,
            scope: crate::RuntimeResourceScope::User,
            path: path.into(),
        };
        let message = "磁盘已满";
        let detail = incomplete_detail(&report(
            TemplateApplyOutcome::Partial {
                failure: Failure::new(FailureClass::Unavailable, message),
            },
            vec![
                ResourceFileResult {
                    key: key("a/SKILL.md"),
                    effect: ResourceFileEffect::Written,
                },
                ResourceFileResult {
                    key: key("a/b.md"),
                    effect: ResourceFileEffect::NotAttempted,
                },
            ],
        ));
        assert_eq!(
            detail,
            [
                LocalizedText::plain(message),
                LocalizedText::new("{0}（已写入）", ["a/SKILL.md".to_owned()]),
                LocalizedText::new("{0}（尚未尝试）", ["a/b.md".to_owned()]),
            ]
        );
    }
}

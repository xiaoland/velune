//! 已加载资源视图：把「应加载」（规则求值）与「实际加载」（代理上报）并排，标出不一致。

use super::{AssemblyContext, AssemblyDecision, AssemblyRule, AssemblySource};
use crate::RuntimeResourceKind;
use serde::{Deserialize, Serialize};

/// 代理在 system/init 等处报告的、此刻真正在用的资源名称。不上报的代理没有这份数据（用 Option 表示）。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReportedResources {
    #[serde(default)]
    pub mcp_servers: Vec<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub agents: Vec<String>,
}

impl ReportedResources {
    /// 指令没有逐项上报，所以无从核对。
    fn lists(&self, kind: RuntimeResourceKind) -> Option<&[String]> {
        match kind {
            RuntimeResourceKind::McpServers => Some(&self.mcp_servers),
            RuntimeResourceKind::Skills => Some(&self.skills),
            RuntimeResourceKind::Commands => Some(&self.commands),
            RuntimeResourceKind::NativeAgentDefinitions => Some(&self.agents),
            RuntimeResourceKind::UserInstructions
            | RuntimeResourceKind::Hooks
            | RuntimeResourceKind::PathRules
            | RuntimeResourceKind::OutputStyles
            | RuntimeResourceKind::CommandPolicies => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum LoadedMismatch {
    /// 意图与事实一致，或事实无从核对。
    None,
    /// 规则要求加载，代理没有报告它。通常需要重启或下一轮才生效。
    ExpectedButAbsent,
    /// 规则要求停用，代理仍在用它（它可能来自全局原生配置，叠加层无法关掉）。
    PresentButDisabled,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct LoadedResource {
    pub template_id: String,
    pub name: String,
    pub kind: RuntimeResourceKind,
    pub intended: bool,
    pub source: AssemblySource,
    /// 代理上报里是否有它；指令类为空。
    pub actual: Option<bool>,
    pub mismatch: LoadedMismatch,
    /// 规则本该生效却没有生效的原因（例如本轮模型未知，模型条件按不匹配处理）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    pub note: Option<crate::LocalizedText>,
}

pub struct KnownTemplate<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub kind: RuntimeResourceKind,
}

/// 因本轮模型未知而无法评估的模型条件：(资源 id, 规则 id, 规则名)。
/// 其余条件都满足，只差模型；模型已知时为空。
pub fn model_pending(
    rules: &[AssemblyRule],
    context: &AssemblyContext,
) -> Vec<(String, String, String)> {
    if context.model.is_some() {
        return Vec::new();
    }
    rules
        .iter()
        .filter(|rule| rule.condition.model.is_some())
        .filter(|rule| {
            let mut condition = rule.condition.clone();
            condition.model = None;
            condition.matches(context)
        })
        .flat_map(|rule| {
            rule.template_ids
                .iter()
                .map(|id| (id.clone(), rule.id.clone(), rule.name.clone()))
        })
        .collect()
}

pub fn project_loaded(
    templates: &[KnownTemplate<'_>],
    decisions: &[AssemblyDecision],
    reported: Option<&ReportedResources>,
    pending: &[(String, String, String)],
) -> Vec<LoadedResource> {
    let note_for = |template_id: &str, manual: bool| {
        if manual {
            return None;
        }
        pending
            .iter()
            .find(|(id, _, _)| id == template_id)
            .map(|(_, _, name)| {
                crate::LocalizedText::new(
                    "规则「{0}」限定了模型，但本会话的模型未知，按不匹配处理",
                    [name.clone()],
                )
            })
    };
    let undecided = pending
        .iter()
        .filter(|(id, _, _)| !decisions.iter().any(|decision| &decision.template_id == id))
        .map(|(id, rule_id, _)| AssemblyDecision {
            template_id: id.clone(),
            enabled: false,
            source: AssemblySource::Rule {
                rule_id: rule_id.clone(),
            },
        });
    let all: Vec<AssemblyDecision> = decisions.iter().cloned().chain(undecided).collect();
    all.iter()
        .filter_map(|decision| {
            let template = templates.iter().find(|t| t.id == decision.template_id)?;
            let actual = reported
                .and_then(|reported| reported.lists(template.kind))
                .map(|names| names.iter().any(|name| name == template.name));
            let mismatch = match actual {
                Some(false) if decision.enabled => LoadedMismatch::ExpectedButAbsent,
                Some(true) if !decision.enabled => LoadedMismatch::PresentButDisabled,
                _ => LoadedMismatch::None,
            };
            Some(LoadedResource {
                template_id: decision.template_id.clone(),
                name: template.name.to_owned(),
                kind: template.kind,
                intended: decision.enabled,
                source: decision.source.clone(),
                actual,
                mismatch,
                note: note_for(
                    &decision.template_id,
                    decision.source == AssemblySource::Manual,
                ),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision(id: &str, enabled: bool) -> AssemblyDecision {
        AssemblyDecision {
            template_id: id.into(),
            enabled,
            source: AssemblySource::Manual,
        }
    }
    const TEMPLATES: [KnownTemplate<'static>; 3] = [
        KnownTemplate {
            id: "a",
            name: "alpha",
            kind: RuntimeResourceKind::McpServers,
        },
        KnownTemplate {
            id: "b",
            name: "beta",
            kind: RuntimeResourceKind::Skills,
        },
        KnownTemplate {
            id: "c",
            name: "gamma",
            kind: RuntimeResourceKind::UserInstructions,
        },
    ];

    #[test]
    fn wanted_but_not_reported_and_reported_but_disabled_are_both_flagged() {
        let reported = ReportedResources {
            skills: vec!["beta".into()],
            ..Default::default()
        };
        let view = project_loaded(
            &TEMPLATES,
            &[decision("a", true), decision("b", false)],
            Some(&reported),
            &[],
        );
        assert_eq!(view[0].mismatch, LoadedMismatch::ExpectedButAbsent);
        assert_eq!(view[1].mismatch, LoadedMismatch::PresentButDisabled);
    }

    #[test]
    fn an_agent_that_reports_nothing_is_not_accused_of_missing_everything() {
        let view = project_loaded(&TEMPLATES, &[decision("a", true)], None, &[]);
        assert_eq!(view[0].actual, None);
        assert_eq!(view[0].mismatch, LoadedMismatch::None);
    }

    #[test]
    fn agreement_and_unreportable_kinds_raise_no_flag() {
        let reported = ReportedResources {
            mcp_servers: vec!["alpha".into()],
            ..Default::default()
        };
        let view = project_loaded(
            &TEMPLATES,
            &[
                decision("a", true),
                decision("b", false),
                decision("c", true),
            ],
            Some(&reported),
            &[],
        );
        assert!(
            view.iter()
                .all(|item| item.mismatch == LoadedMismatch::None),
            "{view:?}"
        );
        assert_eq!(view[2].actual, None);
    }

    fn model_rule() -> AssemblyRule {
        AssemblyRule {
            id: "r".into(),
            name: "opus".into(),
            condition: crate::AssemblyCondition {
                model: Some("opus".into()),
                ..Default::default()
            },
            effect: crate::AssemblyEffect::Enable,
            template_ids: vec!["a".into()],
        }
    }

    #[test]
    fn unknown_model_leaves_a_model_rule_unmatched_with_a_reason() {
        let context = AssemblyContext::default();
        let pending = model_pending(&[model_rule()], &context);
        let view = project_loaded(&TEMPLATES, &[], None, &pending);
        assert_eq!(view.len(), 1);
        assert!(!view[0].intended);
        assert!(view[0].note.is_some(), "{view:?}");
    }

    #[test]
    fn a_known_model_needs_no_reason() {
        let context = AssemblyContext {
            model: Some("sonnet".into()),
            ..Default::default()
        };
        assert!(model_pending(&[model_rule()], &context).is_empty());
    }
}

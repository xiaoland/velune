//! 装配规则：「条件 → 启用或停用一组资源」的求值。纯函数，不读写任何原生配置。
//!
//! 优先级：会话手动覆盖 > 条件更具体的规则 > 同等具体时停用优先。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 条件的每个字段为空表示不限。字段之间是「且」。
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssemblyCondition {
    #[serde(default)]
    /// 完整工作目录，精确匹配。
    pub project: Option<String>,
    #[serde(default)]
    #[serde(alias = "agent_kind")]
    #[cfg_attr(feature = "schemars", schemars(rename = "agent_kind"))]
    /// 代理类型，对应 runtimes 返回的 type。
    pub agent_kind: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub device: Option<String>,
    /// velune_find 查询 runtimes 返回的 runtime_id，限定本节点的一个代理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    #[serde(alias = "runtime_id")]
    #[cfg_attr(feature = "schemars", schemars(rename = "runtime_id"))]
    pub runtime_id: Option<String>,
}

/// One constrained field. A missing fact is distinct from a different value.
#[derive(Debug, Serialize)]
pub struct AssemblyCheck<'a> {
    pub field: &'static str,
    pub expected: &'a str,
    pub actual: Option<&'a str>,
}

impl AssemblyCheck<'_> {
    pub fn matches(&self) -> bool {
        self.actual == Some(self.expected)
    }
}

impl AssemblyCondition {
    pub fn checks<'a>(
        &'a self,
        context: &'a AssemblyContext,
    ) -> impl Iterator<Item = AssemblyCheck<'a>> {
        [
            ("project", &self.project, &context.project),
            ("agent_kind", &self.agent_kind, &context.agent_kind),
            ("provider", &self.provider, &context.provider),
            ("model", &self.model, &context.model),
            ("device", &self.device, &context.device),
            ("runtime_id", &self.runtime_id, &context.runtime_id),
        ]
        .into_iter()
        .filter_map(|(field, wanted, actual)| {
            Some(AssemblyCheck {
                field,
                expected: wanted.as_deref()?,
                actual: actual.as_deref(),
            })
        })
    }

    pub fn specificity(&self) -> usize {
        self.checks(&AssemblyContext::default()).count()
    }

    pub fn matches(&self, context: &AssemblyContext) -> bool {
        self.checks(context).all(|check| check.matches())
    }
}

/// 一次求值所面对的会话事实。模型或提供商变化后，用新的上下文重新求值。
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schemars", schemars(inline))]
pub struct AssemblyContext {
    #[serde(default)]
    /// 完整工作目录，精确匹配。
    pub project: Option<String>,
    #[serde(default)]
    #[serde(alias = "agent_kind")]
    #[cfg_attr(feature = "schemars", schemars(rename = "agent_kind"))]
    /// 代理类型，对应 runtimes 返回的 type。
    pub agent_kind: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub device: Option<String>,
    /// velune_find 查询 runtimes 返回的 runtime_id，限定本节点的一个代理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[uniffi(default = None)]
    #[serde(alias = "runtime_id")]
    #[cfg_attr(feature = "schemars", schemars(rename = "runtime_id"))]
    pub runtime_id: Option<String>,
}

#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(rename_all = "camelCase")]
pub enum AssemblyEffect {
    Enable,
    Disable,
}

#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "schemars", schemars(inline))]
pub struct AssemblyRule {
    /// 自选非空标识。沿用已有标识会更新对应规则。
    #[cfg_attr(feature = "schemars", schemars(length(min = 1)))]
    pub id: String,
    pub name: String,
    pub condition: AssemblyCondition,
    pub effect: AssemblyEffect,
    #[serde(alias = "template_ids")]
    #[cfg_attr(feature = "schemars", schemars(rename = "template_ids"))]
    #[cfg_attr(feature = "schemars", schemars(length(min = 1)))]
    pub template_ids: Vec<String>,
}

/// 会话里用户手动指定的开关，压过所有规则。
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssemblyOverride {
    #[serde(alias = "template_id")]
    #[cfg_attr(feature = "schemars", schemars(rename = "template_id"))]
    pub template_id: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AssemblySource {
    Rule { rule_id: String },
    Manual,
}

/// 「应加载」的一项：结论与来源。没有任何规则或覆盖提到的资源不出现。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AssemblyDecision {
    pub template_id: String,
    pub enabled: bool,
    pub source: AssemblySource,
}

pub fn evaluate_assembly(
    rules: &[AssemblyRule],
    overrides: &[AssemblyOverride],
    context: &AssemblyContext,
) -> Vec<AssemblyDecision> {
    let mut winners: BTreeMap<&str, (&AssemblyRule, usize)> = BTreeMap::new();
    for rule in rules.iter().filter(|rule| rule.condition.matches(context)) {
        let specificity = rule.condition.specificity();
        for id in &rule.template_ids {
            let beaten = winners
                .get(id.as_str())
                .is_none_or(|(held, held_specificity)| {
                    let order = (specificity, rule.effect == AssemblyEffect::Disable);
                    let held_order = (*held_specificity, held.effect == AssemblyEffect::Disable);
                    // 平局时取 id 较小者，结果不依赖规则的存放顺序。
                    order > held_order || (order == held_order && rule.id < held.id)
                });
            if beaten {
                winners.insert(id, (rule, specificity));
            }
        }
    }
    let mut decisions: BTreeMap<String, AssemblyDecision> = winners
        .into_iter()
        .map(|(id, (rule, _))| {
            (
                id.to_owned(),
                AssemblyDecision {
                    template_id: id.to_owned(),
                    enabled: rule.effect == AssemblyEffect::Enable,
                    source: AssemblySource::Rule {
                        rule_id: rule.id.clone(),
                    },
                },
            )
        })
        .collect();
    for item in overrides {
        decisions.insert(
            item.template_id.clone(),
            AssemblyDecision {
                template_id: item.template_id.clone(),
                enabled: item.enabled,
                source: AssemblySource::Manual,
            },
        );
    }
    decisions.into_values().collect()
}

mod loaded;
pub use loaded::*;
#[cfg(test)]
mod tests;

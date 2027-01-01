use super::*;
use crate::{AssemblyContext, AssemblyDecision, AssemblyOverride, AssemblyRule, evaluate_assembly};

impl CoreRuntime {
    pub(crate) fn read_assembly_rules(&self) -> Result<Vec<AssemblyRule>, RuntimeError> {
        Ok(self.assembly_rules.clone())
    }

    /// 新增或按标识覆盖一条规则。规则必须指向存在的资源，否则它永远不会生效，也无从发现。
    pub(crate) fn save_assembly_rule(&mut self, rule: AssemblyRule) -> Result<(), RuntimeError> {
        if rule.id.trim().is_empty() || rule.template_ids.is_empty() {
            return Err(RuntimeError::invalid("装配规则需要标识和至少一项资源"));
        }
        let target = rule
            .condition
            .runtime_id
            .as_ref()
            .map(|runtime_id| {
                self.runtime_instances
                    .iter()
                    .find(|r| {
                        &r.id == runtime_id
                            && rule
                                .condition
                                .agent_kind
                                .as_deref()
                                .is_none_or(|kind| kind == r.type_id.id())
                    })
                    .map(|r| r.type_id)
                    .ok_or_else(|| RuntimeError::invalid("请选择要启用此资源的代理"))
            })
            .transpose()?;
        for id in &rule.template_ids {
            if id == VELUNE_MCP_RESOURCE_ID {
                return Err(RuntimeError::invalid(
                    "Velune 启动的会话会自动连接，无需装配 Velune MCP",
                ));
            }
            let template = self.template(id)?;
            if let Some(kind) = target.filter(|_| rule.effect == crate::AssemblyEffect::Enable) {
                if let Some(reason) =
                    crate::session_resource_limitation(kind, template.content.kind())
                {
                    return Err(RuntimeError::invalid(reason));
                }
                // A server with cwd or a timeout cannot be expressed on the ACP wire.
                // Reject it in the editor rather than preventing the next session from opening.
                if kind.uses_acp_client() || kind == RuntimeKind::DeepSeek {
                    let input = management::OverlayInput {
                        id,
                        name: &template.name,
                        canonical: &canonical(&template.content),
                    };
                    management::build_overlay(kind, &[input], Path::new(""))
                        .map_err(|error| RuntimeError::invalid_message(error.to_string()))?;
                }
            }
        }
        let mut rules = self.assembly_rules.clone();
        match rules.iter_mut().find(|held| held.id == rule.id) {
            Some(held) => *held = rule,
            None => rules.push(rule),
        }
        self.commit_assembly_rules(rules)
    }

    pub(crate) fn delete_assembly_rule(&mut self, rule_id: String) -> Result<(), RuntimeError> {
        if !self.assembly_rules.iter().any(|rule| rule.id == rule_id) {
            return Err(RuntimeError::not_found("装配规则", &rule_id));
        }
        let rules = self
            .assembly_rules
            .iter()
            .filter(|rule| rule.id != rule_id)
            .cloned()
            .collect();
        self.commit_assembly_rules(rules)
    }

    /// 删除资源后，规则里不再提及它；只剩它的规则一并移除。
    pub(super) fn forget_template_in_rules(
        &mut self,
        template_id: &str,
    ) -> Result<(), RuntimeError> {
        let rules: Vec<AssemblyRule> = self
            .assembly_rules
            .iter()
            .cloned()
            .map(|mut rule| {
                rule.template_ids.retain(|id| id != template_id);
                rule
            })
            .filter(|rule| !rule.template_ids.is_empty())
            .collect();
        if rules == self.assembly_rules {
            return Ok(());
        }
        self.commit_assembly_rules(rules)
    }

    pub(crate) fn preview_assembly(
        &self,
        context: AssemblyContext,
        overrides: Vec<AssemblyOverride>,
    ) -> Result<Vec<AssemblyDecision>, RuntimeError> {
        Ok(evaluate_assembly(
            &self.assembly_rules,
            &overrides,
            &context,
        ))
    }

    /// 当前会话的「应加载」（按启动时的条件求值）对照「实际加载」（代理上报），
    /// 供会话信息面板与资源库共用。没有受管的原生会话时为空。
    pub(crate) fn loaded_resources(&self) -> Result<Vec<crate::LoadedResource>, RuntimeError> {
        let overrides = self.stored_overrides(self.session.conversation_id());
        let Some(context) = self
            .session
            .execution()
            .and_then(|execution| execution.assembly.as_ref())
        else {
            return Ok(Vec::new());
        };
        let reported = match &self.session.active_state {
            ActiveState::Native(native) => {
                native
                    .reported_resources()
                    .map(|names| crate::ReportedResources {
                        mcp_servers: names.mcp_servers.clone(),
                        skills: names.skills.clone(),
                        commands: names.commands.clone(),
                        agents: names.agents.clone(),
                    })
            }
            _ => None,
        };
        let decisions = evaluate_assembly(&self.assembly_rules, &overrides, context);
        let templates: Vec<_> = self
            .resource_templates
            .iter()
            .filter(|template| template.id != VELUNE_MCP_RESOURCE_ID)
            .map(|template| crate::KnownTemplate {
                id: &template.id,
                name: &template.name,
                kind: template.content.kind(),
            })
            .collect();
        Ok(crate::project_loaded(
            &templates,
            &decisions,
            reported.as_ref(),
            &crate::model_pending(&self.assembly_rules, context),
        ))
    }

    /// 在当前会话里手动开/关一项资源；enabled 为空则撤销。随会话保存，重启后仍在。
    /// 对已运行的会话从下一次启动生效，已加载视图会立刻按新结论标出差异。
    pub(crate) fn set_assembly_override(
        &mut self,
        template_id: String,
        enabled: Option<bool>,
    ) -> Result<(), RuntimeError> {
        let conversation = self
            .session
            .conversation_id()
            .map(str::to_owned)
            .ok_or_else(|| RuntimeError::invalid("没有打开的会话"))?;
        if template_id == VELUNE_MCP_RESOURCE_ID {
            return Err(RuntimeError::invalid(
                "Velune 启动的会话会自动连接，无需装配 Velune MCP",
            ));
        }
        self.template(&template_id)?;
        let mut sessions = self.assembly_overrides.clone();
        let held = sessions.entry(conversation.clone()).or_default();
        held.retain(|item| item.template_id != template_id);
        if let Some(enabled) = enabled {
            held.push(AssemblyOverride {
                template_id,
                enabled,
            });
        }
        if held.is_empty() {
            sessions.remove(&conversation);
        }
        self.repository.store_assembly_overrides(&sessions)?;
        self.assembly_overrides = sessions;
        Ok(())
    }

    fn commit_assembly_rules(&mut self, rules: Vec<AssemblyRule>) -> Result<(), RuntimeError> {
        self.repository.store_assembly_rules(&rules)?;
        self.assembly_rules = rules;
        self.release_unused_copies()
    }
}

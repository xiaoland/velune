//! 把装配规则求值的结果落成这次会话的叠加层：只写进会话的投影目录，不动全局原生配置。

use super::*;
use crate::{AssemblyContext, ResourceTemplateContent, evaluate_assembly};
use velune_agent_runtime::management::{OverlayInput, build_overlay};

impl CoreRuntime {
    pub(in crate::local) fn assembly_context(
        &self,
        runtime: &RuntimeInstance,
        cwd: Option<&Path>,
        model_key: &str,
    ) -> AssemblyContext {
        let resolved = self
            .gateways
            .iter()
            .find(|gateway| gateway.id == runtime.gateway_id)
            .and_then(|gateway| gateway.resolve_dispatch(model_key).ok());
        AssemblyContext {
            project: cwd.map(|path| path.to_string_lossy().into_owned()),
            agent_kind: Some(runtime.type_id.to_string()),
            provider: resolved.as_ref().map(|item| item.provider().id.clone()),
            model: resolved
                .as_ref()
                .map(|item| item.model().provider_model_id.clone()),
            device: self.collaboration.device_id.clone(),
            runtime_id: Some(runtime.id.clone()),
        }
    }

    /// 原生会话没有网关解析：模型取自所选的原生模型；未选（用代理自己的默认模型）时模型未知。
    pub(in crate::local) fn native_assembly_context(
        &self,
        runtime: &RuntimeInstance,
        cwd: Option<&Path>,
        selection: Option<&crate::ModelSelection>,
    ) -> AssemblyContext {
        let (provider, model) = match selection {
            Some(crate::ModelSelection::Native {
                provider_id,
                model_id,
            }) => (provider_id.clone(), Some(model_id.clone())),
            _ => (None, None),
        };
        AssemblyContext {
            project: cwd.map(|path| path.to_string_lossy().into_owned()),
            agent_kind: Some(runtime.type_id.to_string()),
            provider,
            model,
            device: self.collaboration.device_id.clone(),
            runtime_id: Some(runtime.id.clone()),
        }
    }

    /// Agents may switch models in place. Ask the ordinary send planner to prepare a
    /// fresh process only if the new selection changes its supported resources.
    pub(in crate::local) fn model_changes_resources(
        &self,
        runtime: &RuntimeInstance,
        selection: Option<&crate::ModelSelection>,
    ) -> bool {
        if !self
            .assembly_rules
            .iter()
            .any(|r| r.condition.model.is_some() || r.condition.provider.is_some())
        {
            return false;
        }
        let Some(previous) = self.session.execution().and_then(|e| e.assembly.as_ref()) else {
            return false;
        };
        let cwd = previous.project.as_deref().map(Path::new);
        let next = match selection {
            Some(crate::ModelSelection::Managed { model_record_key }) => {
                self.assembly_context(runtime, cwd, model_record_key)
            }
            _ => self.native_assembly_context(runtime, cwd, selection),
        };
        if previous == &next {
            return false;
        }
        let overrides = self.stored_overrides(self.session.conversation_id());
        let enabled = |context| {
            evaluate_assembly(&self.assembly_rules, &overrides, context)
                .into_iter()
                .filter(|item| {
                    item.enabled
                        && self.resource_templates.iter().any(|t| {
                            t.id == item.template_id
                                && crate::session_resource_limitation(
                                    runtime.type_id,
                                    t.content.kind(),
                                )
                                .is_none()
                        })
                })
                .map(|item| item.template_id)
        };
        enabled(previous).ne(enabled(&next))
    }

    /// 会话里手动的资源开关。
    pub(in crate::local) fn stored_overrides(
        &self,
        conversation: Option<&str>,
    ) -> Vec<crate::AssemblyOverride> {
        conversation
            .and_then(|id| self.assembly_overrides.get(id))
            .cloned()
            .unwrap_or_default()
    }

    /// 把求值结论备成可以脱离 `&self` 的写入计划（原生会话在后台线程里创建）。
    pub(in crate::local) fn overlay_plan(
        &self,
        context: &AssemblyContext,
        conversation: Option<&str>,
    ) -> Result<OverlayPlan, RuntimeError> {
        let overrides = self.stored_overrides(conversation);
        let decisions = evaluate_assembly(&self.assembly_rules, &overrides, context);
        let mut items = Vec::new();
        for decision in decisions.iter().filter(|decision| decision.enabled) {
            let Some(template) = self
                .resource_templates
                .iter()
                .find(|template| template.id == decision.template_id)
            else {
                continue;
            };
            // 用 Velune 模型的子 Agent 由会话启动参数里的 --agents 单独承载。
            if matches!(
                &template.content,
                ResourceTemplateContent::Subagent {
                    velune_model: Some(_),
                    ..
                }
            ) {
                continue;
            }
            items.push((
                template.id.clone(),
                template.name.clone(),
                canonical(&template.content),
            ));
        }
        Ok(OverlayPlan { items })
    }

    /// 返回追加到代理启动命令上的参数。叠加层目录每次启动重建，停用的资源不会残留。
    pub(in crate::local) fn session_overlay(
        &self,
        runtime: &RuntimeInstance,
        context: &AssemblyContext,
        conversation: Option<&str>,
        execution: &velune_agent_runtime::execution::ExecutionTarget,
        projection: &Path,
        agent_dir: Option<&Path>,
    ) -> Result<velune_agent_runtime::native::SessionResources, RuntimeError> {
        self.overlay_plan(context, conversation)?.prepare(
            runtime.type_id,
            execution,
            projection,
            agent_dir,
        )
    }
}

pub(in crate::local) struct OverlayPlan {
    items: Vec<(String, String, velune_agent_runtime::management::Canonical)>,
}

impl OverlayPlan {
    fn inputs(&self) -> Vec<OverlayInput<'_>> {
        self.items
            .iter()
            .map(|(id, name, canonical)| OverlayInput {
                id,
                name,
                canonical,
            })
            .collect()
    }
    pub(in crate::local) fn acp_resources(
        &self,
        kind: RuntimeKind,
        context: Option<&runtime_execution::ExecutionContext>,
    ) -> Result<velune_agent_runtime::native::SessionResources, RuntimeError> {
        if let Some(context) = context {
            return self.prepare(
                kind,
                &context.target,
                &context.projection,
                Some(&context.agent_dir),
            );
        }
        Ok(velune_agent_runtime::native::SessionResources {
            acp_servers: build_overlay(kind, &self.inputs(), Path::new(""))?.acp_servers,
            ..Default::default()
        })
    }
    pub(in crate::local) fn needs_devin_context(&self, kind: RuntimeKind) -> bool {
        kind == RuntimeKind::Devin
            && self.items.iter().any(|(_, _, item)| {
                item.kind() != RuntimeResourceKind::McpServers
                    && management::session_resource_limitation(kind, item.kind()).is_none()
            })
    }
    pub(in crate::local) fn prepare(
        &self,
        kind: RuntimeKind,
        execution: &velune_agent_runtime::execution::ExecutionTarget,
        projection: &Path,
        agent_dir: Option<&Path>,
    ) -> Result<velune_agent_runtime::native::SessionResources, RuntimeError> {
        management::session_home::prepare(kind, &self.inputs(), execution, projection, agent_dir)
            .map_err(|error| RuntimeError::context("无法生成会话资源", error))
    }
}

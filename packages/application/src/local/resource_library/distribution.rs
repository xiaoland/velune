use super::*;
use sha2::{Digest, Sha256};
use velune_application_api::ResourceOrigin;

/// Compare content across nodes without fetching a second copy of each skill.
pub(super) fn summary(
    template: &ResourceTemplate,
) -> Result<ResourceTemplateSummary, RuntimeError> {
    let bytes = serde_json::to_vec(&(&template.name, &template.content))?;
    Ok(ResourceTemplateSummary {
        id: template.id.clone(),
        name: template.name.clone(),
        kind: template.content.kind(),
        origin: template.origin.clone(),
        version: format!("{:x}", Sha256::digest(bytes)),
    })
}

impl CoreRuntime {
    /// The target owns its binding IDs, native file checks and writes. Only a
    /// deliberate enable can create a new copy. A delayed refresh after the
    /// last target was removed must not recreate the resource.
    pub(crate) fn distribute_resource_template(
        &mut self,
        source_device_id: String,
        mut template: ResourceTemplate,
        expected_version: Option<String>,
        targets: Vec<TemplateApplyTarget>,
        initial_rule: Option<crate::AssemblyRule>,
    ) -> Result<ResourceSaveResult, RuntimeError> {
        if source_device_id.trim().is_empty()
            || template.id.trim().is_empty()
            || template.origin.is_some()
        {
            return Err(RuntimeError::invalid("请从保存资源的节点分发原始资源"));
        }
        if template.id == VELUNE_MCP_RESOURCE_ID {
            return Err(RuntimeError::invalid("请在目标节点启用其内置的 Velune MCP"));
        }
        let origin = ResourceOrigin {
            device_id: source_device_id,
            template_id: std::mem::take(&mut template.id),
        };
        let current = self
            .resource_templates
            .iter()
            .find(|t| t.origin.as_ref() == Some(&origin));
        let current_version = current.map(summary).transpose()?.map(|s| s.version);
        if current_version != expected_version {
            return Err(crate::Failure::new(
                crate::FailureClass::Stale,
                "目标资源已变更，请刷新资源库后重试",
            )
            .into());
        }
        // A first session-only delivery must never write to the agent's native configuration.
        // Resolve the publisher's ID on this node before saving the rule that keeps the copy alive.
        if let Some(mut rule) = initial_rule {
            if current.is_some()
                || !targets.is_empty()
                || rule.condition.runtime_id.is_none()
                || rule.effect != crate::AssemblyEffect::Enable
                || rule.id.trim().is_empty()
                || self
                    .assembly_rules
                    .iter()
                    .any(|existing| existing.id == rule.id)
                || rule.template_ids.as_slice() != std::slice::from_ref(&origin.template_id)
            {
                return Err(RuntimeError::invalid("请刷新资源库后重新设置启用范围"));
            }
            template.origin = Some(origin);
            let summary = self.store_template(template)?;
            rule.template_ids = vec![summary.id.clone()];
            if let Err(error) = self.save_assembly_rule(rule) {
                self.release_unused_copies()?;
                return Err(error);
            }
            return Ok(ResourceSaveResult {
                summary,
                reports: Vec::new(),
            });
        }
        if current.is_none() && targets.is_empty() {
            return Err(RuntimeError::invalid("请选择要启用此资源的代理"));
        }
        if let Some(current) = current {
            template.id = current.id.clone();
        }
        template.origin = Some(origin);
        let changed = current != Some(&template);
        let summary = if changed {
            self.store_template(template.clone())?
        } else {
            summary(&template)?
        };
        template.id = summary.id.clone();
        let reports = if changed && expected_version.is_some() {
            self.sync_template(&template, targets)
        } else {
            self.apply_resource_targets(&template, targets)
        };
        if expected_version.is_none() {
            self.release_unused_copies()?;
        }
        Ok(ResourceSaveResult { summary, reports })
    }

    /// A distributed copy only exists for bindings and assembly rules on this
    /// node. Dropping its last reference never deletes a native file.
    pub(super) fn release_unused_copies(&mut self) -> Result<(), RuntimeError> {
        let unused = |template: &ResourceTemplate| {
            template.origin.is_some()
                && !self
                    .resource_bindings
                    .iter()
                    .any(|b| b.template_id == template.id)
                && !self
                    .assembly_rules
                    .iter()
                    .any(|r| r.template_ids.contains(&template.id))
        };
        if !self.resource_templates.iter().any(unused) {
            return Ok(());
        }
        let templates: Vec<_> = self
            .resource_templates
            .iter()
            .filter(|t| !unused(t))
            .cloned()
            .collect();
        self.repository.store_resource_templates(&templates)?;
        for template in self
            .resource_templates
            .iter()
            .filter(|template| unused(template))
        {
            self.resource_observations
                .borrow_mut()
                .invalidate_template(&template.id);
        }
        self.resource_templates = templates;
        Ok(())
    }
}

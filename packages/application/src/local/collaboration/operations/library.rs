use super::*;
use crate::{AssemblyContext, AssemblyDecision, AssemblyRule, AssemblySource};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use velune_application_api::DataTopic;
use velune_mcp::Library;

fn explicit_id(id: &str, what: &str) -> Result<()> {
    if !id.trim().is_empty() {
        Ok(())
    } else {
        Err(Error::new(
            Code::InvalidArgument,
            format!("{what} 必须带明确的 id，不会替你生成"),
        ))
    }
}

fn apply_targets(targets: Vec<api::LibraryTarget>) -> Result<Vec<crate::TemplateApplyTarget>> {
    let mut seen = std::collections::BTreeSet::new();
    targets
        .into_iter()
        .map(|t| {
            if t.runtime_id.trim().is_empty() || !seen.insert(t.runtime_id.clone()) {
                return Err(invalid("targets 中的 runtime_id 不能为空或重复"));
            }
            Ok(crate::TemplateApplyTarget {
                runtime_id: t.runtime_id,
                overwrite: t.overwrite,
            })
        })
        .collect()
}

fn encode<T: serde::Serialize>(value: T) -> Result {
    serde_json::to_value(value).map_err(|_| Error::new(Code::Unavailable, "无法编码资源库结果"))
}

impl CoreRuntime {
    /// 与应用内资源库命令调用同一批核心操作，所以两边读到、写出的是同一份事实。
    pub(in crate::local) fn mcp_library(
        &mut self,
        caller: &McpCaller,
        device: &str,
        operation: Library,
    ) -> Result {
        let local_sources = caller.namespace()
            == Some(
                velune_agent_runtime::execution::ExecutionTarget::Local
                    .target_identity_key()
                    .as_str(),
            );
        if !local_sources
            && matches!(
                operation,
                Library::ListGit { .. } | Library::ImportGit { .. }
            )
        {
            return Err(Error::new(
                Code::Forbidden,
                "请通过本机 Velune MCP 访问资源来源",
            ));
        }
        // The outer MCP dispatch restores focus even on failure. Never infer a
        // conversation from the frontmost window or a different parked session.
        let session = match &operation {
            Library::LoadedResources { conversation_ref } => Some((conversation_ref, Action::Read)),
            Library::SetOverride {
                conversation_ref, ..
            } => Some((conversation_ref, Action::Send)),
            _ => None,
        };
        if let Some((reference, action)) = session {
            let Reference::Device {
                object: Object::Conversation(id),
                ..
            } = self.mcp_read_ref(caller, device, reference, action)?
            else {
                return Err(invalid("需要 conversation_ref 指向具体会话"));
            };
            caller.authorize(&id, action)?;
            let key = self
                .mcp_session(&id)
                .filter(|session| session.conversation_id() == Some(id.as_str()))
                .ok_or_else(|| Error::new(Code::NotFound, "目标会话尚未打开"))?
                .key;
            self.focus_key(key);
        }
        let writes = operation.writes();
        let result = self.library_operation(operation, local_sources);
        if writes {
            self.data_changes.publish(DataTopic::ResourceLibrary);
        }
        result
    }

    fn library_operation(&mut self, operation: Library, local_sources: bool) -> Result {
        let failed = |error: crate::local::RuntimeError| {
            Error::new(Code::InvalidArgument, error.to_string())
        };
        let inspect = matches!(operation, Library::InspectNative { .. });
        let adopt = matches!(operation, Library::AdoptNative { .. });
        match operation {
            Library::Catalog {} => encode(self.resource_catalog().map_err(failed)?),
            Library::ListGit { directory } => encode(
                self.list_git_resources(directory.as_deref())
                    .map_err(failed)?,
            ),
            Library::ImportGit {
                directory,
                if_commit,
                kind,
                name,
                if_version,
            } => encode(
                self.import_git_resource(
                    &directory,
                    &if_commit,
                    kind,
                    &name,
                    if_version.as_deref(),
                )
                .map_err(failed)?,
            ),
            Library::ListNative { runtime_id } => {
                let mut entries = Vec::new();
                for kind in crate::RuntimeResourceKind::ALL {
                    entries.extend(
                        self.unmanaged_resources(&runtime_id, kind)
                            .map_err(failed)?,
                    );
                }
                encode(entries)
            }
            Library::InspectNative {
                runtime_id,
                kind,
                path,
            }
            | Library::ImportNative {
                runtime_id,
                kind,
                path,
            }
            | Library::AdoptNative {
                runtime_id,
                kind,
                path,
            } => {
                let entries = self
                    .unmanaged_resources(&runtime_id, kind)
                    .map_err(failed)?;
                if !entries.iter().any(|entry| entry.path == path) {
                    return Err(invalid("请从 list_native 的未托管资源中选择"));
                }
                if adopt {
                    return encode(
                        self.adopt_native_resource(runtime_id, kind, path)
                            .map_err(failed)?,
                    );
                }
                let imported = self
                    .import_native_resource(runtime_id, kind, path)
                    .map_err(failed)?;
                if inspect {
                    return encode(imported);
                }
                let saved = self
                    .save_resource_template(imported.template)
                    .map_err(failed)?;
                encode(json!({"summary":saved.summary, "notes":imported.notes}))
            }
            Library::ApplyTemplate {
                template_id,
                targets,
            } => {
                if targets.is_empty() {
                    return Err(invalid("targets 至少需要一个代理"));
                }
                encode(
                    self.apply_resource_template(template_id, apply_targets(targets)?)
                        .map_err(failed)?,
                )
            }
            Library::DistributeTemplate {
                source_device_id,
                template,
                if_version,
                targets,
                initial_rule,
            } => {
                if if_version.is_none() && targets.is_empty() && initial_rule.is_none() {
                    return Err(invalid("首次分发需要 targets 或 initial_rule"));
                }
                encode(
                    self.distribute_resource_template(
                        source_device_id,
                        *template,
                        if_version,
                        apply_targets(targets)?,
                        initial_rule,
                    )
                    .map_err(failed)?,
                )
            }
            Library::SyncStatus {
                runtime_id,
                template_id,
            } => encode(
                self.filtered_sync_status(runtime_id.as_deref(), template_id.as_deref())
                    .map_err(failed)?,
            ),
            Library::ReadDrift {
                runtime_id,
                template_id,
            } => encode(
                self.resource_drift(runtime_id, template_id)
                    .map_err(failed)?,
            ),
            Library::ReadNative {
                runtime_id,
                template_id,
            } => encode(
                self.resource_native_import(runtime_id, template_id)
                    .map_err(failed)?,
            ),
            Library::ResolveBinding {
                runtime_id,
                template_id,
                resolution,
            } => encode(
                self.resolve_resource_binding(runtime_id, template_id, resolution)
                    .map_err(failed)?,
            ),
            Library::LoadedResources { .. } => encode(self.loaded_resources().map_err(failed)?),
            Library::SetOverride {
                template_id, mode, ..
            } => {
                let enabled = match mode {
                    api::OverrideMode::Enable => Some(true),
                    api::OverrideMode::Disable => Some(false),
                    api::OverrideMode::Inherit => None,
                };
                self.set_assembly_override(template_id, enabled)
                    .map_err(failed)?;
                encode(json!({}))
            }
            Library::ListTemplates { details } => {
                let templates = self.list_resource_templates().map_err(failed)?;
                if !details {
                    return encode(templates);
                }
                let index = local_sources
                    .then(|| crate::read_git_library_index(&self.options.home_directory))
                    .transpose()
                    .map_err(|reason| Error::new(Code::Unavailable, reason))?;
                self.template_details(templates, index.as_ref())
            }
            Library::ReadTemplate { template_id } => {
                encode(self.read_resource_template(template_id).map_err(failed)?)
            }
            Library::CreateTemplate { template } => {
                if !template.id.is_empty() {
                    return Err(Error::new(
                        Code::InvalidArgument,
                        "新建模板时 id 必须留空，要改已有模板请用 save_template",
                    ));
                }
                encode(self.save_resource_template(template).map_err(failed)?)
            }
            Library::SaveTemplate { template } => {
                explicit_id(&template.id, "template")?;
                self.read_resource_template(template.id.clone())
                    .map_err(|_| Error::new(Code::NotFound, "要更新的模板不存在"))?;
                encode(self.save_resource_template(template).map_err(failed)?)
            }
            Library::DeleteTemplate { template_id } => {
                self.delete_resource_template(template_id).map_err(failed)?;
                encode(serde_json::json!({}))
            }
            Library::ListRules {} => encode(self.read_assembly_rules().map_err(failed)?),
            Library::SaveRule { rule } => {
                explicit_id(&rule.id, "rule")?;
                self.save_assembly_rule(rule).map_err(failed)?;
                encode(serde_json::json!({}))
            }
            Library::DeleteRule { rule_id } => {
                self.delete_assembly_rule(rule_id).map_err(failed)?;
                encode(serde_json::json!({}))
            }
            Library::Preview {
                context,
                overrides,
                explain,
            } => {
                let decisions = self
                    .preview_assembly(context.clone(), overrides.unwrap_or_default())
                    .map_err(failed)?;
                if explain {
                    Ok(self.explain_preview(&context, &decisions))
                } else {
                    encode(decisions)
                }
            }
        }
    }

    fn rules_by_template(&self) -> BTreeMap<&str, Vec<&AssemblyRule>> {
        let mut groups = BTreeMap::<&str, Vec<&AssemblyRule>>::new();
        for rule in &self.assembly_rules {
            for id in &rule.template_ids {
                groups.entry(id).or_default().push(rule);
            }
        }
        groups
    }

    fn template_details(
        &self,
        templates: Vec<crate::ResourceTemplateSummary>,
        index: Option<&velune_application_api::GitLibraryIndex>,
    ) -> Result {
        // Bindings describe intent. Listing must not probe every agent HOME.
        let runtimes: BTreeMap<_, _> = self
            .runtime_instances
            .iter()
            .map(|r| (r.id.as_str(), r))
            .collect();
        let mut bindings = BTreeMap::<&str, Vec<Value>>::new();
        for binding in &self.resource_bindings {
            let runtime = runtimes.get(binding.runtime_id.as_str());
            bindings
                .entry(&binding.template_id)
                .or_default()
                .push(json!({
                    "runtime_id": binding.runtime_id,
                    "name": runtime.map(|r| &r.name),
                    "agent_kind": runtime.map(|r| r.type_id.id()),
                }));
        }
        let mut rules = self.rules_by_template();
        let mut output = Vec::with_capacity(templates.len());
        for template in templates {
            let id = template.id.as_str();
            let source = if let Some(origin) = &template.origin {
                json!({"kind":"device","device_id":origin.device_id,"template_id":origin.template_id})
            } else if id == velune_application_api::VELUNE_MCP_RESOURCE_ID {
                json!({"kind":"builtin"})
            } else if let Some(link) = index.and_then(|i| i.links.get(id)) {
                json!({"kind":"git","directory":link.directory,"commit":link.commit,
                       "modified":link.version != template.version})
            } else if index.is_none() {
                json!({"kind":"unknown"})
            } else {
                json!({"kind":"standalone"})
            };
            let mut row = encode(&template)?;
            row["source"] = source;
            row["bindings"] = Value::Array(bindings.remove(id).unwrap_or_default());
            row["rules"] = Value::Array(
                rules
                    .remove(id)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|rule| rule_summary(rule, None))
                    .collect(),
            );
            output.push(row);
        }
        Ok(Value::Array(output))
    }

    fn explain_preview(&self, context: &AssemblyContext, decisions: &[AssemblyDecision]) -> Value {
        let mut resources: BTreeMap<_, _> = self
            .resource_templates
            .iter()
            .map(|template| (template.id.as_str(), (Some(template), None)))
            .collect();
        for decision in decisions {
            resources
                .entry(decision.template_id.as_str())
                .or_default()
                .1 = Some(decision);
        }
        let mut rules = self.rules_by_template();
        let mut output = Vec::with_capacity(resources.len());
        for (id, (template, decision)) in resources {
            let source = decision.map(|d| &d.source);
            let candidates = rules.remove(id).unwrap_or_default();
            let reason = match source {
                Some(AssemblySource::Manual) => "manual",
                Some(AssemblySource::Rule { .. }) => "rule",
                None if candidates.is_empty() => "no_rule",
                None => "no_matching_rule",
            };
            let rules: Vec<_> = candidates
                .into_iter()
                .map(|rule| rule_summary(rule, Some((context, source))))
                .collect();
            output.push(json!({
                "template_id":id, "name":template.map(|t| &t.name),
                "kind":template.map(|t| t.content.kind()),
                "enabled":decision.map(|d| d.enabled), "reason":reason, "rules":rules,
            }));
        }
        json!({
            "template_count": self.resource_templates.len(),
            "decision_count": decisions.len(),
            "items": output,
        })
    }
}

fn rule_summary(
    rule: &AssemblyRule,
    preview: Option<(&AssemblyContext, Option<&AssemblySource>)>,
) -> Value {
    let empty = AssemblyContext::default();
    let context = preview.map_or(&empty, |(context, _)| context);
    let mut condition = serde_json::Map::new();
    let mut mismatches = Vec::new();
    for check in rule.condition.checks(context) {
        condition.insert(check.field.to_owned(), json!(check.expected));
        if preview.is_some() && !check.matches() {
            mismatches.push(check);
        }
    }
    let mut row =
        json!({"rule_id":rule.id,"name":rule.name,"effect":rule.effect,"condition":condition});
    if let Some((_, source)) = preview {
        let status = if !mismatches.is_empty() {
            "unmatched"
        } else {
            match source {
                Some(AssemblySource::Manual) => "overridden",
                Some(AssemblySource::Rule { rule_id }) if *rule_id == rule.id => "selected",
                _ => "lower_priority",
            }
        };
        row["status"] = json!(status);
        row["mismatches"] = json!(mismatches);
    }
    row
}

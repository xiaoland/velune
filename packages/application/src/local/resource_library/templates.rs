use super::*;

impl CoreRuntime {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn register_local_mcp_resource(&mut self, helper: String, socket: PathBuf) {
        let mut args = vec!["mcp".to_owned()];
        if socket != velune_mcp::local_ipc::default_socket() {
            args.extend(["--socket".to_owned(), socket.to_string_lossy().into_owned()]);
        }
        let template = ResourceTemplate {
            origin: None,
            id: VELUNE_MCP_RESOURCE_ID.into(),
            name: velune_agent_runtime::mcp::LOCAL_SERVER_NAME.into(),
            content: ResourceTemplateContent::Mcp {
                transport: crate::TemplateMcpTransport::Stdio {
                    command: helper,
                    args,
                    env: BTreeMap::new(),
                    cwd: None,
                },
                timeout_seconds: None,
            },
        };
        self.resource_templates
            .retain(|item| item.id != VELUNE_MCP_RESOURCE_ID);
        self.resource_templates.push(template);
        self.resource_sync_due.extend(
            self.resource_bindings
                .iter()
                .filter(|binding| binding.template_id == VELUNE_MCP_RESOURCE_ID)
                .map(|binding| binding.runtime_id.clone()),
        );
        self.signal_owner(OwnerEvent::Resources);
        self.data_changes
            .publish(velune_application_api::DataTopic::ResourceLibrary);
    }

    pub(super) fn template(&self, id: &str) -> Result<&ResourceTemplate, RuntimeError> {
        self.resource_templates
            .iter()
            .find(|template| template.id == id)
            .ok_or_else(|| RuntimeError::not_found("资源模板", id))
    }

    pub(crate) fn list_resource_templates(
        &self,
    ) -> Result<Vec<ResourceTemplateSummary>, RuntimeError> {
        self.resource_templates
            .iter()
            .map(distribution::summary)
            .collect()
    }

    pub(crate) fn read_resource_template(
        &self,
        template_id: String,
    ) -> Result<ResourceTemplate, RuntimeError> {
        Ok(self.template(&template_id)?.clone())
    }

    pub(crate) fn import_native_resource(
        &self,
        runtime_id: String,
        kind: RuntimeResourceKind,
        path: String,
    ) -> Result<crate::ResourceTemplateImport, RuntimeError> {
        self.import_runtime_resource(&runtime_id, kind, &path)
            .map(|result| result.imported)
    }

    pub(crate) fn save_resource_template(
        &mut self,
        template: ResourceTemplate,
    ) -> Result<ResourceSaveResult, RuntimeError> {
        if template.origin.is_some() {
            return Err(RuntimeError::invalid("请在资源的来源节点编辑内容"));
        }
        let summary = self.store_template(template)?;
        let reports = self.sync_pending(&summary.id)?;
        Ok(ResourceSaveResult { summary, reports })
    }

    pub(crate) fn delete_resource_template(
        &mut self,
        template_id: String,
    ) -> Result<(), RuntimeError> {
        if template_id == VELUNE_MCP_RESOURCE_ID {
            return Err(RuntimeError::invalid(
                "内置的 Velune MCP 只能按代理启用或停用",
            ));
        }
        self.template(&template_id)?;
        let templates: Vec<_> = self
            .resource_templates
            .iter()
            .filter(|template| template.id != template_id)
            .cloned()
            .collect();
        let bindings: Vec<_> = self
            .resource_bindings
            .iter()
            .filter(|binding| binding.template_id != template_id)
            .cloned()
            .collect();
        self.repository.store_resource_bindings(&bindings)?;
        self.resource_bindings = bindings;
        self.repository.store_resource_templates(&templates)?;
        self.resource_templates = templates;
        self.resource_observations
            .borrow_mut()
            .invalidate_template(&template_id);
        self.forget_template_in_rules(&template_id)
    }

    pub(super) fn import_runtime_resource(
        &self,
        runtime_id: &str,
        kind: RuntimeResourceKind,
        path: &str,
    ) -> Result<ImportedResource, RuntimeError> {
        if kind == RuntimeResourceKind::McpServers
            && path == velune_agent_runtime::mcp::LOCAL_SERVER_NAME
            && self
                .binding_index(runtime_id, VELUNE_MCP_RESOURCE_ID)
                .is_some()
        {
            return Err(RuntimeError::invalid(
                "内置的 Velune MCP 只能按代理启用或停用",
            ));
        }
        let mut revisions = BTreeMap::new();
        let config = self.management_config(runtime_id)?;
        let scope = management::ResourceScope::User;
        let (name, files) = match kind {
            RuntimeResourceKind::Skills => {
                let catalog = management::catalog(&config, kind, scope)?;
                let prefix = format!("{path}/");
                let mut files = Vec::new();
                for entry in catalog.entries.iter().filter(|entry| {
                    entry.node == management::Node::File && entry.key.path.starts_with(&prefix)
                }) {
                    let document = management::read(&config, &entry.key)?;
                    revisions.insert(entry.key.path.clone(), document.entry.revision);
                    files.push(management::SkillFile {
                        path: entry.key.path[prefix.len()..].to_owned(),
                        bytes: document.bytes,
                        executable: document.executable,
                    });
                }
                (path.to_owned(), files)
            }
            _ => {
                let document = management::read(&config, &user_key(kind, path))?;
                revisions.insert(path.to_owned(), document.entry.revision);
                let name = match kind {
                    RuntimeResourceKind::UserInstructions => self
                        .resolve_runtime_address(runtime_id)
                        .require_configured()?
                        .instance()
                        .name
                        .clone(),
                    RuntimeResourceKind::NativeAgentDefinitions
                    | RuntimeResourceKind::Commands
                    | RuntimeResourceKind::PathRules
                    | RuntimeResourceKind::CommandPolicies
                    | RuntimeResourceKind::OutputStyles => std::path::Path::new(path)
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    _ => path.to_owned(),
                };
                (
                    name,
                    vec![management::SkillFile {
                        path: path.to_owned(),
                        bytes: document.bytes,
                        executable: document.executable,
                    }],
                )
            }
        };
        let (content, notes) = management::parse(config.runtime, kind, &name, files)?;
        Ok(ImportedResource {
            imported: crate::ResourceTemplateImport {
                template: ResourceTemplate {
                    origin: None,
                    id: String::new(),
                    name,
                    content: template_content(content),
                },
                notes,
            },
            revisions,
        })
    }

    fn adopt_runtime_resource(
        &mut self,
        runtime_id: &str,
        kind: RuntimeResourceKind,
        path: &str,
    ) -> Result<ResourceSaveResult, RuntimeError> {
        let imported = self.import_runtime_resource(runtime_id, kind, path)?;
        let mut template = imported.imported.template;
        let summary = self.store_template(template.clone())?;
        template.id = summary.id.clone();
        let report = self.apply_to_runtime_with_revisions(
            &template,
            &TemplateApplyTarget {
                runtime_id: runtime_id.to_owned(),
                overwrite: true,
            },
            Some(&imported.revisions),
        );
        Ok(ResourceSaveResult {
            summary,
            reports: vec![report],
        })
    }

    pub(super) fn store_template(
        &mut self,
        template: ResourceTemplate,
    ) -> Result<ResourceTemplateSummary, RuntimeError> {
        let (templates, summary) = self.prepare_template(template)?;
        self.repository.store_resource_templates(&templates)?;
        self.resource_templates = templates;
        Ok(summary)
    }

    pub(super) fn prepare_template(
        &self,
        mut template: ResourceTemplate,
    ) -> Result<(Vec<ResourceTemplate>, ResourceTemplateSummary), RuntimeError> {
        if template.id == VELUNE_MCP_RESOURCE_ID {
            return Err(RuntimeError::invalid(
                "内置的 Velune MCP 只能按代理启用或停用",
            ));
        }
        if template.name.trim().is_empty() {
            return Err(RuntimeError::invalid("名称不能为空"));
        }
        let kind = template.content.kind();
        if kind != RuntimeResourceKind::UserInstructions {
            management::validate_name(&template.name)?;
        }
        if let ResourceTemplateContent::Subagent {
            model: Some(_),
            velune_model: Some(_),
            ..
        } = &template.content
        {
            return Err(RuntimeError::invalid("子 Agent 只能指定一个模型"));
        }
        if let Some(crate::SubagentModel::Velune(key)) = template.content.subagent_model()
            && !self
                .gateways
                .iter()
                .flat_map(|gateway| &gateway.providers)
                .flat_map(|provider| &provider.models)
                .any(|model| model.record_key == key)
        {
            return Err(RuntimeError::invalid("所选的 Velune 模型不存在"));
        }
        management::render(
            if matches!(
                template.content,
                ResourceTemplateContent::CommandPolicy { .. }
            ) {
                RuntimeKind::Codex166
            } else {
                RuntimeKind::ClaudeCode
            },
            &template.name,
            &canonical(&template.content),
        )?;
        let existing = self
            .resource_templates
            .iter()
            .position(|other| other.id == template.id && !template.id.is_empty());
        // A user may already own a template called velune_local from before
        // the built-in was added. Only new names need an availability check.
        let keeping_name =
            existing.is_some_and(|index| self.resource_templates[index].name == template.name);
        if !keeping_name
            && self
                .resource_templates
                .iter()
                .any(|other| other.name == template.name && other.content.kind() == kind)
        {
            return Err(RuntimeError::invalid("同类资源中已有相同名称"));
        }
        if let Some(index) = existing {
            if self.resource_templates[index].origin != template.origin {
                return Err(RuntimeError::invalid("请在资源的来源节点编辑内容"));
            }
            if self.resource_templates[index].content.kind() != kind {
                return Err(RuntimeError::invalid("资源的类别不能更改"));
            }
        } else {
            template.id = random_id()?;
        }
        let mut templates = self.resource_templates.clone();
        match existing {
            Some(index) => templates[index] = template.clone(),
            None => templates.push(template.clone()),
        }
        Ok((templates, distribution::summary(&template)?))
    }

    pub(crate) fn adopt_native_resource(
        &mut self,
        runtime_id: String,
        kind: RuntimeResourceKind,
        path: String,
    ) -> Result<ResourceSaveResult, RuntimeError> {
        self.require_idle_for_resources(&runtime_id)?;
        self.adopt_runtime_resource(&runtime_id, kind, &path)
    }
}

use super::*;

impl CoreRuntime {
    pub(in crate::local) fn sync_due_resources(&mut self) {
        let idle: Vec<_> = self
            .resource_sync_due
            .iter()
            .filter(|id| !self.runtime_in_use(id))
            .cloned()
            .collect();
        if idle.is_empty() {
            return;
        }
        for id in &idle {
            self.resource_sync_due.remove(id);
        }
        let ids: Vec<_> = self
            .resource_bindings
            .iter()
            .filter(|binding| idle.contains(&binding.runtime_id))
            .map(|binding| binding.template_id.clone())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        if !ids.is_empty() {
            for id in ids {
                let _ = self.sync_pending(&id);
            }
            self.data_changes
                .publish(velune_application_api::DataTopic::ResourceLibrary);
        }
    }

    pub(super) fn sync_pending(
        &mut self,
        template_id: &str,
    ) -> Result<Vec<TemplateApplyReport>, RuntimeError> {
        let template = self.template(template_id)?.clone();
        Ok(self.sync_template(&template, Vec::new()))
    }

    /// Apply explicit choices and pending bindings in one pass. A target
    /// selected for a refresh must only produce one write and one receipt.
    pub(super) fn sync_template(
        &mut self,
        template: &ResourceTemplate,
        mut targets: Vec<TemplateApplyTarget>,
    ) -> Vec<TemplateApplyReport> {
        let runtime_ids: Vec<_> = self
            .resource_bindings
            .iter()
            .filter(|binding| binding.template_id == template.id)
            .map(|binding| binding.runtime_id.clone())
            .collect();
        for runtime_id in runtime_ids {
            if self.runtime_in_use(&runtime_id) {
                self.resource_sync_due.insert(runtime_id);
                continue;
            }
            if !targets.iter().any(|target| target.runtime_id == runtime_id)
                && matches!(
                    self.sync_state(template, &runtime_id),
                    Ok(ResourceSyncState::Pending)
                )
            {
                targets.push(TemplateApplyTarget {
                    runtime_id,
                    overwrite: false,
                });
            }
        }
        self.apply_resource_targets(template, targets)
    }

    pub(crate) fn resource_sync_status(&self) -> Result<Vec<ResourceSyncStatus>, RuntimeError> {
        self.filtered_sync_status(None, None)
    }

    pub(crate) fn resource_drift(
        &self,
        runtime_id: String,
        template_id: String,
    ) -> Result<Vec<crate::ResourceDriftFile>, RuntimeError> {
        self.drift(self.template(&template_id)?, &runtime_id)
    }

    pub(crate) fn resource_native_import(
        &self,
        runtime_id: String,
        template_id: String,
    ) -> Result<crate::ResourceTemplateImport, RuntimeError> {
        self.native_import(self.template(&template_id)?, &runtime_id)
            .map(|result| result.imported)
    }

    pub(super) fn sync_state(
        &self,
        template: &ResourceTemplate,
        runtime_id: &str,
    ) -> Result<ResourceSyncState, RuntimeError> {
        let config = self.management_config(runtime_id)?;
        self.sync_state_for_config(template, runtime_id, &config)
    }

    pub(super) fn sync_state_for_config(
        &self,
        template: &ResourceTemplate,
        runtime_id: &str,
        config: &management::Config,
    ) -> Result<ResourceSyncState, RuntimeError> {
        let kind = template.content.kind();
        let bridge = self.collaboration.mcp_bridge(runtime_id, config);
        let rendered = match render_for_agent(config, template, bridge)? {
            Some(Rendering::Skipped { reason }) => {
                return Ok(ResourceSyncState::Unsupported { reason });
            }
            Some(Rendering::Files { files, .. }) => Some(files),
            None => None,
        };
        let Some(index) = self.binding_index(runtime_id, &template.id) else {
            return Ok(ResourceSyncState::NotEnabled);
        };
        let binding = &self.resource_bindings[index];
        let (mut drifted, mut missing) = (Vec::new(), Vec::new());
        for entry in &binding.entries {
            match read_native(config, &user_key(kind, &entry.key.path))? {
                Native::Absent => missing.push(entry.key.path.clone()),
                Native::Present { fingerprint, .. } if fingerprint != entry.fingerprint => {
                    drifted.push(entry.key.path.clone())
                }
                Native::Present { .. } => {}
            }
        }
        if !drifted.is_empty() {
            return Ok(ResourceSyncState::Drifted { paths: drifted });
        }
        if !missing.is_empty() {
            return Ok(ResourceSyncState::Missing { paths: missing });
        }
        let Some(rendered) = rendered else {
            return Ok(ResourceSyncState::Pending);
        };
        let rendered: BTreeMap<_, _> = rendered
            .iter()
            .map(|file| {
                (
                    file.key.path.as_str(),
                    management::fingerprint(file.key.kind, &file.bytes),
                )
            })
            .collect();
        let bound: BTreeMap<_, _> = binding
            .entries
            .iter()
            .map(|entry| (entry.key.path.as_str(), entry.fingerprint.clone()))
            .collect();
        Ok(if rendered == bound {
            ResourceSyncState::Synced
        } else {
            ResourceSyncState::Pending
        })
    }

    fn drift(
        &self,
        template: &ResourceTemplate,
        runtime_id: &str,
    ) -> Result<Vec<crate::ResourceDriftFile>, RuntimeError> {
        let config = self.management_config(runtime_id)?;
        let kind = template.content.kind();
        let mut sides: BTreeMap<String, Option<Vec<u8>>> = BTreeMap::new();
        let bridge = self.collaboration.mcp_bridge(runtime_id, &config);
        if let Some(Rendering::Files { files, .. }) = render_for_agent(&config, template, bridge)? {
            for file in files {
                sides.insert(file.key.path.clone(), Some(file.bytes));
            }
        }
        if let Some(index) = self.binding_index(runtime_id, &template.id) {
            for entry in &self.resource_bindings[index].entries {
                sides.entry(entry.key.path.clone()).or_default();
            }
        }
        let mut files = Vec::new();
        for (path, library) in sides {
            let native = match management::read(&config, &user_key(kind, &path)) {
                Ok(document) => Some(document.bytes),
                Err(error) if error.code() == management::ErrorCode::Missing => None,
                Err(error) => return Err(error.into()),
            };
            let same = match (&native, &library) {
                (Some(native), Some(library)) => {
                    management::fingerprint(kind, native) == management::fingerprint(kind, library)
                }
                (None, None) => true,
                _ => false,
            };
            if same {
                continue;
            }
            let show = |bytes: Option<Vec<u8>>| -> Option<Option<String>> {
                let Some(bytes) = bytes else {
                    return Some(None);
                };
                if kind == RuntimeResourceKind::McpServers {
                    let mut value = serde_json::from_slice::<Value>(&bytes).ok()?;
                    if template.id == VELUNE_MCP_RESOURCE_ID && !config.execution.is_local() {
                        // Keep endpoint changes visible without copying guest credentials into the UI.
                        for field in ["headers", "http_headers", "env"] {
                            if let Some(fields) = value[field].as_object_mut() {
                                for secret in fields.values_mut() {
                                    *secret = Value::String("••••".into());
                                }
                            }
                        }
                    }
                    return serde_json::to_string_pretty(&value).ok().map(Some);
                }
                String::from_utf8(bytes).ok().map(Some)
            };
            let (native, library) = (show(native), show(library));
            files.push(crate::ResourceDriftFile {
                path,
                binary: native.is_none() || library.is_none(),
                native: native.flatten(),
                library: library.flatten(),
            });
        }
        Ok(files)
    }

    pub(super) fn read_unmanaged_source(
        &self,
        config: &management::Config,
        runtime_id: &str,
        kind: RuntimeResourceKind,
    ) -> Result<velune_application_api::ResourceSourceContents, RuntimeError> {
        use velune_application_api::ResourceSourceContents;
        let mut found = Vec::new();
        let catalog = management::catalog(config, kind, management::ResourceScope::User)?;
        match catalog.support {
            management::Support::Supported => {}
            management::Support::Unsupported { reason } => {
                return Ok(ResourceSourceContents::Unsupported { reason });
            }
        }
        let managed: Vec<&str> = self
            .resource_bindings
            .iter()
            .filter(|binding| binding.runtime_id == runtime_id)
            .flat_map(|binding| binding.entries.iter())
            .filter(|entry| entry.key.kind == kind)
            .map(|entry| entry.key.path.as_str())
            .collect();
        for entry in catalog.entries {
            if entry.state != management::EntryState::Present {
                continue;
            }
            if entry.node != management::Node::File {
                continue;
            }
            let path = if kind == RuntimeResourceKind::Skills {
                // A skill is rooted at its declaration, not at every directory in skills/.
                let Some(name) = entry.key.path.strip_suffix("/SKILL.md") else {
                    continue;
                };
                if name.contains('/')
                    || managed
                        .iter()
                        .any(|path| path.starts_with(&format!("{name}/")))
                {
                    continue;
                }
                name.to_owned()
            } else {
                if managed.contains(&entry.key.path.as_str()) {
                    continue;
                }
                entry.key.path
            };
            found.push(UnmanagedRuntimeResource {
                runtime_id: runtime_id.to_owned(),
                kind,
                path,
            });
        }
        Ok(ResourceSourceContents::Supported { items: found })
    }

    pub(in crate::local) fn unmanaged_resources(
        &self,
        runtime_id: &str,
        kind: RuntimeResourceKind,
    ) -> Result<Vec<UnmanagedRuntimeResource>, RuntimeError> {
        Ok(self
            .read_unmanaged_source(&self.management_config(runtime_id)?, runtime_id, kind)?
            .items()
            .to_vec())
    }

    pub(super) fn native_import(
        &self,
        template: &ResourceTemplate,
        runtime_id: &str,
    ) -> Result<ImportedResource, RuntimeError> {
        let Some(index) = self.binding_index(runtime_id, &template.id) else {
            self.resolve_runtime_address(runtime_id)
                .require_configured()?;
            return Err(RuntimeError::invalid("此运行时没有启用该资源"));
        };
        let kind = template.content.kind();
        let path = self.resource_bindings[index]
            .entries
            .first()
            .map(|entry| match kind {
                RuntimeResourceKind::Skills => entry
                    .key
                    .path
                    .split('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
                _ => entry.key.path.clone(),
            })
            .ok_or_else(|| RuntimeError::invalid("该运行时没有此资源的原生内容"))?;
        let mut imported = self.import_runtime_resource(runtime_id, kind, &path)?;
        imported.imported.template.id = template.id.clone();
        imported.imported.template.name = template.name.clone();
        Ok(imported)
    }
}

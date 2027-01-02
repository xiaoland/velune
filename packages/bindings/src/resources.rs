use super::*;

#[uniffi::export]
pub fn resource_hook_uses_matcher(event: String) -> bool {
    velune_application_api::CommandHook::uses_matcher(&event)
}

#[uniffi::export]
pub fn resource_hook_events() -> Vec<String> {
    velune_application_api::CommandHook::EVENTS
        .map(String::from)
        .into()
}

#[uniffi::export]
pub fn velune_mcp_resource_id() -> String {
    velune_application_api::VELUNE_MCP_RESOURCE_ID.into()
}

/// MCP 服务器的编辑器 JSON：三端共用 Rust 的解析与序列化。
#[uniffi::export]
pub fn resource_mcp_json(transport: TemplateMcpTransport, timeout_seconds: Option<u32>) -> String {
    velune_application_api::mcp_to_json(&transport, timeout_seconds)
}

/// 应用没有完全成功时的说明段，空表示已完整处理。客户端逐段翻译后用「；」连接。
#[uniffi::export]
pub fn template_report_incomplete(report: TemplateApplyReport) -> Vec<LocalizedText> {
    velune_application_api::incomplete_detail(&report)
}

/// 编辑中的文本经常不完整，所以拒绝是常态结果而不是错误。
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum McpJsonOutcome {
    Parsed { imported: McpJsonImport },
    Rejected { reason: String },
}

#[uniffi::export]
pub fn resource_mcp_from_json(text: String) -> McpJsonOutcome {
    match velune_application_api::mcp_from_json(&text) {
        Ok(imported) => McpJsonOutcome::Parsed { imported },
        Err(reason) => McpJsonOutcome::Rejected { reason },
    }
}

#[uniffi::export]
impl VeluneApplication {
    pub fn list_resource_templates(&self) -> Result<Vec<ResourceTemplateSummary>, BindingError> {
        request!(self, "list_resource_templates", ListResourceTemplates)
    }
    pub fn read_resource_template(
        &self,
        template_id: String,
    ) -> Result<ResourceTemplate, BindingError> {
        request!(
            self,
            "read_resource_template",
            ReadResourceTemplate { template_id }
        )
    }
    pub fn distribute_resource_template(
        &self,
        source_device_id: String,
        template: ResourceTemplate,
        expected_version: Option<String>,
        targets: Vec<TemplateApplyTarget>,
    ) -> Result<ResourceSaveResult, BindingError> {
        let initial_rule = None;
        request!(
            self,
            "distribute_resource_template",
            DistributeResourceTemplate {
                source_device_id,
                template,
                expected_version,
                targets,
                initial_rule
            }
        )
    }

    pub fn distribute_resource_rule(
        &self,
        source_device_id: String,
        template: ResourceTemplate,
        rule: AssemblyRule,
    ) -> Result<ResourceSaveResult, BindingError> {
        let initial_rule = Some(rule);
        let expected_version = None;
        let targets = Vec::new();
        request!(
            self,
            "distribute_resource_template",
            DistributeResourceTemplate {
                source_device_id,
                template,
                expected_version,
                targets,
                initial_rule
            }
        )
    }

    pub fn import_git_resource(
        &self,
        directory: String,
        if_commit: String,
        kind: RuntimeResourceKind,
        name: String,
        if_version: Option<String>,
    ) -> Result<ResourceSaveResult, BindingError> {
        request!(
            self,
            "import_git_resource",
            ImportGitResource {
                directory,
                if_commit,
                kind,
                name,
                if_version
            }
        )
    }

    pub fn save_resource_template(
        &self,
        template: ResourceTemplate,
    ) -> Result<ResourceSaveResult, BindingError> {
        request!(
            self,
            "save_resource_template",
            SaveResourceTemplate { template }
        )
    }
    pub fn delete_resource_template(&self, template_id: String) -> Result<(), BindingError> {
        request!(self, "delete_resource_template", DeleteResourceTemplate { template_id }; unit)
    }
    pub fn import_runtime_resource(
        &self,
        runtime_id: String,
        kind: RuntimeResourceKind,
        path: String,
    ) -> Result<ResourceTemplateImport, BindingError> {
        request!(
            self,
            "import_runtime_resource",
            ImportRuntimeResource {
                runtime_id,
                kind,
                path
            }
        )
    }
    pub fn adopt_runtime_resource(
        &self,
        runtime_id: String,
        kind: RuntimeResourceKind,
        path: String,
    ) -> Result<ResourceSaveResult, BindingError> {
        request!(
            self,
            "adopt_runtime_resource",
            AdoptRuntimeResource {
                runtime_id,
                kind,
                path
            }
        )
    }
    pub fn resource_sync_status(&self) -> Result<Vec<ResourceSyncStatus>, BindingError> {
        request!(self, "resource_sync_status", ReadResourceSyncStatus)
    }
    pub fn resource_drift(
        &self,
        runtime_id: String,
        template_id: String,
    ) -> Result<Vec<ResourceDriftFile>, BindingError> {
        request!(
            self,
            "resource_drift",
            ReadResourceDrift {
                runtime_id,
                template_id
            }
        )
    }
    pub fn resource_catalog(&self) -> Result<ResourceCatalogSnapshot, BindingError> {
        let attempt = self
            .resource_catalog_install
            .lock()
            .map_err(|_| BindingError::closed())?
            .begin();
        let snapshot = request!(self, "resource_catalog", ReadResourceCatalog)?;
        self.resource_catalog_install
            .lock()
            .map_err(|_| BindingError::closed())?
            .install(attempt, &snapshot)?;
        Ok(snapshot)
    }
    pub fn assembly_rules(&self) -> Result<Vec<AssemblyRule>, BindingError> {
        request!(self, "assembly_rules", ReadAssemblyRules)
    }
    pub fn save_assembly_rule(&self, rule: AssemblyRule) -> Result<(), BindingError> {
        request!(self, "save_assembly_rule", SaveAssemblyRule { rule }; unit)
    }
    pub fn delete_assembly_rule(&self, rule_id: String) -> Result<(), BindingError> {
        request!(self, "delete_assembly_rule", DeleteAssemblyRule { rule_id }; unit)
    }
    pub fn preview_assembly(
        &self,
        context: AssemblyContext,
        overrides: Vec<AssemblyOverride>,
    ) -> Result<Vec<AssemblyDecision>, BindingError> {
        request!(
            self,
            "preview_assembly",
            PreviewAssembly { context, overrides }
        )
    }
    pub fn loaded_resources(&self) -> Result<Vec<LoadedResource>, BindingError> {
        request!(self, "loaded_resources", ReadLoadedResources)
    }
    pub fn set_assembly_override(
        &self,
        template_id: String,
        enabled: Option<bool>,
    ) -> Result<(), BindingError> {
        request!(
            self,
            "set_assembly_override",
            SetAssemblyOverride {
                template_id,
                enabled
            };
            unit
        )
    }
    pub fn apply_resource_template(
        &self,
        template_id: String,
        targets: Vec<TemplateApplyTarget>,
    ) -> Result<Vec<TemplateApplyReport>, BindingError> {
        request!(
            self,
            "apply_resource_template",
            ApplyResourceTemplate {
                template_id,
                targets
            }
        )
    }
    pub fn resource_native_import(
        &self,
        runtime_id: String,
        template_id: String,
    ) -> Result<ResourceTemplateImport, BindingError> {
        request!(
            self,
            "resource_native_import",
            ReadResourceNativeImport {
                runtime_id,
                template_id
            }
        )
    }
    pub fn resolve_resource_binding(
        &self,
        runtime_id: String,
        template_id: String,
        resolution: ResourceBindingResolution,
    ) -> Result<ResourceBindingReceipt, BindingError> {
        request!(
            self,
            "resolve_resource_binding",
            ResolveResourceBinding {
                runtime_id,
                template_id,
                resolution
            }
        )
    }
}

#[derive(uniffi::Enum)]
pub enum GitLibraryRead {
    Loaded {
        commit: String,
        templates: Vec<ResourceTemplate>,
    },
    Rejected {
        reason: String,
    },
}

#[cfg(feature = "local-runtime")]
#[uniffi::export]
pub fn read_git_library(directory: String) -> GitLibraryRead {
    match velune_application::read_git_library(std::path::Path::new(&directory)) {
        Ok((commit, templates)) => GitLibraryRead::Loaded { commit, templates },
        Err(reason) => GitLibraryRead::Rejected { reason },
    }
}

#[cfg(feature = "local-runtime")]
#[uniffi::export]
pub fn session_resource_limitation(
    agent_kind: String,
    kind: RuntimeResourceKind,
) -> Option<String> {
    let Some(agent) = conversation::RuntimeKind::ALL
        .into_iter()
        .find(|agent| agent.id() == agent_kind)
    else {
        return Some("未知的代理类型，无法预览会话资源".into());
    };
    velune_application::session_resource_limitation(agent, kind).map(str::to_owned)
}

#[cfg(feature = "local-runtime")]
#[uniffi::export]
pub fn resource_native_limitation(agent_kind: String, kind: RuntimeResourceKind) -> Option<String> {
    let Some(agent) = conversation::RuntimeKind::ALL
        .into_iter()
        .find(|agent| agent.id() == agent_kind)
    else {
        return Some("未知的代理类型，无法预览会话资源".into());
    };
    velune_application::native_resource_limitation(agent, kind).map(str::to_owned)
}

#[cfg(feature = "local-runtime")]
#[uniffi::export]
pub fn read_git_library_index(home_directory: String) -> Result<GitLibraryIndex, BindingError> {
    velune_application::read_git_library_index(std::path::Path::new(&home_directory))
        .map_err(BindingError::invalid)
}

#[cfg(feature = "local-runtime")]
#[uniffi::export]
pub fn git_resource_state(
    index: &GitLibraryIndex,
    current: Option<ResourceTemplateSummary>,
    directory: String,
    commit: String,
) -> GitResourceState {
    index.state(current.as_ref(), &directory, &commit)
}

/// Shared by all views of one backend. A host restart starts a new epoch;
/// late responses from the previous epoch cannot displace a newer result.
#[derive(Default)]
pub(super) struct CatalogInstall {
    requested: u64,
    installed_attempt: u64,
    epoch: String,
    version: u64,
    retired_epochs: std::collections::BTreeSet<String>,
}

impl CatalogInstall {
    pub(super) fn begin(&mut self) -> u64 {
        self.requested += 1;
        self.requested
    }

    fn install(
        &mut self,
        attempt: u64,
        snapshot: &ResourceCatalogSnapshot,
    ) -> Result<(), BindingError> {
        self.install_version(
            attempt,
            &snapshot.observation_epoch,
            snapshot.observation_version,
        )
    }

    pub(super) fn install_version(
        &mut self,
        attempt: u64,
        epoch: &str,
        version: u64,
    ) -> Result<(), BindingError> {
        if self.retired_epochs.contains(epoch)
            || (epoch == self.epoch && version < self.version)
            || (epoch != self.epoch && attempt < self.installed_attempt)
        {
            return Err(Failure::new(FailureClass::Stale, "目录已更新，请重新读取").into());
        }
        self.installed_attempt = self.installed_attempt.max(attempt);
        if self.epoch != epoch && !self.epoch.is_empty() {
            self.retired_epochs.insert(self.epoch.clone());
        }
        self.epoch = epoch.to_owned();
        self.version = version;
        Ok(())
    }
}

#[cfg(test)]
mod catalog_install_tests {
    use super::*;

    fn snapshot(epoch: &str, version: u64) -> ResourceCatalogSnapshot {
        ResourceCatalogSnapshot {
            templates: vec![],
            statuses: vec![],
            unmanaged: vec![],
            runtimes: vec![],
            rules: vec![],
            observation_epoch: epoch.into(),
            observation_version: version,
            sources: vec![],
            sync_observations: vec![],
        }
    }

    #[test]
    fn resource_observation_rejects_late_host_versions_and_epochs() {
        let mut install = CatalogInstall::default();
        let old = install.begin();
        let new = install.begin();
        install.install(new, &snapshot("host", 2)).unwrap();
        assert!(install.install(old, &snapshot("host", 1)).is_err());
        let before_restart = install.begin();
        let after_restart = install.begin();
        let late_old = install.begin();
        install
            .install(after_restart, &snapshot("restarted", 1))
            .unwrap();
        assert!(
            install
                .install(before_restart, &snapshot("host", 3))
                .is_err()
        );
        assert!(install.install(late_old, &snapshot("host", 4)).is_err());
    }
}

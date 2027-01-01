use super::*;
use command_groups::Resources;

impl Application {
    /// 资源库的写入无论成败都发布变更：部分同步成功时，客户端也要看到宿主的真实状态。
    pub(super) fn dispatch_resources(&mut self, command: Resources) -> Result<Response, Error> {
        let writes = matches!(
            command,
            Resources::SaveResourceTemplate { .. }
                | Resources::ImportGitResource { .. }
                | Resources::DeleteResourceTemplate { .. }
                | Resources::AdoptRuntimeResource { .. }
                | Resources::DistributeResourceTemplate { .. }
                | Resources::ApplyResourceTemplate { .. }
                | Resources::ResolveResourceBinding { .. }
                | Resources::SaveAssemblyRule { .. }
                | Resources::DeleteAssemblyRule { .. }
                | Resources::SetAssemblyOverride { .. }
        );
        let outcome = self.resources_outcome(command);
        if writes {
            let _ = self.standard(|core| {
                core.data_changes
                    .publish(velune_application_api::DataTopic::ResourceLibrary);
                Ok(())
            });
        }
        outcome
    }

    fn resources_outcome(&mut self, command: Resources) -> Result<Response, Error> {
        Ok(match command {
            Resources::ListResourceTemplates => Response::ListResourceTemplates(
                self.standard(|core| core.list_resource_templates())?,
            ),
            Resources::ReadResourceTemplate { template_id } => Response::ReadResourceTemplate(
                self.standard(|core| core.read_resource_template(template_id))?,
            ),
            Resources::DistributeResourceTemplate {
                source_device_id,
                template,
                expected_version,
                targets,
                initial_rule,
            } => Response::DistributeResourceTemplate(self.standard(|core| {
                core.distribute_resource_template(
                    source_device_id,
                    template,
                    expected_version,
                    targets,
                    initial_rule,
                )
            })?),
            Resources::ImportGitResource {
                directory,
                if_commit,
                kind,
                name,
                if_version,
            } => Response::ImportGitResource(self.standard(|core| {
                core.import_git_resource(&directory, &if_commit, kind, &name, if_version.as_deref())
            })?),
            Resources::SaveResourceTemplate { template } => Response::SaveResourceTemplate(
                self.standard(|core| core.save_resource_template(template))?,
            ),
            Resources::DeleteResourceTemplate { template_id } => {
                self.standard(|core| core.delete_resource_template(template_id))?;
                Response::DeleteResourceTemplate
            }
            Resources::ImportRuntimeResource {
                runtime_id,
                kind,
                path,
            } => Response::ImportRuntimeResource(
                self.standard(|core| core.import_native_resource(runtime_id, kind, path))?,
            ),
            Resources::AdoptRuntimeResource {
                runtime_id,
                kind,
                path,
            } => Response::AdoptRuntimeResource(
                self.standard(|core| core.adopt_native_resource(runtime_id, kind, path))?,
            ),
            Resources::ReadResourceSyncStatus => {
                Response::ReadResourceSyncStatus(self.standard(|core| core.resource_sync_status())?)
            }
            Resources::ReadResourceDrift {
                runtime_id,
                template_id,
            } => Response::ReadResourceDrift(
                self.standard(|core| core.resource_drift(runtime_id, template_id))?,
            ),
            Resources::ReadResourceCatalog => {
                Response::ReadResourceCatalog(self.standard(|core| core.resource_catalog())?)
            }
            Resources::ReadAssemblyRules => {
                Response::ReadAssemblyRules(self.standard(|core| core.read_assembly_rules())?)
            }
            Resources::SaveAssemblyRule { rule } => {
                self.standard(|core| core.save_assembly_rule(rule))?;
                Response::SaveAssemblyRule
            }
            Resources::DeleteAssemblyRule { rule_id } => {
                self.standard(|core| core.delete_assembly_rule(rule_id))?;
                Response::DeleteAssemblyRule
            }
            Resources::ReadLoadedResources => {
                Response::ReadLoadedResources(self.standard(|core| core.loaded_resources())?)
            }
            Resources::SetAssemblyOverride {
                template_id,
                enabled,
            } => {
                self.standard(|core| core.set_assembly_override(template_id, enabled))?;
                Response::SetAssemblyOverride
            }
            Resources::PreviewAssembly { context, overrides } => Response::PreviewAssembly(
                self.standard(|core| core.preview_assembly(context, overrides))?,
            ),
            Resources::ApplyResourceTemplate {
                template_id,
                targets,
            } => Response::ApplyResourceTemplate(
                self.standard(|core| core.apply_resource_template(template_id, targets))?,
            ),
            Resources::ReadResourceNativeImport {
                runtime_id,
                template_id,
            } => Response::ReadResourceNativeImport(
                self.standard(|core| core.resource_native_import(runtime_id, template_id))?,
            ),
            Resources::ResolveResourceBinding {
                runtime_id,
                template_id,
                resolution,
            } => Response::ResolveResourceBinding(self.standard(|core| {
                core.resolve_resource_binding(runtime_id, template_id, resolution)
            })?),
        })
    }
}

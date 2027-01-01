use super::*;
use velune_application_api::{
    ResourceBindingCommit, ResourceBindingReceipt, ResourceFileEffect, ResourceFileResult,
};

fn report(runtime_id: &str, outcome: TemplateApplyOutcome) -> TemplateApplyReport {
    TemplateApplyReport {
        runtime_id: runtime_id.to_owned(),
        outcome,
        notes: Vec::new(),
        files: Vec::new(),
        binding: ResourceBindingCommit::NotAttempted,
    }
}

fn resource_failure(error: RuntimeError) -> TemplateApplyOutcome {
    TemplateApplyOutcome::Failed {
        reason: error.to_string(),
    }
}

fn file_failure(error: management::Error) -> ResourceFileEffect {
    let unknown = error.code() == management::ErrorCode::Unavailable;
    let failure = crate::conversation_stage_failure("resource_file", RuntimeError::from(error));
    if unknown {
        ResourceFileEffect::Unknown { failure }
    } else {
        ResourceFileEffect::Rejected { failure }
    }
}

fn failed_file(effect: &ResourceFileEffect) -> Option<crate::Failure> {
    match effect {
        ResourceFileEffect::Rejected { failure } | ResourceFileEffect::Unknown { failure } => {
            Some(failure.clone())
        }
        _ => None,
    }
}

fn has_file_effect(files: &[ResourceFileResult]) -> bool {
    files.iter().any(|file| {
        matches!(
            file.effect,
            ResourceFileEffect::Written | ResourceFileEffect::Removed
        )
    })
}

struct PlannedWrite {
    file: management::RenderedFile,
    expected: ExpectedRevision,
    fingerprint: String,
}

struct Plan {
    outcome: TemplateApplyOutcome,
    notes: Vec<String>,
    writes: Vec<PlannedWrite>,
    deletes: Vec<(management::ResourceKey, ExpectedRevision)>,
    unchanged: Vec<(String, String)>,
}

impl Plan {
    fn stopped(outcome: TemplateApplyOutcome, notes: Vec<String>) -> Self {
        Self {
            outcome,
            notes,
            writes: Vec::new(),
            deletes: Vec::new(),
            unchanged: Vec::new(),
        }
    }
}

fn prune_directories(config: &management::Config, kind: RuntimeResourceKind, removed: &[&str]) {
    if kind != RuntimeResourceKind::Skills {
        return;
    }
    let mut directories = std::collections::BTreeSet::new();
    for path in removed {
        let mut parent = std::path::Path::new(path).parent();
        while let Some(directory) = parent.filter(|path| !path.as_os_str().is_empty()) {
            directories.insert(directory.to_path_buf());
            parent = directory.parent();
        }
    }
    let Ok(catalog) = management::catalog(config, kind, management::ResourceScope::User) else {
        return;
    };
    for directory in directories.iter().rev() {
        let path = directory.to_string_lossy();
        let found = catalog
            .entries
            .iter()
            .find(|entry| entry.key.path == path && entry.node == management::Node::Directory);
        if let Some(entry) = found
            && let Some(revision) = &entry.revision
        {
            let _ = management::delete(
                config,
                &entry.key,
                &ExpectedRevision::Match(revision.clone()),
            );
        }
    }
}

impl CoreRuntime {
    pub(crate) fn apply_resource_template(
        &mut self,
        template_id: String,
        targets: Vec<TemplateApplyTarget>,
    ) -> Result<Vec<TemplateApplyReport>, RuntimeError> {
        let template = self.template(&template_id)?.clone();
        Ok(self.apply_resource_targets(&template, targets))
    }

    pub(super) fn apply_resource_targets(
        &mut self,
        template: &ResourceTemplate,
        targets: Vec<TemplateApplyTarget>,
    ) -> Vec<TemplateApplyReport> {
        let mut stopped = false;
        targets
            .into_iter()
            .map(|target| {
                if stopped {
                    return report(&target.runtime_id, TemplateApplyOutcome::NotAttempted);
                }
                let result = self.apply_to_runtime(template, &target);
                stopped = matches!(result.binding, ResourceBindingCommit::Failed { .. });
                result
            })
            .collect()
    }

    pub(crate) fn resolve_resource_binding(
        &mut self,
        runtime_id: String,
        template_id: String,
        resolution: ResourceBindingResolution,
    ) -> Result<ResourceBindingReceipt, RuntimeError> {
        if !matches!(resolution, ResourceBindingResolution::Unmanage) {
            self.require_idle_for_resources(&runtime_id)?;
        }
        let template = self.template(&template_id)?.clone();
        self.resolve_binding(&runtime_id, &template, resolution)
    }

    fn plan(
        &self,
        config: &management::Config,
        runtime_id: &str,
        template: &ResourceTemplate,
        rendering: Rendering,
        overwrite: bool,
        revisions: Option<&BTreeMap<String, Option<String>>>,
    ) -> Result<Plan, RuntimeError> {
        let kind = template.content.kind();
        let (files, notes) = match rendering {
            Rendering::Skipped { reason } => {
                return Ok(Plan::stopped(
                    TemplateApplyOutcome::Skipped { reason },
                    Vec::new(),
                ));
            }
            Rendering::Files { files, notes } => (files, notes),
        };
        let mut holders: BTreeMap<(RuntimeResourceKind, &str), (&str, &str)> = BTreeMap::new();
        for binding in self
            .resource_bindings
            .iter()
            .filter(|binding| binding.runtime_id == runtime_id)
        {
            for entry in &binding.entries {
                holders.insert(
                    (entry.key.kind, entry.key.path.as_str()),
                    (binding.template_id.as_str(), entry.fingerprint.as_str()),
                );
            }
        }
        let (mut unmanaged, mut drifted) = (Vec::new(), Vec::new());
        let (mut writes, mut deletes, mut unchanged) = (Vec::new(), Vec::new(), Vec::new());
        for file in files {
            let rendered_fingerprint = management::fingerprint(file.key.kind, &file.bytes);
            let holder = holders.get(&(kind, file.key.path.as_str())).copied();
            if kind == RuntimeResourceKind::Hooks
                && holder.is_some_and(|(owner, _)| owner != template.id)
            {
                return Err(RuntimeError::invalid(
                    "此事件和匹配条件已有其他 Hook 在同步，请先停止原同步",
                ));
            }
            let current = read_native(config, &file.key)?;
            check_imported_revision(revisions, &file.key, &current)?;
            let expected = match current {
                Native::Absent => {
                    if holder.is_some_and(|(owner, _)| owner == template.id) {
                        drifted.push(file.key.path.clone());
                        overwrite.then_some(ExpectedRevision::Missing)
                    } else {
                        Some(ExpectedRevision::Missing)
                    }
                }
                Native::Present { fingerprint, .. } if fingerprint == rendered_fingerprint => {
                    unchanged.push((file.key.path.clone(), fingerprint));
                    None
                }
                Native::Present {
                    revision,
                    fingerprint,
                } => match holder {
                    Some((owner, written)) if owner == template.id && written == fingerprint => {
                        Some(ExpectedRevision::Match(revision))
                    }
                    Some((owner, _)) if owner == template.id => {
                        drifted.push(file.key.path.clone());
                        overwrite.then_some(ExpectedRevision::Match(revision))
                    }
                    _ => {
                        unmanaged.push(file.key.path.clone());
                        overwrite.then_some(ExpectedRevision::Match(revision))
                    }
                },
            };
            if let Some(expected) = expected {
                writes.push(PlannedWrite {
                    fingerprint: rendered_fingerprint,
                    file,
                    expected,
                });
            }
        }
        if let Some(index) = self.binding_index(runtime_id, &template.id) {
            let rendered: Vec<_> = writes
                .iter()
                .map(|write| write.file.key.path.as_str())
                .chain(unchanged.iter().map(|(path, _)| path.as_str()))
                .collect();
            let rendered_all: Vec<String> =
                rendered.iter().map(|path| (*path).to_owned()).collect();
            let stale: Vec<_> = self.resource_bindings[index]
                .entries
                .iter()
                .filter(|entry| !rendered_all.contains(&entry.key.path))
                .collect();
            for entry in stale {
                let key = user_key(kind, &entry.key.path);
                let current = read_native(config, &key)?;
                check_imported_revision(revisions, &key, &current)?;
                match current {
                    Native::Absent => {}
                    Native::Present {
                        revision,
                        fingerprint,
                    } => {
                        if fingerprint != entry.fingerprint {
                            drifted.push(entry.key.path.clone());
                        }
                        if fingerprint == entry.fingerprint || overwrite {
                            deletes.push((key, ExpectedRevision::Match(revision)));
                        }
                    }
                }
            }
        }
        if (!unmanaged.is_empty() || !drifted.is_empty()) && !overwrite {
            return Ok(Plan::stopped(
                TemplateApplyOutcome::Conflict { unmanaged, drifted },
                notes,
            ));
        }
        let outcome = if writes.is_empty() && deletes.is_empty() {
            TemplateApplyOutcome::Unchanged
        } else if writes
            .iter()
            .all(|write| matches!(write.expected, ExpectedRevision::Missing))
            && deletes.is_empty()
        {
            TemplateApplyOutcome::Create
        } else {
            TemplateApplyOutcome::Update
        };
        Ok(Plan {
            outcome,
            notes,
            writes,
            deletes,
            unchanged,
        })
    }

    pub(super) fn apply_to_runtime(
        &mut self,
        template: &ResourceTemplate,
        target: &TemplateApplyTarget,
    ) -> TemplateApplyReport {
        self.apply_to_runtime_with_revisions(template, target, None)
    }

    pub(super) fn apply_to_runtime_with_revisions(
        &mut self,
        template: &ResourceTemplate,
        target: &TemplateApplyTarget,
        revisions: Option<&BTreeMap<String, Option<String>>>,
    ) -> TemplateApplyReport {
        let runtime_id = target.runtime_id.as_str();
        if let Err(error) = self.require_idle_for_resources(runtime_id) {
            return report(runtime_id, resource_failure(error));
        }
        let config = match self.management_config(runtime_id) {
            Ok(config) => config,
            Err(error) => return report(runtime_id, resource_failure(error)),
        };
        let candidate = if template.id == VELUNE_MCP_RESOURCE_ID {
            match self.prepare_mcp_bridge(runtime_id, &config) {
                Ok(bridge) => bridge,
                Err(e) => return report(runtime_id, resource_failure(e)),
            }
        } else {
            None
        };
        let bridge = candidate
            .as_ref()
            .or_else(|| self.collaboration.mcp_bridge(runtime_id, &config));
        let rendering = match render_for_agent(&config, template, bridge) {
            Ok(Some(rendering)) => rendering,
            Ok(None) => {
                return report(
                    runtime_id,
                    resource_failure(RuntimeError::invalid("Velune MCP 连接已关闭")),
                );
            }
            Err(error) => return report(runtime_id, resource_failure(error)),
        };
        let plan = match self.plan(
            &config,
            runtime_id,
            template,
            rendering,
            target.overwrite,
            revisions,
        ) {
            Ok(plan) => plan,
            Err(error) => return report(runtime_id, resource_failure(error)),
        };
        let applicable = matches!(
            plan.outcome,
            TemplateApplyOutcome::Create
                | TemplateApplyOutcome::Update
                | TemplateApplyOutcome::Unchanged
        );
        let mut report = report(runtime_id, plan.outcome);
        report.notes = plan.notes;
        if !applicable {
            return report;
        }
        let kind = template.content.kind();
        let mut entries: Vec<BoundEntry> = plan
            .unchanged
            .iter()
            .map(|(path, fingerprint)| BoundEntry {
                key: RuntimeResourceKey {
                    kind,
                    scope: RuntimeResourceScope::User,
                    path: path.clone(),
                },
                fingerprint: fingerprint.clone(),
            })
            .collect();
        report
            .files
            .extend(entries.iter().map(|entry| ResourceFileResult {
                key: entry.key.clone(),
                effect: ResourceFileEffect::AlreadySatisfied,
            }));
        let offset = report.files.len();
        report.files.extend(
            plan.writes
                .iter()
                .map(|write| &write.file.key)
                .chain(plan.deletes.iter().map(|(key, _)| key))
                .map(|key| ResourceFileResult {
                    key: key.clone(),
                    effect: ResourceFileEffect::NotAttempted,
                }),
        );
        let previous_entries = self
            .binding_index(runtime_id, &template.id)
            .map(|index| self.resource_bindings[index].entries.as_slice())
            .unwrap_or_default();
        let mut failure = None;
        for (index, write) in plan.writes.iter().enumerate() {
            let result = &mut report.files[offset + index];
            match management::write(
                &config,
                &write.file.key,
                &write.expected,
                &write.file.bytes,
                write.file.executable,
            ) {
                Ok(_) => {
                    result.effect = ResourceFileEffect::Written;
                    entries.push(BoundEntry {
                        key: result.key.clone(),
                        fingerprint: write.fingerprint.clone(),
                    });
                }
                Err(error) => {
                    result.effect = file_failure(error);
                    failure = failed_file(&result.effect);
                    break;
                }
            }
        }
        let mut removed = Vec::new();
        if failure.is_none() {
            for (index, (key, expected)) in plan.deletes.iter().enumerate() {
                let result = &mut report.files[offset + plan.writes.len() + index];
                if let Err(error) = management::delete(&config, key, expected) {
                    result.effect = file_failure(error);
                    failure = failed_file(&result.effect);
                    break;
                }
                result.effect = ResourceFileEffect::Removed;
                removed.push(key.path.as_str());
            }
        }
        if failure.is_none() {
            prune_directories(&config, kind, &removed);
        } else {
            for entry in previous_entries {
                if !removed.contains(&entry.key.path.as_str())
                    && !entries.iter().any(|updated| updated.key == entry.key)
                {
                    entries.push(entry.clone());
                }
            }
        }
        let mut bindings = self.resource_bindings.clone();
        let mut emptied = Vec::new();
        for binding in &mut bindings {
            if binding.runtime_id == runtime_id && binding.template_id != template.id {
                let held = binding.entries.len();
                binding
                    .entries
                    .retain(|entry| !entries.iter().any(|mine| mine.key == entry.key));
                if held > 0 && binding.entries.is_empty() {
                    emptied.push(binding.template_id.clone());
                }
            }
        }
        bindings.retain(|binding| {
            !(binding.runtime_id == runtime_id && emptied.contains(&binding.template_id))
        });
        let per_turn = matches!(
            template.content.subagent_model(),
            Some(crate::SubagentModel::Velune(_))
        );
        match bindings
            .iter()
            .position(|item| item.runtime_id == runtime_id && item.template_id == template.id)
        {
            Some(index) if entries.is_empty() && !per_turn => {
                bindings.remove(index);
            }
            Some(index) => bindings[index].entries = entries,
            None if entries.is_empty() && !per_turn => {}
            None => bindings.push(ResourceBinding {
                runtime_id: runtime_id.to_owned(),
                template_id: template.id.clone(),
                entries,
            }),
        }
        self.finish_resource_binding(&mut report, bindings, failure);
        if let Some(bridge) = candidate
            && matches!(
                report.outcome,
                TemplateApplyOutcome::Create
                    | TemplateApplyOutcome::Update
                    | TemplateApplyOutcome::Unchanged
            )
        {
            self.collaboration.publish_mcp_bridge(runtime_id, bridge);
        }
        report
    }

    fn finish_resource_binding(
        &mut self,
        report: &mut TemplateApplyReport,
        bindings: Vec<ResourceBinding>,
        native_failure: Option<crate::Failure>,
    ) {
        let result = if bindings == self.resource_bindings {
            Ok(())
        } else {
            self.save_bindings(bindings)
        };
        let binding_failure = result
            .err()
            .map(|error| crate::conversation_stage_failure("resource_binding", error));
        report.binding = match &binding_failure {
            Some(failure) => ResourceBindingCommit::Failed {
                failure: failure.clone(),
            },
            None => ResourceBindingCommit::Committed,
        };
        if let Some(failure) = native_failure.or(binding_failure) {
            report.outcome = if has_file_effect(&report.files) {
                TemplateApplyOutcome::Partial { failure }
            } else {
                TemplateApplyOutcome::Failed {
                    reason: failure.into_details().message,
                }
            };
        }
    }

    fn resolve_binding(
        &mut self,
        runtime_id: &str,
        template: &ResourceTemplate,
        resolution: ResourceBindingResolution,
    ) -> Result<ResourceBindingReceipt, RuntimeError> {
        let index = self.binding_index(runtime_id, &template.id);
        let removal = matches!(
            resolution,
            ResourceBindingResolution::Remove | ResourceBindingResolution::Unmanage
        );
        if index.is_none() {
            self.resolve_runtime_address(runtime_id)
                .require_configured()?;
            if !removal {
                return Err(RuntimeError::invalid("此运行时没有启用该资源"));
            }
        }
        let mut saved_template = None;
        let mut synchronization = Vec::new();
        let target = match resolution {
            ResourceBindingResolution::Overwrite => self.apply_to_runtime(
                template,
                &TemplateApplyTarget {
                    runtime_id: runtime_id.to_owned(),
                    overwrite: true,
                },
            ),
            ResourceBindingResolution::TakeNative => {
                let imported = self.native_import(template, runtime_id)?;
                let updated = imported.imported.template;
                saved_template = Some(self.store_template(updated.clone())?);
                let target = self.apply_to_runtime_with_revisions(
                    &updated,
                    &TemplateApplyTarget {
                        runtime_id: runtime_id.to_owned(),
                        overwrite: true,
                    },
                    Some(&imported.revisions),
                );
                if matches!(
                    target.outcome,
                    TemplateApplyOutcome::Create
                        | TemplateApplyOutcome::Update
                        | TemplateApplyOutcome::Unchanged
                ) {
                    synchronization = self.sync_template(&updated, Vec::new());
                }
                target
            }
            ResourceBindingResolution::Unmanage | ResourceBindingResolution::Remove => {
                let mut report = report(runtime_id, TemplateApplyOutcome::Unchanged);
                if let Some(index) = index {
                    report.outcome = TemplateApplyOutcome::Update;
                    let mut bindings = self.resource_bindings.clone();
                    let mut failure = None;
                    if resolution == ResourceBindingResolution::Remove {
                        let config = self.management_config(runtime_id)?;
                        let kind = template.content.kind();
                        report.files = bindings[index]
                            .entries
                            .iter()
                            .map(|entry| ResourceFileResult {
                                key: entry.key.clone(),
                                effect: ResourceFileEffect::NotAttempted,
                            })
                            .collect();
                        for (entry, file) in bindings[index].entries.iter().zip(&mut report.files) {
                            let effect = match read_native(&config, &entry.key) {
                                Ok(Native::Absent) => Ok(ResourceFileEffect::AlreadySatisfied),
                                Ok(Native::Present {
                                    revision,
                                    fingerprint,
                                }) if fingerprint == entry.fingerprint => management::delete(
                                    &config,
                                    &entry.key,
                                    &ExpectedRevision::Match(revision),
                                )
                                .map(|()| ResourceFileEffect::Removed)
                                .map_err(file_failure),
                                Ok(Native::Present { .. }) => {
                                    let failure = crate::conversation_stage_failure(
                                        "resource_file",
                                        RuntimeError::from(crate::Failure::new(
                                            crate::FailureClass::Stale,
                                            "原生内容已改变，请先核对再移除",
                                        )),
                                    );
                                    Err(ResourceFileEffect::Rejected { failure })
                                }
                                Err(error) => Err(ResourceFileEffect::Unknown {
                                    failure: crate::conversation_stage_failure(
                                        "resource_file_read",
                                        error,
                                    ),
                                }),
                            };
                            match effect {
                                Ok(effect) => file.effect = effect,
                                Err(effect) => {
                                    failure = match &effect {
                                        ResourceFileEffect::Rejected { failure }
                                        | ResourceFileEffect::Unknown { failure } => {
                                            Some(failure.clone())
                                        }
                                        _ => unreachable!("failure effects only"),
                                    };
                                    file.effect = effect;
                                    break;
                                }
                            }
                        }
                        let removed: Vec<_> = report
                            .files
                            .iter()
                            .filter(|file| {
                                matches!(
                                    file.effect,
                                    ResourceFileEffect::Removed
                                        | ResourceFileEffect::AlreadySatisfied
                                )
                            })
                            .map(|file| file.key.path.as_str())
                            .collect();
                        if failure.is_none() {
                            prune_directories(&config, kind, &removed);
                        }
                        bindings[index]
                            .entries
                            .retain(|entry| !removed.contains(&entry.key.path.as_str()));
                        if bindings[index].entries.is_empty() {
                            bindings.remove(index);
                        }
                    } else {
                        bindings.remove(index);
                    }
                    self.finish_resource_binding(&mut report, bindings, failure);
                }
                report
            }
        };
        Ok(ResourceBindingReceipt {
            saved_template,
            target,
            synchronization,
        })
    }
}

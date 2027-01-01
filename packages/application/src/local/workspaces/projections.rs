use super::*;

impl CoreRuntime {
    pub(crate) fn prepare_workspace_work(
        &self,
        command: Command,
    ) -> Result<WorkspaceWork, Failure> {
        let work = match command {
            Command::ListAgentRuntimes => WorkspaceOperation::RuntimeSummaries(
                self.capture_agent_runtime_summaries(),
                self.environment_probe_generation.get(),
            ),
            Command::ReadAgentRuntime { runtime_id } => WorkspaceOperation::RuntimeView(
                self.capture_agent_runtime_view(&runtime_id)?,
                self.environment_probe_generation.get(),
            ),
            Command::AttachWorkspaceProjection {
                workspace_id,
                runtime_id,
                runtime_workspace_id,
                provision,
                branch,
                read_only,
            } => {
                let workspace = self.workspace_store()?.read(&workspace_id)?;
                let runtime = self.read_agent_runtime(&runtime_id)?;
                let owner = self.projection_owner(&runtime);
                let binding = match (runtime_workspace_id, provision) {
                    (Some(id), None) if !id.trim().is_empty() && !id.contains('\0') => {
                        AttachSource::Existing {
                            cached: self
                                .runtime_workspaces
                                .known(&runtime_id)
                                .find(|workspace| workspace.id == id)
                                .cloned(),
                            id,
                        }
                    }
                    (None, Some(request)) => {
                        if let WorkspaceProvisionRequest::Recover { recovery } = &request {
                            owner.check_recovery(
                                &workspace_id,
                                workspace.created_at_unix_ms,
                                &runtime_id,
                                recovery,
                            )?;
                        }
                        AttachSource::Provision(request)
                    }
                    _ => return Err(invalid("请选择一个已有运行环境工作区，或提供一份供应请求")),
                };
                WorkspaceOperation::Attach {
                    binding,
                    workspace_id,
                    created_at: workspace.created_at_unix_ms,
                    owner,
                    runtime,
                    branch: branch.map(required_text).transpose()?,
                    read_only,
                }
            }
            Command::DetachWorkspaceProjection {
                workspace_id,
                projection_id,
                remove_runtime_workspace,
                recovery,
            } => {
                validate_id(&projection_id)?;
                let store = self.workspace_store()?;
                let workspace = store.read(&workspace_id)?;
                let projection = workspace
                    .projections
                    .iter()
                    .find(|projection| projection.projection_id == projection_id)
                    .ok_or_else(|| invalid("工作区投影不存在"))?
                    .clone();
                let runtime = if remove_runtime_workspace {
                    let runtime = self
                        .read_agent_runtime(&projection.runtime_id)
                        .map_err(|_| reconnect_required())?;
                    let owner = self.projection_owner(&runtime);
                    if !store.owns(&projection, &owner) {
                        return Err(reconnect_required());
                    }
                    let other_binding = store.workspaces.values().any(|workspace| {
                        workspace.projections.iter().any(|other| {
                            other.projection_id != projection_id
                                && other.runtime_id == projection.runtime_id
                                && other.runtime_workspace_id == projection.runtime_workspace_id
                                && store.owns(other, &owner)
                        })
                    });
                    (!other_binding).then_some((runtime, owner))
                } else {
                    None
                };
                let bookmark = runtime.as_ref().is_some_and(|(runtime, _)| {
                    let (target, _) = runtime_catalog::environment_target(runtime.spec.clone());
                    uses_bookmarks(&target)
                });
                let basis = runtime
                    .as_ref()
                    .map(|(_, owner)| WorkspaceDetachmentRecovery {
                        basis: workspace_id_for_projection(
                            &format!("{workspace_id}:{}", workspace.created_at_unix_ms),
                            &projection.runtime_id,
                            &projection.projection_id,
                            owner,
                        ),
                        projection: projection.clone(),
                    });
                if recovery.is_some() && recovery != basis {
                    return Err(reconnect_required());
                }
                WorkspaceOperation::Detach {
                    workspace_id,
                    projection,
                    runtime,
                    bookmark,
                    basis,
                    verify_only: recovery.is_some(),
                }
            }
            Command::RunRuntimeCommand { request } => {
                let runtime = self
                    .read_agent_runtime(&request.runtime_id)
                    .map_err(|error| {
                        if request.workspace_id.is_some() {
                            reconnect_required()
                        } else {
                            error.into()
                        }
                    })?;
                validate_command(&request)?;
                let (cwd, roots) = match request.workspace_id.as_deref() {
                    Some(id) => {
                        let store = self.workspace_store()?;
                        let workspace = store.read(id)?;
                        let owner = self.projection_owner(&runtime);
                        let roots: Vec<_> = workspace
                            .projections
                            .iter()
                            .filter(|projection| {
                                projection.runtime_id == runtime.id
                                    && store.owns(projection, &owner)
                            })
                            .flat_map(|projection| &projection.roots)
                            .map(|root| root.runtime_path.clone())
                            .collect();
                        let first = roots.first().ok_or_else(|| {
                            if workspace.projections.iter().any(|projection| {
                                projection.runtime_id == runtime.id
                                    && !store.owns(projection, &owner)
                            }) {
                                reconnect_required()
                            } else {
                                invalid("目标运行环境没有可用的工作区投影根目录")
                            }
                        })?;
                        (
                            request
                                .runtime_path
                                .clone()
                                .unwrap_or_else(|| first.clone()),
                            Some(roots),
                        )
                    }
                    None => (
                        request.runtime_path.clone().ok_or_else(|| {
                            Failure::rejected_input("路径", "请指定运行环境工作目录")
                        })?,
                        None,
                    ),
                };
                WorkspaceOperation::Run {
                    runtime,
                    request,
                    cwd,
                    roots,
                }
            }
            Command::IdentifyAgentRuntime { runtime_id, change } => WorkspaceOperation::Identify {
                runtime: self.read_agent_runtime(&runtime_id)?,
                generation: self.environment_probe_generation.get(),
                change,
            },
            Command::ProbeAgentRuntime { runtime_id } => {
                WorkspaceOperation::Probe(self.prepare_environment_probe(&runtime_id, None)?)
            }
            Command::ProbeAgentRuntimeDraft { runtime } => {
                let id = runtime.id.clone();
                WorkspaceOperation::Probe(self.prepare_environment_probe(&id, Some(runtime))?)
            }
            Command::DiscoverRuntimes { probes } => {
                WorkspaceOperation::Discover(self.prepare_legacy_discovery(probes)?)
            }
            Command::ListRuntimeWorkspaces { runtime_id } => {
                let runtime = self.read_agent_runtime(&runtime_id)?;
                crate::local::runtime_environment::require_environment_enabled(&runtime)?;
                let (target, _) = self.deferred_environment_target(&runtime);
                WorkspaceOperation::RuntimeInventory {
                    runtime_id,
                    target,
                    generation: self.runtime_workspace_generation(),
                }
            }
            Command::CompleteAgentFiles {
                runtime_id,
                conversation_id,
                directory,
            } => {
                let runtime = self
                    .resolve_runtime_address(&runtime_id)
                    .require_configured()?
                    .instance();
                let (files, directory) = if let Some(directory) = directory {
                    let files = self.agent_files_for_runtime(runtime)?;
                    let files = files.native()?.clone();
                    let path = files.path(&directory, None)?;
                    (files, path)
                } else if let Some(conversation) = conversation_id {
                    self.resolve_working_directory(&runtime_id, &conversation, true)?
                } else {
                    return Ok(WorkspaceWork {
                        home: self.options.home_directory.clone(),
                        operation: WorkspaceOperation::NoAgentFiles,
                    });
                };
                WorkspaceOperation::CompleteFiles { files, directory }
            }
            ref command @ (Command::ReadWorkingBranch {
                ref runtime_id,
                ref conversation_id,
            }
            | Command::ReadWorkingChanges {
                ref runtime_id,
                ref conversation_id,
            }
            | Command::ReadFileDiff {
                ref runtime_id,
                ref conversation_id,
                ..
            }) => {
                let kind = match command {
                    Command::ReadWorkingBranch { .. } => GitReadKind::Branch,
                    Command::ReadWorkingChanges { .. } => GitReadKind::Changes,
                    Command::ReadFileDiff { path, context, .. } => {
                        GitReadKind::Diff(path.clone(), context.clone())
                    }
                    _ => unreachable!(),
                };
                let (files, directory) =
                    self.resolve_working_directory(runtime_id, conversation_id, true)?;
                let key = GitReadKey {
                    machine: files.identity(),
                    directory,
                    kind,
                };
                WorkspaceOperation::Git(GitRead { files, key })
            }
            _ => return Err(Failure::invalid("工作区后台命令不匹配")),
        };
        Ok(WorkspaceWork {
            home: self.options.home_directory.clone(),
            operation: work,
        })
    }

    pub(crate) fn finish_workspace_work(
        &mut self,
        outcome: WorkspaceOutcome,
    ) -> Result<(Response, bool), Failure> {
        match outcome {
            WorkspaceOutcome::RuntimeInventory {
                runtime_id,
                target,
                generation,
                inventory,
            } => {
                if self.runtime_workspace_generation() != generation {
                    return Err(Failure::new(
                        FailureClass::Stale,
                        "运行环境工作区已变化，请重新读取",
                    ));
                }
                let runtime = self.read_agent_runtime(&runtime_id)?;
                crate::local::runtime_environment::require_environment_enabled(&runtime)?;
                let (current, _) = self.deferred_environment_target(&runtime);
                if current.target_identity_key() != target.target_identity_key()
                    || current.workspace_capabilities() != target.workspace_capabilities()
                {
                    return Err(Failure::new(
                        FailureClass::Stale,
                        "运行环境已变化，请重新读取",
                    ));
                }
                if let Some(inventory) = inventory {
                    self.apply_workspace_inventory(&runtime_id, inventory);
                }
                Ok((
                    Response::RuntimeWorkspaceCatalog(
                        self.working_workspace_catalog(&runtime_id, &current),
                    ),
                    false,
                ))
            }
            WorkspaceOutcome::EnvironmentProbe(outcome) => {
                self.finish_environment_probe(&outcome)?;
                Ok((outcome.into_response(), false))
            }
            WorkspaceOutcome::Reply(response) => Ok((*response, false)),
            WorkspaceOutcome::RuntimeRead {
                generation,
                response,
            } => {
                if generation != self.environment_probe_generation.get() {
                    return Err(Failure::new(
                        FailureClass::Stale,
                        "运行环境已变化，请重新读取",
                    ));
                }
                Ok((*response, false))
            }
            WorkspaceOutcome::Attached {
                workspace_id,
                created_at,
                runtime,
                owner,
                workspace,
                branch,
                read_only,
            } => {
                let recovery = match &workspace {
                    AttachedWorkspace::Provisioned { target, workspace } => Some(owner.recovery(
                        &workspace_id,
                        created_at,
                        &runtime.id,
                        provisioned_workspace(target, workspace.clone()),
                    )),
                    _ => None,
                };
                let finish = (|| {
                    let current = self.current_projection_runtime(&runtime, &owner)?;
                    let mut next = self.workspace_store()?.clone();
                    let logical = next.read(&workspace_id)?;
                    if logical.created_at_unix_ms != created_at {
                        return Err(Failure::new(
                            FailureClass::Stale,
                            "逻辑工作区已变更，请重试",
                        ));
                    }
                    let workspace = match workspace {
                        AttachedWorkspace::Known(workspace) => workspace,
                        AttachedWorkspace::Inventory { id, inventory } => {
                            let workspace = inventory
                                .get(&id)
                                .cloned()
                                .expect("inventory contains selection");
                            self.runtime_workspaces
                                .replace_inventory(&current.id, inventory);
                            workspace
                        }
                        AttachedWorkspace::Provisioned { target, workspace } => {
                            let workspace = provisioned_workspace(&target, workspace);
                            self.record_provisioned_workspace(&current.id, &target, &workspace)?;
                            workspace
                        }
                    };
                    let existing = logical.projections.iter().position(|projection| {
                        projection.runtime_id == current.id
                            && projection.runtime_workspace_id == workspace.id
                    });
                    let projection_id = existing
                        .map(|index| &logical.projections[index])
                        .filter(|projection| next.owns(projection, &owner))
                        .map(|projection| projection.projection_id.clone())
                        .unwrap_or_else(|| {
                            workspace_id_for_projection(
                                &logical.id,
                                &current.id,
                                &workspace.id,
                                &owner,
                            )
                        });
                    let descriptor = describe(&current);
                    let projection = WorkspaceProjection {
                        projection_id,
                        runtime_id: current.id,
                        runtime_name: current.name,
                        runtime_kind: Some(current.spec.kind()),
                        runtime_available: true,
                        instance_lifecycle: descriptor.instance_lifecycle,
                        storage_capability: descriptor.storage_capability,
                        runtime_workspace_id: workspace.id,
                        roots: workspace.roots,
                        exchange_mode: workspace.exchange_mode,
                        branch,
                        read_only,
                    };
                    let logical = next.read_mut(&workspace_id)?;
                    let previous = if let Some(existing) = existing {
                        Some(std::mem::replace(
                            &mut logical.projections[existing],
                            projection.clone(),
                        ))
                    } else {
                        logical.projections.push(projection.clone());
                        None
                    };
                    logical.updated_at_unix_ms = unix_ms_now();
                    let mut workspace = logical.clone();
                    if let Some(previous) = previous {
                        next.projection_owners.remove(&previous.projection_id);
                    }
                    next.projection_owners
                        .insert(projection.projection_id.clone(), owner);
                    self.save_workspaces(next)?;
                    self.hydrate_workspace(&mut workspace, &self.list_agent_runtimes());
                    Ok((
                        Response::WorkspaceProjection(WorkspaceProjectionOutcome::Attached {
                            workspace,
                            projection,
                        }),
                        true,
                    ))
                })();
                match (finish, recovery) {
                    (Err(failure), Some(recovery)) => Ok((
                        Response::WorkspaceProjection(
                            WorkspaceProjectionOutcome::ProvisionedPending { recovery, failure },
                        ),
                        true,
                    )),
                    (finish, _) => finish,
                }
            }
            WorkspaceOutcome::Detached {
                workspace_id,
                projection,
                runtime,
                removal,
                basis,
            } => {
                let mut effect = match removal {
                    WorkspaceRemoval::Keep | WorkspaceRemoval::Bookmark { .. } => {
                        WorkspaceDetachmentEffect::KeptRuntimeWorkspace
                    }
                    WorkspaceRemoval::Driver => WorkspaceDetachmentEffect::NativeRemoved,
                    WorkspaceRemoval::AlreadyAbsent => WorkspaceDetachmentEffect::AlreadyAbsent,
                };
                let finish = (|| {
                    if let Some((runtime, owner)) = runtime {
                        self.current_projection_runtime(&runtime, &owner)?;
                    }
                    let mut next = self.workspace_store()?.clone();
                    let logical = next.read_mut(&workspace_id)?;
                    let index = logical
                        .projections
                        .iter()
                        .position(|entry| entry == &projection)
                        .ok_or_else(|| {
                            Failure::new(FailureClass::Stale, "工作区投影已变更，请重试")
                        })?;
                    match removal {
                        WorkspaceRemoval::Keep => {}
                        WorkspaceRemoval::Bookmark { verify_only } => {
                            if verify_only
                                && self.has_workspace_bookmark(
                                    &projection.runtime_id,
                                    &projection.runtime_workspace_id,
                                )
                            {
                                return Err(detachment_changed());
                            }
                            let removed = self.remove_workspace_bookmark(
                                &projection.runtime_id,
                                &projection.runtime_workspace_id,
                            )?;
                            effect = if removed {
                                WorkspaceDetachmentEffect::BookmarkRemoved
                            } else {
                                WorkspaceDetachmentEffect::AlreadyAbsent
                            };
                        }
                        WorkspaceRemoval::Driver | WorkspaceRemoval::AlreadyAbsent => self
                            .remove_workspace_inventory_entry(
                                &projection.runtime_id,
                                &projection.runtime_workspace_id,
                            ),
                    }
                    logical.projections.remove(index);
                    logical.updated_at_unix_ms = unix_ms_now();
                    let mut workspace = logical.clone();
                    next.projection_owners.remove(&projection.projection_id);
                    self.save_workspaces(next)?;
                    self.hydrate_workspace(&mut workspace, &self.list_agent_runtimes());
                    Ok(workspace)
                })();
                match finish {
                    Ok(workspace) => Ok((
                        Response::WorkspaceDetachment(WorkspaceDetachmentReceipt::Committed {
                            workspace,
                            effect,
                        }),
                        true,
                    )),
                    Err(failure) if effect != WorkspaceDetachmentEffect::KeptRuntimeWorkspace => {
                        let recovery = basis.expect("runtime detachment carries owner evidence");
                        Ok((
                            Response::WorkspaceDetachment(WorkspaceDetachmentReceipt::Pending {
                                recovery,
                                effect,
                                failure,
                            }),
                            true,
                        ))
                    }
                    Err(failure) => Err(failure),
                }
            }
        }
    }

    fn current_projection_runtime(
        &self,
        previous: &AgentRuntime,
        owner: &ProjectionOwner,
    ) -> Result<AgentRuntime, Failure> {
        let current = self
            .read_agent_runtime(&previous.id)
            .map_err(|_| reconnect_required())?;
        if self.projection_owner(&current) != *owner {
            return Err(reconnect_required());
        }
        Ok(current)
    }
}

impl ProjectionOwner {
    pub(in crate::local) fn recovery(
        &self,
        logical_id: &str,
        created_at: i64,
        runtime_id: &str,
        workspace: RuntimeWorkspace,
    ) -> WorkspaceRecovery {
        WorkspaceRecovery {
            basis: workspace_id_for_projection(
                &format!("{logical_id}:{created_at}"),
                runtime_id,
                &workspace.id,
                self,
            ),
            workspace,
        }
    }

    pub(in crate::local) fn check_recovery(
        &self,
        logical_id: &str,
        created_at: i64,
        runtime_id: &str,
        recovery: &WorkspaceRecovery,
    ) -> Result<(), Failure> {
        let expected = self.recovery(
            logical_id,
            created_at,
            runtime_id,
            recovery.workspace.clone(),
        );
        if recovery.basis != expected.basis {
            return Err(reconnect_required());
        }
        Ok(())
    }
}

fn workspace_id_for_projection(
    workspace: &str,
    runtime: &str,
    path: &str,
    owner: &ProjectionOwner,
) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    for id in [
        workspace,
        runtime,
        path,
        &owner.target,
        owner.generation.as_deref().unwrap_or_default(),
    ] {
        hash.update((id.len() as u64).to_be_bytes());
        hash.update(id);
    }
    format!("projection-{:x}", hash.finalize())
}

pub(super) fn detachment_changed() -> Failure {
    Failure::new(
        FailureClass::Stale,
        "运行环境工作区已重新出现，未清理原有投影",
    )
}

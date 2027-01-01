use super::*;
use crate::WorkingDirectoryProject;
use std::collections::{BTreeSet, HashMap};
use velune_application_api::RuntimeWorkspace;
use velune_application_api::{ProjectLocation, ProjectSite};

impl CoreRuntime {
    /// The library projects each execution target can start a conversation in.
    /// A directory project is offered where one of its roots lives on that
    /// target's filesystem; a native project where its space belongs to that
    /// runtime's account.
    pub(super) fn working_directory_projects(
        &self,
    ) -> HashMap<String, Vec<WorkingDirectoryProject>> {
        let library = self.project_library();
        let mut ordered: Vec<_> = library.projects.iter().collect();
        ordered.sort_by(|a, b| {
            b.last_used_unix_ms
                .cmp(&a.last_used_unix_ms)
                .then_with(|| a.name.cmp(&b.name))
        });
        let mut suggestions = HashMap::new();
        for runtime in self
            .runtime_instances
            .iter()
            .filter(|runtime| self.runtime_execution_enabled(runtime))
        {
            let Ok(execution) = self.resolve_runtime_execution(runtime) else {
                continue;
            };
            let mut choices: Vec<_> = if runtime.type_id == RuntimeKind::Cohub {
                let account = self.cohub_project_account(runtime, None);
                ordered
                    .iter()
                    .filter(|project| {
                        project.locations.iter().any(|location| {
                            matches!(location, ProjectLocation::Native { space }
                                if space.runtime_id == runtime.id
                                    && space.host_id == self.project_host_id()
                                    && Some(&space.account_id) == account.as_ref())
                        })
                    })
                    .map(|project| WorkingDirectoryProject {
                        project: project.id.clone(),
                        name: project.name.clone(),
                        can_select_project: true,
                        directories: Vec::new(),
                    })
                    .collect()
            } else {
                let site = ProjectSite {
                    host_id: self.project_host_id().to_owned(),
                    filesystem: execution.target.target_identity_key(),
                };
                ordered
                    .iter()
                    .filter_map(|project| {
                        let mut seen = BTreeSet::new();
                        let directories: Vec<_> = project
                            .locations
                            .iter()
                            .filter_map(|location| match location {
                                ProjectLocation::Directory {
                                    site: root_site,
                                    path,
                                    ..
                                } if *root_site == site => Some(path.clone()),
                                _ => None,
                            })
                            .filter(|path| seen.insert(path.clone()))
                            .collect();
                        (!directories.is_empty()).then(|| WorkingDirectoryProject {
                            project: project.id.clone(),
                            name: project.name.clone(),
                            can_select_project: false,
                            directories,
                        })
                    })
                    .collect()
            };
            if let Some(environment_id) = self
                .agent_harnesses
                .iter()
                .find(|harness| harness.id == runtime.id)
                .and_then(super::runtime_environment::bound_runtime_id)
            {
                merge_workspace_choices(
                    &mut choices,
                    self.runtime_workspaces.known(environment_id),
                );
            }
            suggestions.insert(runtime.id.clone(), choices);
        }
        for runtime in self.observed_cohub_runtimes() {
            let spaces: Vec<_> = ordered
                .iter()
                .filter(|project| {
                    project.locations.iter().any(|location| {
                        matches!(location, ProjectLocation::Native { space }
                            if space.runtime_id == runtime.instance.id
                                && runtime.spaces.iter().any(|(id, _)| *id == space.space_id))
                    })
                })
                .map(|project| WorkingDirectoryProject {
                    project: project.id.clone(),
                    name: project.name.clone(),
                    can_select_project: true,
                    directories: Vec::new(),
                })
                .collect();
            for harness in &runtime.harnesses {
                if let Some(agent) = velune_application_api::CohubAgent::new(
                    &runtime.instance.id,
                    harness,
                    &runtime.runtime_id,
                ) {
                    suggestions.insert(agent.id(), spaces.clone());
                }
            }
        }
        suggestions
    }
}

fn merge_workspace_choices<'a>(
    choices: &mut Vec<WorkingDirectoryProject>,
    workspaces: impl Iterator<Item = &'a RuntimeWorkspace>,
) {
    let mut mapped_roots = BTreeSet::new();
    let mut workspace_choices = Vec::new();
    for workspace in workspaces {
        let mut seen = BTreeSet::new();
        let directories: Vec<_> = workspace
            .roots
            .iter()
            .map(|root| &root.runtime_path)
            .filter(|path| seen.insert(*path))
            .cloned()
            .collect();
        if directories.is_empty() {
            continue;
        }
        mapped_roots.extend(seen);
        workspace_choices.push(WorkingDirectoryProject {
            project: workspace.id.clone(),
            name: workspace.name.clone(),
            can_select_project: false,
            directories,
        });
    }
    if workspace_choices.is_empty() {
        return;
    }

    choices.retain_mut(|project| {
        if project.can_select_project {
            return true;
        }
        project
            .directories
            .retain(|path| !mapped_roots.contains(path));
        !project.directories.is_empty()
    });

    let mut ids: BTreeSet<_> = choices
        .iter()
        .map(|choice| choice.project.clone())
        .collect();
    for mut workspace in workspace_choices {
        if !ids.insert(workspace.project.clone()) {
            let mut key = format!("runtime-workspace:{}", workspace.project);
            while !ids.insert(key.clone()) {
                key.insert_str(0, "runtime-workspace:");
            }
            workspace.project = key;
        }
        choices.push(workspace);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_application_api::{
        RuntimeWorkspaceRoot, WorkspaceExchangeMode, WorkspaceRemoveEffect,
    };

    #[test]
    fn runtime_workspace_retains_named_group_and_native_project_identity() {
        let workspace = RuntimeWorkspace {
            id: "/mapped/one".into(),
            name: "Cage checkout".into(),
            roots: ["/mapped/one", "/mapped/two", "/mapped/one"]
                .map(|path| RuntimeWorkspaceRoot {
                    runtime_path: path.into(),
                    host_path: Some(path.into()),
                    source_device_id: None,
                    read_only: false,
                })
                .to_vec(),
            exchange_mode: WorkspaceExchangeMode::HostMount,
            can_remove: true,
            remove_effect: WorkspaceRemoveEffect::UnbindKeepHostFiles,
            can_refresh: true,
        };
        let mut choices = vec![
            WorkingDirectoryProject {
                project: "only-overlapping-history".into(),
                name: "Old checkout".into(),
                can_select_project: false,
                directories: vec!["/mapped/one".into(), "/mapped/two".into()],
            },
            WorkingDirectoryProject {
                project: "partially-overlapping-history".into(),
                name: "Old folders".into(),
                can_select_project: false,
                directories: vec!["/mapped/two".into(), "/history/extra".into()],
            },
            WorkingDirectoryProject {
                project: workspace.id.clone(),
                name: "Native project".into(),
                can_select_project: true,
                directories: vec!["/mapped/one".into(), "/native/extra".into()],
            },
        ];

        merge_workspace_choices(&mut choices, std::iter::once(&workspace));

        let [history, native, mapped] = choices.as_slice() else {
            panic!("expected remaining history, native project and runtime workspace");
        };
        assert_eq!(history.directories, ["/history/extra"]);
        assert_eq!(native.project, workspace.id);
        assert!(native.can_select_project);
        assert_eq!(native.directories, ["/mapped/one", "/native/extra"]);
        assert_ne!(mapped.project, native.project);
        assert_eq!(mapped.name, workspace.name);
        assert!(!mapped.can_select_project);
        assert_eq!(mapped.directories, ["/mapped/one", "/mapped/two"]);
    }
}

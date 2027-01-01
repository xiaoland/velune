use super::{RuntimeError, new_project, set_project_override};
use crate::local::{CoreRuntime, RuntimeKind};
use std::{path::Path, time::Duration};
use velune_agent_runtime::probe::ProbeBudget;
use velune_application_api::{
    ConfirmedProjectLocation, DataTopic, NativeProjectLocation, ProjectClue, ProjectLaunchLocation,
    ProjectLibrary, ProjectLibraryEdit, ProjectLibraryOperation, ProjectLibraryResult,
    ProjectLocation, ProjectLocationInput, ProjectMembershipIndex, ProjectOverride, ProjectSite,
    UserProject, project_launch_location,
};

impl CoreRuntime {
    pub(crate) fn manage_project_library(
        &mut self,
        operation: ProjectLibraryOperation,
    ) -> Result<ProjectLibraryResult, RuntimeError> {
        use ProjectLibraryOperation as Operation;
        use ProjectLibraryResult as Reply;
        match operation {
            Operation::Read => Ok(Reply::Library {
                library: self.project_library().clone(),
                selected_project_id: None,
            }),
            Operation::ReadSuggestions => Ok(Reply::Suggestions {
                suggestions: self.loaded_project_suggestions(),
            }),
            Operation::Edit { revision, edit } => {
                if let ProjectLibraryEdit::AdoptSuggestion { clue, .. } = &edit
                    && let Some(project) = self
                        .projects
                        .snapshot()
                        .projects
                        .iter()
                        .find(|project| project.match_clues && project.clues.contains(clue))
                {
                    return Ok(Reply::Library {
                        library: self.project_library().clone(),
                        selected_project_id: Some(project.id.clone()),
                    });
                }
                let edit = self.resolve_suggested_locations(edit)?;
                let mut selected_project_id = None;
                let changed = self.projects.update(revision, |library| {
                    selected_project_id = apply_edit(library, edit)?;
                    Ok(())
                })?;
                if changed {
                    self.publish_data_change(DataTopic::ProjectLibrary);
                }
                Ok(Reply::Library {
                    library: self.project_library().clone(),
                    selected_project_id,
                })
            }
            Operation::ConfirmLocation { input } => self
                .confirm_project_location(input)
                .map(|location| Reply::ConfirmedLocation { location }),
            Operation::BrowseFolders {
                environment_id,
                path,
            } => self.browse_project_folders(&environment_id, path),
            Operation::ReadChanges => Ok(Reply::Changes {
                state: self.projects.export()?,
                changed: false,
            }),
            Operation::MergeChanges { state } => {
                let changed = self.projects.merge(&state)?;
                if changed {
                    self.publish_data_change(DataTopic::ProjectLibrary);
                }
                Ok(Reply::Changes {
                    state: self.projects.export()?,
                    changed,
                })
            }
            Operation::SetConversationOrder { group, ordered } => {
                if self.projects.set_conversation_order(group, ordered)? {
                    self.publish_data_change(DataTopic::ProjectLibrary);
                }
                Ok(Reply::Library {
                    library: self.project_library().clone(),
                    selected_project_id: None,
                })
            }
            Operation::MoveSessions {
                revision,
                sessions,
                selection,
            } => {
                self.change_project_membership(revision, sessions, selection)?;
                Ok(Reply::Library {
                    library: self.project_library().clone(),
                    selected_project_id: None,
                })
            }
            Operation::ResolveLocation {
                project_id,
                runtime_id,
                revision,
            } => self
                .resolve_project_launch(&project_id, &runtime_id, revision)
                .map(|location| Reply::LaunchLocation { location }),
        }
    }

    fn resolve_suggested_locations(
        &self,
        mut edit: ProjectLibraryEdit,
    ) -> Result<ProjectLibraryEdit, RuntimeError> {
        let ProjectLibraryEdit::AdoptSuggestion {
            clue, locations, ..
        } = &mut edit
        else {
            return Ok(edit);
        };
        if locations.is_empty() {
            let suggestion = self
                .loaded_project_suggestions()
                .into_iter()
                .find(|suggestion| &suggestion.clue == clue)
                .ok_or_else(|| RuntimeError::invalid("此项目建议已更新，请重新读取"))?;
            *locations = suggestion
                .locations
                .into_iter()
                .map(|observed| ConfirmedProjectLocation {
                    location: ProjectLocation::Directory {
                        site: observed.site,
                        canonical_path: observed.path.clone(),
                        path: observed.path,
                    },
                    clues: vec![clue.clone()],
                })
                .collect();
        }
        Ok(edit)
    }

    pub(in crate::local) fn project_library(&self) -> &ProjectLibrary {
        self.projects.snapshot()
    }

    pub(in crate::local) fn project_membership_index(&self) -> &ProjectMembershipIndex {
        self.projects.index()
    }

    pub(in crate::local) fn change_project_membership(
        &mut self,
        revision: u64,
        sessions: Vec<velune_application_api::ProjectSessionAddress>,
        selection: Option<ProjectOverride>,
    ) -> Result<(), RuntimeError> {
        if let Some(ProjectOverride::Assign { project_id }) = &selection
            && !self
                .project_library()
                .projects
                .iter()
                .any(|project| &project.id == project_id)
        {
            return Err(RuntimeError::invalid("此项目已不可用，请刷新后重试"));
        }
        let changed = self.projects.update(revision, |library| {
            for session in sessions {
                set_project_override(library, session, selection.clone());
            }
            Ok(())
        })?;
        if changed {
            self.publish_data_change(DataTopic::ProjectLibrary);
        }
        Ok(())
    }

    fn project_environment_target(
        &self,
        id: &str,
    ) -> Result<velune_agent_runtime::execution::ExecutionTarget, RuntimeError> {
        let environment = self
            .list_agent_runtimes()
            .into_iter()
            .find(|environment| environment.id == id)
            .ok_or_else(|| RuntimeError::not_found("运行环境", id))?;
        Ok(crate::runtime_catalog::environment_target(environment.spec).0)
    }

    fn browse_project_folders(
        &self,
        environment_id: &str,
        path: Option<String>,
    ) -> Result<ProjectLibraryResult, RuntimeError> {
        let target = self.project_environment_target(environment_id)?;
        let budget = ProbeBudget::new(Duration::from_secs(5));
        let path = match path {
            Some(path) => std::path::PathBuf::from(path),
            None => target
                .file_home(&budget)
                .map_err(|error| RuntimeError::context("无法读取运行环境的主目录", error))?,
        };
        let children = target
            .child_directories(&path, &budget)
            .map_err(|error| RuntimeError::context("无法读取文件夹", error))?;
        let path_text = |path: &Path| path.to_str().map(str::to_owned);
        let children = children
            .into_iter()
            .filter_map(|name| path_text(&target.join_path(&path, Path::new(&name))))
            .collect();
        Ok(ProjectLibraryResult::Folders {
            path: path_text(&path)
                .ok_or_else(|| RuntimeError::invalid("目录名称必须能以 UTF-8 表示"))?,
            parent: path.parent().and_then(path_text),
            children,
        })
    }

    fn confirm_project_location(
        &self,
        input: ProjectLocationInput,
    ) -> Result<ConfirmedProjectLocation, RuntimeError> {
        match input {
            ProjectLocationInput::Directory { runtime_id, path } => {
                let runtime = self
                    .resolve_runtime_address(&runtime_id)
                    .configured_instance()?;
                if !self.runtime_execution_enabled(runtime) || runtime.type_id == RuntimeKind::Cohub
                {
                    return Err(RuntimeError::invalid("此执行目标无法使用目录位置"));
                }
                let (target, _) = self.runtime_location(runtime)?;
                self.confirm_project_directory(target, path)
            }
            ProjectLocationInput::EnvironmentDirectory {
                environment_id,
                path,
            } => {
                let target = self.project_environment_target(&environment_id)?;
                self.confirm_project_directory(target, path)
            }
            ProjectLocationInput::CohubSpace {
                runtime_id,
                space_id,
            } => {
                let runtime = self
                    .resolve_runtime_address(&runtime_id)
                    .configured_instance()?;
                self.confirm_project_space(runtime, space_id)
            }
            ProjectLocationInput::EnvironmentSpace {
                environment_id,
                space_id,
            } => {
                let (instance, environment) =
                    velune_application_api::parse_cohub_environment_id(&environment_id)
                        .ok_or_else(|| {
                            RuntimeError::not_found("Cohub 运行环境", &environment_id)
                        })?;
                let runtime = self
                    .observed_cohub_runtimes()
                    .into_iter()
                    .find(|runtime| {
                        runtime.instance.id == instance
                            && runtime.runtime_id == environment
                            && runtime.spaces.iter().any(|(id, _)| id == &space_id)
                    })
                    .ok_or_else(|| RuntimeError::invalid("此 Space 不在所选运行环境中"))?;
                self.confirm_project_space(&runtime.instance, space_id)
            }
        }
    }

    fn confirm_project_directory(
        &self,
        target: velune_agent_runtime::execution::ExecutionTarget,
        path: String,
    ) -> Result<ConfirmedProjectLocation, RuntimeError> {
        let observed = target
            .observe_directory(Path::new(&path), &ProbeBudget::new(Duration::from_secs(5)))
            .map_err(|error| RuntimeError::context("无法确认执行目标上的目录", error))?;
        let canonical_path = observed
            .canonical_cwd
            .into_os_string()
            .into_string()
            .map_err(|_| RuntimeError::invalid("目录名称必须能以 UTF-8 表示"))?;
        let site = ProjectSite {
            host_id: self.project_host_id().into(),
            filesystem: target.target_identity_key(),
        };
        let mut clues = Vec::new();
        if let Some(key) = observed.repository_origin {
            clues.push(ProjectClue {
                adapter: "git-origin".into(),
                key,
                site: None,
            });
        }
        if let Some(checkout) = observed.checkout
            && let Ok(key) = checkout.common_dir.into_os_string().into_string()
        {
            clues.push(ProjectClue {
                adapter: "git-common-directory".into(),
                key,
                site: Some(site.clone()),
            });
        }
        Ok(ConfirmedProjectLocation {
            location: ProjectLocation::Directory {
                site,
                path,
                canonical_path,
            },
            clues,
        })
    }

    fn confirm_project_space(
        &self,
        runtime: &velune_application_api::RuntimeInstance,
        space_id: String,
    ) -> Result<ConfirmedProjectLocation, RuntimeError> {
        let account_id = (self.runtime_execution_enabled(runtime)
            && runtime.type_id == RuntimeKind::Cohub)
            .then(|| self.cohub_project_account(runtime, Some(&space_id)))
            .flatten()
            .ok_or_else(|| RuntimeError::invalid("此 Cohub 账号无法确认该 Space，请刷新后重试"))?;
        Ok(ConfirmedProjectLocation {
            location: ProjectLocation::Native {
                space: NativeProjectLocation {
                    host_id: self.project_host_id().into(),
                    account_id,
                    runtime_id: runtime.id.clone(),
                    space_id,
                },
            },
            clues: Vec::new(),
        })
    }

    pub(in crate::local) fn resolve_project_launch(
        &self,
        project_id: &str,
        runtime_id: &str,
        revision: u64,
    ) -> Result<ProjectLaunchLocation, RuntimeError> {
        let library = self.project_library();
        if library.revision != revision {
            return Err(RuntimeError::invalid(
                "项目资料库已更新，请重新确认发送位置",
            ));
        }
        let project = library
            .projects
            .iter()
            .find(|project| project.id == project_id)
            .ok_or_else(|| RuntimeError::invalid("项目已移除，请重新选择发送位置"))?;
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .configured_instance()?;
        if !self.runtime_execution_enabled(runtime) {
            return Err(RuntimeError::invalid("此执行目标已停用"));
        }
        let cohub = runtime.type_id == RuntimeKind::Cohub;
        let filesystem = if cohub {
            String::new()
        } else {
            self.runtime_location(runtime)?.0.target_identity_key()
        };
        let site = ProjectSite {
            host_id: self.project_host_id().to_owned(),
            filesystem,
        };
        let account = cohub
            .then(|| self.cohub_project_account(runtime, None))
            .flatten();
        let output = project_launch_location(project, &site, runtime_id, account.as_deref());
        let confirmed = match &output {
            ProjectLaunchLocation::Directory { path } => {
                self.confirm_project_location(ProjectLocationInput::Directory {
                    runtime_id: runtime_id.into(),
                    path: path.clone(),
                })?
            }
            ProjectLaunchLocation::NativeSpace { space_id } => {
                self.confirm_project_location(ProjectLocationInput::CohubSpace {
                    runtime_id: runtime_id.into(),
                    space_id: space_id.clone(),
                })?
            }
            ProjectLaunchLocation::MissingLocation => return Ok(output),
        };
        if !project.locations.contains(&confirmed.location) {
            return Err(RuntimeError::invalid(
                "项目在此执行目标上的位置已改变，请重新确认",
            ));
        }
        Ok(output)
    }
}

fn apply_edit(
    library: &mut ProjectLibrary,
    edit: ProjectLibraryEdit,
) -> Result<Option<String>, RuntimeError> {
    match edit {
        ProjectLibraryEdit::Create {
            name,
            location,
            match_clues,
        } => {
            let mut project = new_project(name.trim().to_owned())?;
            configure(&mut project, location.into_iter().collect(), match_clues);
            let id = project.id.clone();
            library.projects.push(project);
            Ok(Some(id))
        }
        ProjectLibraryEdit::AdoptSuggestion {
            name,
            clue,
            locations,
        } => {
            if locations.is_empty() || locations.iter().any(|entry| !entry.clues.contains(&clue)) {
                return Err(RuntimeError::invalid("请确认建议项目的工作位置"));
            }
            let mut project = new_project(name.trim().to_owned())?;
            configure(&mut project, locations, true);
            let id = project.id.clone();
            library.projects.push(project);
            Ok(Some(id))
        }
        ProjectLibraryEdit::Edit {
            project_id,
            name,
            locations,
            match_clues,
        } => {
            let project = library
                .projects
                .iter_mut()
                .find(|project| project.id == project_id)
                .ok_or_else(|| RuntimeError::invalid("项目已移除"))?;
            let name = name.trim();
            if name != project.name {
                project
                    .former_names
                    .push(std::mem::replace(&mut project.name, name.to_owned()));
            }
            configure(project, locations, match_clues);
            Ok(Some(project_id))
        }
        ProjectLibraryEdit::Delete { project_id } => {
            library.projects.retain(|project| project.id != project_id);
            library.overrides.retain(|entry| {
                !matches!(&entry.selection, ProjectOverride::Assign { project_id: id } if id == &project_id)
            });
            Ok(None)
        }
        ProjectLibraryEdit::Move { session, selection } => {
            set_project_override(library, session, selection);
            Ok(None)
        }
    }
}

fn configure(project: &mut UserProject, inputs: Vec<ConfirmedProjectLocation>, match_clues: bool) {
    project.clues = inputs
        .iter()
        .flat_map(|entry| entry.clues.iter().cloned())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    project.locations = inputs.into_iter().map(|entry| entry.location).collect();
    project.match_clues = match_clues;
}

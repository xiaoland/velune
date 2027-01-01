use super::{
    Path, ProjectStore, RuntimeError, UNBOUND_HOST, import_cross_device_projects,
    migrate_explicit_projects,
};
use crate::{
    config::{ConversationLink, ConversationOrganization, RuntimeInstance},
    local::{CoreRuntime, RuntimeKind, runtime_source::RuntimeSourceKey},
};
use velune_agent_runtime::execution::ExecutionTarget;
use velune_application_api::{
    NativeProjectLocation, ObservedProjectLocation, ProjectLocation, ProjectMembership,
    ProjectSessionAddress, ProjectSite,
};

pub(in crate::local) fn open_local_projects(
    home: &Path,
    organization: &ConversationOrganization,
    runtimes: &[RuntimeInstance],
    links: &[ConversationLink],
) -> Result<ProjectStore, RuntimeError> {
    ProjectStore::open(home, UNBOUND_HOST, || {
        let (mut library, mut imports) = migrate_explicit_projects(
            organization,
            |key| {
                if let Some((filesystem, path)) = crate::local::projects::scoped_folder_parts(key) {
                    if filesystem == "local" {
                        return canonical_local_root(&path);
                    }
                    return None;
                }
                canonical_local_root(key)
            },
            |id| legacy_session(id, runtimes, links),
        )?;
        import_cross_device_projects(home, &mut library, &mut imports, |peer, path| {
            if let Some(peer) = peer {
                return legacy_peer_root(peer, path);
            }
            canonical_local_root(path)
        })?;
        Ok((library, imports))
    })
}

pub(in crate::local) struct SessionLocationSource<'a> {
    source: &'a RuntimeSourceKey,
    target: &'a ExecutionTarget,
    namespace: String,
}

impl<'a> SessionLocationSource<'a> {
    pub(in crate::local) fn from_history(source: &'a RuntimeSourceKey) -> Option<Self> {
        use crate::local::runtime_source::Reader;
        let target = match source.reader() {
            Reader::Pi(config) => &config.execution,
            Reader::Native(config) => &config.execution,
            Reader::Acp(config) => &config.execution,
            Reader::Cohub(_) => return None,
        };
        Some(Self {
            source,
            target,
            namespace: target.target_identity_key(),
        })
    }
}

fn legacy_peer_root(peer: &str, path: &str) -> Option<ProjectLocation> {
    if !Path::new(path).is_absolute() {
        return None;
    }
    Some(ProjectLocation::Directory {
        site: ProjectSite {
            host_id: peer.into(),
            filesystem: "local".into(),
        },
        path: path.to_owned(),
        canonical_path: path.to_owned(),
    })
}

fn canonical_local_root(path: &str) -> Option<ProjectLocation> {
    if !Path::new(path).is_absolute() {
        return None;
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    if !canonical.is_dir() {
        return None;
    }
    Some(ProjectLocation::Directory {
        site: ProjectSite {
            host_id: UNBOUND_HOST.into(),
            filesystem: "local".into(),
        },
        path: path.to_owned(),
        canonical_path: canonical.to_str()?.to_owned(),
    })
}

fn legacy_session(
    id: &str,
    runtimes: &[RuntimeInstance],
    links: &[ConversationLink],
) -> Option<ProjectSessionAddress> {
    let runtime_id = if let Some(link) = links.iter().find(|link| link.id == id) {
        &link.segments.first()?.runtime_instance_id
    } else {
        let mut possible = runtimes.iter().filter(|runtime| {
            id.strip_prefix(runtime.id.as_str())
                .is_some_and(|suffix| suffix.starts_with(':'))
        });
        let runtime = possible.next()?;
        if possible.next().is_some() {
            return None;
        }
        &runtime.id
    };
    Some(ProjectSessionAddress {
        host_id: UNBOUND_HOST.into(),
        runtime_id: runtime_id.clone(),
        conversation_id: id.to_owned(),
    })
}

impl CoreRuntime {
    pub(super) fn loaded_project_suggestions(
        &self,
    ) -> Vec<velune_application_api::ProjectSuggestion> {
        use crate::local::browsing::EntryState;
        use std::collections::BTreeSet;
        use velune_application_api::{ProjectSuggestionObservation, project_suggestions};

        let archived: BTreeSet<_> = self
            .organization
            .conversations
            .iter()
            .filter(|marks| marks.archived_at_unix_ms.is_some())
            .map(|marks| marks.conversation_id.as_str())
            .collect();
        let observations = self.project_locations.borrow();
        let index = self.project_membership_index();
        let mut loaded = Vec::new();
        for runtime in self
            .runtime_instances
            .iter()
            .filter(|runtime| self.runtime_execution_enabled(runtime))
        {
            let Some(summaries) = self.cached_index_entries(runtime) else {
                continue;
            };
            for entry in summaries.iter() {
                let EntryState::Read(summary) = &entry.state else {
                    continue;
                };
                // A suggestion is a repository the user works in: only top-level
                // sessions that a person or an unknown client started count.
                if summary.parent_conversation_id.is_some()
                    || archived.contains(summary.id.as_str())
                    || matches!(
                        velune_conversation::ConversationOrigin::from_initiator(
                            self.conversation_initiator(summary)
                        ),
                        velune_conversation::ConversationOrigin::Agent
                            | velune_conversation::ConversationOrigin::Automation
                    )
                {
                    continue;
                }
                let address = self.project_address(&runtime.id, &summary.id);
                let Some(facts) = summary
                    .cwd
                    .as_deref()
                    .and_then(|cwd| observations.facts(&address, cwd))
                else {
                    continue;
                };
                if facts.checkout_root.is_some()
                    && index.resolve(&address, Some(facts)).project_id.is_none()
                {
                    loaded.push((
                        address,
                        facts,
                        summary.updated_at_unix_ms.or(summary.created_at_unix_ms),
                    ));
                }
            }
        }
        project_suggestions(
            crate::local::organization::unix_ms_now(),
            loaded
                .iter()
                .map(|(address, facts, activity)| ProjectSuggestionObservation {
                    session: address,
                    facts,
                    latest_activity_unix_ms: *activity,
                    assigned: false,
                    child: false,
                    archived: false,
                }),
        )
    }

    pub(in crate::local) fn session_project(
        &self,
        summary: &crate::conversation::ConversationSummary,
    ) -> (ProjectMembership, Option<ObservedProjectLocation>) {
        let address = self.project_address(&summary.runtime_id, &summary.id);
        let observations = self.project_locations.borrow();
        let observed = summary
            .cwd
            .as_deref()
            .and_then(|cwd| observations.facts(&address, cwd));
        let lexical = observed
            .is_none()
            .then(|| self.lexical_location(summary))
            .flatten();
        let directory = observed.or(lexical.as_ref());
        let native = self
            .native_project_location(&summary.runtime_id, &summary.id)
            .map(|space| ObservedProjectLocation {
                location: ProjectLocation::Native { space },
                clues: Vec::new(),
                checkout_root: None,
                worktree_label: None,
                branch: None,
            });
        let facts = native.as_ref().or(directory);
        let membership = self.project_membership_index().resolve(&address, facts);
        (membership, facts.cloned())
    }

    /// The working directory a Claude project folder name stands for. Claude names the
    /// folder after the directory with every non-alphanumeric character replaced by
    /// "-", so a library root whose encoding equals the folder name is that directory.
    /// Only an unambiguous match counts; the encoding is lossy.
    pub(in crate::local) fn cwd_from_encoded_folder(
        &self,
        runtime_id: &str,
        folder: &str,
    ) -> Option<String> {
        let runtime = self
            .runtime_instances
            .iter()
            .find(|runtime| runtime.id == runtime_id)?;
        let (target, _) = self.runtime_location(runtime).ok()?;
        let filesystem = target.target_identity_key();
        let encode = |path: &str| {
            path.chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect::<String>()
        };
        let library = self.project_library();
        let mut matches = library
            .projects
            .iter()
            .flat_map(|project| project.locations.iter())
            .filter_map(|location| match location {
                ProjectLocation::Directory { site, path, .. }
                    if site.filesystem == filesystem && encode(path) == folder =>
                {
                    Some(path.clone())
                }
                _ => None,
            });
        let first = matches.next()?;
        matches.all(|path| path == first).then_some(first)
    }

    /// Where the session's working directory is before any probe answers: the directory
    /// as written, on the runtime's filesystem. A deleted worktree under a project root
    /// stays in that project; clue matching waits for a real observation.
    fn lexical_location(
        &self,
        summary: &crate::conversation::ConversationSummary,
    ) -> Option<ObservedProjectLocation> {
        let cwd = summary
            .cwd
            .as_deref()
            .filter(|cwd| Path::new(cwd).is_absolute())?;
        let runtime = self
            .runtime_instances
            .iter()
            .find(|runtime| runtime.id == summary.runtime_id)?;
        let (target, _) = self.runtime_location(runtime).ok()?;
        Some(ObservedProjectLocation {
            location: ProjectLocation::Directory {
                site: ProjectSite {
                    host_id: self.project_host_id().to_owned(),
                    filesystem: target.target_identity_key(),
                },
                path: cwd.to_owned(),
                canonical_path: cwd.to_owned(),
            },
            clues: Vec::new(),
            checkout_root: None,
            worktree_label: None,
            branch: None,
        })
    }

    pub(in crate::local) fn bind_projects(&mut self, host_id: &str) -> Result<(), RuntimeError> {
        self.projects.bind(host_id)?;
        self.project_locations.get_mut().bind(host_id)?;
        self.project_host_id = Some(host_id.to_owned());
        Ok(())
    }

    pub(in crate::local) fn project_host_id(&self) -> &str {
        self.project_host_id
            .as_deref()
            .unwrap_or_else(|| self.projects.device_host_id())
    }

    pub(in crate::local) fn observe_session_location(
        &self,
        source: Option<&SessionLocationSource<'_>>,
        summary: &crate::conversation::ConversationSummary,
    ) {
        let Some(source) = source else {
            return;
        };
        let Some(cwd) = summary.cwd.as_deref() else {
            return;
        };
        self.project_locations.borrow_mut().observe(
            &mut self.worktree_origins.borrow_mut(),
            self.project_address(source.source.runtime_id(), &summary.id),
            source.source,
            source.target,
            &source.namespace,
            cwd,
        );
    }

    pub(in crate::local) fn project_address(
        &self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> ProjectSessionAddress {
        ProjectSessionAddress {
            host_id: self.project_host_id().to_owned(),
            runtime_id: runtime_id.to_owned(),
            conversation_id: conversation_id.to_owned(),
        }
    }

    pub(in crate::local) fn native_project_location(
        &self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Option<NativeProjectLocation> {
        let instance = self
            .runtime_instances
            .iter()
            .find(|runtime| runtime.id == runtime_id && self.runtime_execution_enabled(runtime))?;
        if instance.type_id != RuntimeKind::Cohub {
            return None;
        }
        let (account_id, space_id) = self.cohub_conversation_location(instance, conversation_id)?;
        Some(NativeProjectLocation {
            host_id: self.project_host_id().to_owned(),
            runtime_id: runtime_id.to_owned(),
            account_id,
            space_id,
        })
    }
}

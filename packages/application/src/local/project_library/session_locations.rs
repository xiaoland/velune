use super::{Path, ProjectObservations, RuntimeError};
use crate::local::{
    CoreRuntime,
    runtime_source::RuntimeSourceKey,
    worktree_origins::{ObservationProbe, OriginKey, WorktreeOrigins},
};
use std::collections::{BTreeMap, BTreeSet};
use velune_agent_runtime::execution::{DirectoryObservation, ExecutionTarget};
use velune_application_api::{
    ObservedProjectLocation, ProjectClue, ProjectLocation, ProjectSessionAddress, ProjectSite,
};

#[derive(Clone)]
struct Request {
    key: OriginKey,
    source: RuntimeSourceKey,
}

pub(in crate::local) struct SessionLocations {
    store: ProjectObservations,
    seen: BTreeMap<ProjectSessionAddress, Request>,
    pending: BTreeMap<OriginKey, BTreeSet<ProjectSessionAddress>>,
    collected: BTreeMap<ProjectSessionAddress, ObservedProjectLocation>,
    revision: u64,
}

impl SessionLocations {
    pub(in crate::local) fn open(home: &Path) -> Result<Self, RuntimeError> {
        Ok(Self {
            store: ProjectObservations::open(home)?,
            seen: Default::default(),
            pending: Default::default(),
            collected: Default::default(),
            revision: 0,
        })
    }

    pub(in crate::local) fn bind(&mut self, host_id: &str) -> Result<(), RuntimeError> {
        self.store.bind(host_id)?;
        self.seen.clear();
        self.pending.clear();
        self.collected.clear();
        self.revision += 1;
        Ok(())
    }

    /// Advances whenever a stored observation changes, so rows resolved from the
    /// earlier ones can be told apart.
    pub(in crate::local) fn revision(&self) -> u64 {
        self.revision
    }

    #[cfg(test)]
    pub(in crate::local) fn install_for_test(
        &mut self,
        observations: impl IntoIterator<Item = (ProjectSessionAddress, ObservedProjectLocation)>,
    ) {
        self.store.install(observations).unwrap();
        self.revision += 1;
    }

    pub(in crate::local) fn facts(
        &self,
        address: &ProjectSessionAddress,
        cwd: &str,
    ) -> Option<&ObservedProjectLocation> {
        self.store.get(address).filter(|facts| {
            matches!(&facts.location, ProjectLocation::Directory { path, .. } if path == cwd)
        })
    }

    pub(in crate::local) fn observe(
        &mut self,
        origins: &mut WorktreeOrigins,
        address: ProjectSessionAddress,
        source: &RuntimeSourceKey,
        target: &ExecutionTarget,
        namespace: &str,
        cwd: &str,
    ) {
        if !Path::new(cwd).is_absolute() || self.facts(&address, cwd).is_some() {
            return;
        }
        let key = OriginKey {
            namespace: namespace.to_owned(),
            folder: cwd.to_owned(),
        };
        if self
            .seen
            .get(&address)
            .is_some_and(|previous| previous.key == key && previous.source == *source)
        {
            return;
        }
        self.seen.insert(
            address.clone(),
            Request {
                key: key.clone(),
                source: source.clone(),
            },
        );
        self.collected.remove(&address);
        origins.targets([(key.namespace.clone(), target.clone())]);
        match origins.observation(&key) {
            ObservationProbe::Ready(Some(value)) => {
                if let Some(facts) = observed_facts(&address, &key, value) {
                    self.collected.insert(address, facts);
                }
            }
            ObservationProbe::Ready(None) => {
                self.seen.remove(&address);
            }
            ObservationProbe::Pending => {
                self.pending.entry(key).or_default().insert(address);
            }
        }
    }

    pub(in crate::local) fn publish(
        &mut self,
        core: &CoreRuntime,
        completed: Vec<(OriginKey, Option<DirectoryObservation>)>,
    ) -> Result<Vec<ProjectSessionAddress>, RuntimeError> {
        for (key, completed) in completed {
            let Some(sessions) = self.pending.remove(&key) else {
                continue;
            };
            for address in sessions {
                if !self
                    .seen
                    .get(&address)
                    .is_some_and(|request| request.key == key && request.source.is_current(core))
                {
                    continue;
                }
                if let Some(facts) = completed
                    .clone()
                    .and_then(|value| observed_facts(&address, &key, value))
                {
                    self.collected.insert(address, facts);
                } else {
                    self.seen.remove(&address);
                }
            }
        }
        self.collected.retain(|address, _| {
            self.seen
                .get(address)
                .is_some_and(|request| request.source.is_current(core))
        });
        let changed = self.store.install(
            self.collected
                .iter()
                .map(|(address, facts)| (address.clone(), facts.clone())),
        )?;
        self.collected.clear();
        if !changed.is_empty() {
            self.revision += 1;
        }
        Ok(changed)
    }
}

fn observed_facts(
    address: &ProjectSessionAddress,
    key: &OriginKey,
    value: DirectoryObservation,
) -> Option<ObservedProjectLocation> {
    let mut clues = Vec::new();
    let site = ProjectSite {
        host_id: address.host_id.clone(),
        filesystem: key.namespace.clone(),
    };
    if let Some(origin) = value.repository_origin {
        clues.push(ProjectClue {
            adapter: "git-origin".into(),
            key: origin,
            site: None,
        });
    }
    if let Some(checkout) = &value.checkout
        && let Some(common) = checkout.common_dir.to_str()
    {
        clues.push(ProjectClue {
            adapter: "git-common-directory".into(),
            key: common.to_owned(),
            site: Some(site.clone()),
        });
    }
    Some(ObservedProjectLocation {
        location: ProjectLocation::Directory {
            site,
            path: key.folder.clone(),
            canonical_path: value.canonical_cwd.to_str()?.to_owned(),
        },
        clues,
        checkout_root: value
            .checkout
            .as_ref()
            .and_then(|checkout| checkout.root.to_str().map(str::to_owned)),
        worktree_label: value.checkout.as_ref().and_then(|checkout| {
            (checkout.main_root.as_ref() != Some(&checkout.root))
                .then(|| checkout.root.file_name()?.to_str().map(str::to_owned))
                .flatten()
        }),
        branch: value.checkout.and_then(|checkout| checkout.branch),
    })
}

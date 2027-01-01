use super::*;
use crate::local::{
    cohub_writes::{CohubSummaryRead, CohubWrite, CohubWriteResult},
    runtime_source::RuntimeSourceKey,
};

pub(crate) struct CohubArchiveLookups {
    sources: BTreeMap<String, ListedSource>,
    reads: Vec<CohubSummaryRead>,
    origins: BTreeMap<String, RuntimeSourceKey>,
}

impl CohubArchiveLookups {
    pub(crate) fn load(self) -> Result<CohubArchiveSources, RuntimeError> {
        let mut loaded = self.sources;
        let mut origins = self.origins;
        for read in self.reads {
            let (source, summary, archived_natively) = read.load()?;
            loaded.insert(
                summary.id.clone(),
                ListedSource {
                    summary: summary.into(),
                    archived_natively,
                    provisional: false,
                },
            );
            origins.insert(source.runtime_id().to_owned(), source);
        }
        Ok(CohubArchiveSources { loaded, origins })
    }
}

pub(crate) struct CohubArchiveSources {
    loaded: BTreeMap<String, ListedSource>,
    origins: BTreeMap<String, RuntimeSourceKey>,
}

pub(crate) struct PendingOrganization {
    batch: OrganizationBatch,
    origins: BTreeMap<String, RuntimeSourceKey>,
    index: usize,
    listing_error: Option<RuntimeError>,
    other_native_archive: bool,
}

pub(crate) enum OrganizationStep {
    Pin(Box<PendingOrganization>, Box<PinWrite>),
    Write(Box<PendingOrganization>, Box<CohubWrite>),
    Complete(OrganizationReceipt),
}

impl CoreRuntime {
    pub(crate) fn prepare_cohub_archive_lookups(
        &self,
        references: &[ConversationReference],
    ) -> Result<CohubArchiveLookups, RuntimeError> {
        let sources = self.cached_sources_with_archives(&self.archived_listing.borrow());
        let mut captured = BTreeMap::new();
        let mut reads = Vec::new();
        let mut origins = BTreeMap::new();
        for reference in references {
            let address = self
                .conversation_source_address(&reference.runtime_id, &reference.conversation_id)?;
            let runtime = self
                .resolve_runtime_address(&address.source_runtime_id)
                .configured_instance()?;
            let id = &reference.conversation_id;
            if runtime.type_id != RuntimeKind::Cohub {
                continue;
            }
            let listed = self.listed_sources();
            let source = listed
                .get(id)
                .or_else(|| sources.iter().find(|source| source.summary.id == *id))
                .filter(|source| !source.provisional && source.summary.runtime_id == runtime.id);
            if let Some(source) = source {
                captured.insert(id.clone(), source.clone());
                if !origins.contains_key(&runtime.id) {
                    origins.insert(runtime.id.clone(), self.capture_cohub_source(runtime)?);
                }
            } else {
                reads.push(self.prepare_cohub_summary(runtime, id)?);
            }
        }
        Ok(CohubArchiveLookups {
            sources: captured,
            reads,
            origins,
        })
    }

    pub(crate) fn begin_organization_batch(
        &mut self,
        references: &[ConversationReference],
        change: &ConversationOrganizationChange,
        sources: Option<CohubArchiveSources>,
    ) -> Result<OrganizationStep, RuntimeError> {
        if references.is_empty() {
            return Err(RuntimeError::invalid("没有选择会话"));
        }
        let supplied = sources.as_ref().map(|sources| &sources.loaded);
        let origins = sources.as_ref().map(|sources| &sources.origins);
        for source in origins.into_iter().flat_map(|origins| origins.values()) {
            if !source.is_current(self) {
                return Err(RuntimeError::invalid("Cohub 账号来源已改变，请刷新后重试"));
            }
        }
        let targets = self.organization_targets(references, change, supplied)?;
        let batch = self.plan_organization(references, &targets, change)?;
        Ok(self.advance_organization_batch(PendingOrganization {
            batch,
            origins: sources.map(|sources| sources.origins).unwrap_or_default(),
            index: 0,
            listing_error: None,
            other_native_archive: false,
        }))
    }

    pub(crate) fn resume_cohub_archive_batch(
        &mut self,
        mut pending: PendingOrganization,
        result: Result<CohubWriteResult, RuntimeError>,
    ) -> OrganizationStep {
        let result = result
            .and_then(|result| self.finish_cohub_archive(result))
            .map(|confirmed| {
                if let Err(error) = confirmed {
                    pending.listing_error.get_or_insert(error);
                }
                OrganizationEvidence::NativeApplied
            });
        let index = pending.index;
        if self.record_organization_effect(&mut pending.batch, index, Some(result)) {
            pending.index += 1;
            self.advance_organization_batch(pending)
        } else {
            self.complete_organization_batch(pending, false)
        }
    }

    pub(crate) fn resume_pin_batch(
        &mut self,
        mut pending: PendingOrganization,
        result: Result<OrganizationEvidence, RuntimeError>,
    ) -> OrganizationStep {
        let index = pending.index;
        let Some(OrganizationNativeWrite::Pin(write)) = &pending.batch.plans[index].native else {
            unreachable!()
        };
        let result = result.and_then(|evidence| self.finish_pin(write, evidence));
        if self.record_organization_effect(&mut pending.batch, index, Some(result)) {
            pending.index += 1;
            self.advance_organization_batch(pending)
        } else {
            self.complete_organization_batch(pending, false)
        }
    }

    fn advance_organization_batch(&mut self, mut pending: PendingOrganization) -> OrganizationStep {
        while let Some(plan) = pending.batch.plans.get(pending.index) {
            let summary = &plan.source.summary;
            if pending
                .origins
                .get(&summary.runtime_id)
                .is_some_and(|source| !source.is_current(self))
            {
                let error = RuntimeError::invalid("Cohub 账号来源已改变，请刷新后重试");
                self.record_organization_effect(
                    &mut pending.batch,
                    pending.index,
                    Some(Err(error)),
                );
                return self.complete_organization_batch(pending, false);
            }
            let applied = match plan.native.as_ref() {
                Some(OrganizationNativeWrite::Pin(write)) => {
                    if write.source.is_current(self) {
                        let write = write.clone();
                        return OrganizationStep::Pin(Box::new(pending), write);
                    }
                    Some(Err(RuntimeError::invalid(
                        "置顶期间运行时已切换，请刷新后重试",
                    )))
                }
                Some(OrganizationNativeWrite::Archive { archiving }) => {
                    match self
                        .resolve_runtime_address(&summary.runtime_id)
                        .configured_instance()
                    {
                        Ok(runtime) if runtime.type_id == RuntimeKind::Cohub => {
                            match self.prepare_cohub_archive(runtime, &summary.id, *archiving) {
                                Ok(work) => {
                                    return OrganizationStep::Write(
                                        Box::new(pending),
                                        Box::new(work),
                                    );
                                }
                                Err(error) => Some(Err(error)),
                            }
                        }
                        Err(error) => Some(Err(error)),
                        Ok(_) => {
                            pending.other_native_archive = true;
                            plan.native
                                .as_ref()
                                .map(|native| self.apply_organization_native(summary, native))
                        }
                    }
                }
                native => native.map(|native| self.apply_organization_native(summary, native)),
            };
            if !self.record_organization_effect(&mut pending.batch, pending.index, applied) {
                return self.complete_organization_batch(pending, false);
            }
            pending.index += 1;
        }
        self.complete_organization_batch(pending, true)
    }

    fn complete_organization_batch(
        &mut self,
        pending: PendingOrganization,
        commit: bool,
    ) -> OrganizationStep {
        let runtime_ids: BTreeSet<_> = pending
            .batch
            .plans
            .iter()
            .map(|plan| plan.source.summary.runtime_id.clone())
            .collect();
        let changing_archive = pending.batch.changing_archive;
        let items = if commit {
            self.commit_organization_batch(pending.batch, true)
        } else {
            pending.batch.items
        };
        let listing = match pending.listing_error {
            Some(error) => conversation_listing(
                Err::<crate::ConfigurationSnapshot, _>(error),
                runtime_ids.iter().map(String::as_str),
            ),
            None if pending.other_native_archive => {
                velune_application_api::ConversationListing::NotAttempted
            }
            None => conversation_listing(
                Ok(if changing_archive {
                    self.list_refreshed()
                } else {
                    self.cached_list()
                }),
                runtime_ids.iter().map(String::as_str),
            ),
        };
        OrganizationStep::Complete(OrganizationReceipt { items, listing })
    }
}

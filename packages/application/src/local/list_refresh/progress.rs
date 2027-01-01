use super::LoadedListWindow;
use crate::HistoryFailure;
use std::collections::{BTreeMap, BTreeSet};
use velune_application_api::HistoryReadStage;

type SummaryDemand = BTreeMap<(String, HistoryReadStage), BTreeSet<String>>;
type IndexOutcome = BTreeMap<(String, bool), Option<HistoryFailure>>;

#[derive(Default)]
pub(crate) struct ListReadDemand {
    summaries: SummaryDemand,
    scans: BTreeSet<(String, bool)>,
}

impl ListReadDemand {
    pub fn includes(&self, issue: &HistoryFailure) -> bool {
        match &issue.conversation_id {
            Some(id) => self
                .summaries
                .get(&(issue.runtime_id.clone(), issue.stage))
                .is_some_and(|ids| ids.contains(id)),
            None => self.scans.contains(&(
                issue.runtime_id.clone(),
                issue.stage == HistoryReadStage::Archive,
            )),
        }
    }
}

/// The outcomes of one refresh, including reads shared by multiple windows.
#[derive(Default)]
pub(crate) struct WindowProgress {
    pub round: u8,
    demands: BTreeMap<usize, SummaryDemand>,
    failed: BTreeMap<HistoryReadStage, BTreeSet<String>>,
    summaries: Vec<HistoryFailure>,
    pub index: IndexOutcome,
}

impl WindowProgress {
    pub fn plan(&mut self, waiter: usize, runtime: &str, stage: HistoryReadStage, ids: &[String]) {
        self.demands
            .entry(waiter)
            .or_default()
            .entry((runtime.to_owned(), stage))
            .or_default()
            .extend(ids.iter().cloned());
    }

    pub fn skip_failed(&self, stage: HistoryReadStage, ids: &mut Vec<String>) {
        if let Some(failed) = self.failed.get(&stage) {
            ids.retain(|id| !failed.contains(id));
        }
    }

    pub fn observe(&mut self, window: &LoadedListWindow) {
        self.record(
            window
                .0
                .iter()
                .flat_map(|read| read.diagnostics.iter().cloned()),
        );
    }

    pub(super) fn record(&mut self, issues: impl IntoIterator<Item = HistoryFailure>) {
        for issue in issues {
            if let Some(id) = &issue.conversation_id {
                self.failed
                    .entry(issue.stage)
                    .or_default()
                    .insert(id.clone());
            }
            self.summaries.push(issue);
        }
    }

    pub fn outcome(
        &mut self,
        waiter: usize,
        requested: &BTreeSet<(String, bool)>,
    ) -> (ListReadDemand, Vec<HistoryFailure>) {
        let demand = ListReadDemand {
            summaries: self.demands.remove(&waiter).unwrap_or_default(),
            scans: self
                .index
                .keys()
                .filter(|scan| requested.contains(*scan))
                .cloned()
                .collect(),
        };
        let failures = self
            .index
            .values()
            .flatten()
            .chain(&self.summaries)
            .filter(|issue| demand.includes(issue))
            .cloned()
            .collect();
        (demand, failures)
    }
}

use super::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Only metadata from a complete newline-terminated Claude prefix. The bridge
/// verifies its file, boundary and branch before continuing at this offset.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppendCursor {
    device: String,
    inode: String,
    size: u64,
    boundary: String,
    leaf: String,
    custom: bool,
    record_count: u64,
}

#[derive(Serialize, Deserialize)]
pub struct SummarySeed {
    pub summary: ConversationSummary,
    pub cursor: AppendCursor,
}

#[derive(Deserialize, Default)]
pub struct SummaryObservation {
    pub revision: Option<String>,
    pub cursor: Option<AppendCursor>,
    #[serde(default)]
    resumed: bool,
}

pub struct SummaryPage {
    pub summaries: Vec<ConversationSummary>,
    pub observations: HashMap<String, SummaryObservation>,
}

pub fn summaries(
    config: &HistoryConfig,
    runtime_id: &str,
    native_ids: &[String],
) -> Result<Vec<ConversationSummary>, HistoryError> {
    Ok(summary_page(
        config,
        runtime_id,
        native_ids,
        &HashMap::new(),
        &HashMap::new(),
    )?
    .summaries)
}

pub fn summary_page(
    config: &HistoryConfig,
    runtime_id: &str,
    native_ids: &[String],
    seeds: &HashMap<String, SummarySeed>,
    paths: &HashMap<String, PathBuf>,
) -> Result<SummaryPage, HistoryError> {
    let bytes = Request::Summaries {
        native_ids,
        seeds,
        paths,
    }
    .run(config, runtime_id)?;
    let List {
        sessions,
        observations,
        ..
    } = decode_list(&bytes, "summaries")?;
    let summaries = sessions
        .into_iter()
        .map(|row| {
            let previous = observations
                .get(&row.native_id)
                .filter(|item| item.resumed)
                .and_then(|_| seeds.get(&row.native_id));
            let mut summary = row.for_runtime(runtime_id);
            if let Some(previous) = previous {
                summary.initiator = previous.summary.initiator.or(summary.initiator);
            }
            summary
        })
        .collect();
    Ok(SummaryPage {
        summaries,
        observations,
    })
}

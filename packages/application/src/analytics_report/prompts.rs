//! Logical calls are distinct from the attempt ledger and from native
//! turn-end samples. Match Magpie's context tab (3e5d6c0) on this population.
mod breakdown;
mod score;
use super::{gateway::cache_read_tokens, sum};
use crate::{
    Error,
    analytics::{AnalyticsRow, TurnRow},
};
pub(super) use breakdown::breakdown;
use std::collections::{BTreeMap, BTreeSet};
use velune_application_api::{
    HarnessPrompts, PromptBreakdown, PromptPart, PromptPoint, PromptSession,
};

#[derive(Default)]
pub(super) struct Calls<'a> {
    final_attempts: BTreeMap<&'a str, Call<'a>>,
}

struct Call<'a> {
    row: &'a AnalyticsRow,
    session: Option<&'a str>,
    turn: Option<&'a TurnRow>,
}

impl<'a> Calls<'a> {
    pub(super) fn add(
        &mut self,
        row: &'a AnalyticsRow,
        session: Option<&'a str>,
        turn: Option<&'a TurnRow>,
    ) {
        let id = row.root_request_id.as_str();
        if self
            .final_attempts
            .get(id)
            .is_none_or(|old| old.row.attempt_index <= row.attempt_index)
        {
            self.final_attempts.insert(
                id,
                Call {
                    row,
                    session: session.filter(|_| row.correlation_gap.is_none()),
                    turn,
                },
            );
        }
    }

    pub(super) fn finish(self) -> Result<Option<HarnessPrompts>, Error> {
        let mut report = HarnessPrompts {
            calls: self.final_attempts.len() as u64,
            ..Default::default()
        };
        let mut samples = Vec::new();
        let mut tooled = BTreeSet::new();
        for call in self.final_attempts.into_values() {
            let row = call.row;
            match row.outcome.as_str() {
                "failed" | "rejected" => {
                    report.errors += 1;
                    continue;
                }
                "cancelled" => continue,
                _ => {}
            }
            if call
                .turn
                .is_some_and(|t| !matches!(t.execution_kind.as_str(), "userTurn" | "chat"))
            {
                continue;
            }
            let window = call
                .turn
                .and_then(|t| t.harness_context_window)
                .filter(|v| *v > 0);
            let prompt = match breakdown(row, window)? {
                Some((_, true)) => continue,
                Some((prompt, false)) => prompt,
                // Before v4, token totals can support a trajectory, but
                // payload byte counts cannot stand in for a baseline.
                None => {
                    let Some(tokens) = row.input_tokens.filter(|v| *v > 0) else {
                        continue;
                    };
                    PromptBreakdown {
                        tokens,
                        counted: true,
                        window: window.unwrap_or(breakdown::DEFAULT_WINDOW),
                        assumed_window: window.is_none(),
                        parts: vec![],
                    }
                }
            };
            let tools = prompt
                .parts
                .iter()
                .any(|p| p.kind == "tools" && p.tokens > 0);
            if tools && let Some(session) = call.session {
                tooled.insert(session);
            }
            samples.push((call, prompt, tools));
        }
        samples.sort_unstable_by_key(|(c, _, _)| (c.row.started_at_ms, &c.row.request_id));
        let mut values = Vec::new();
        let mut bases = Vec::new();
        let mut mcps = Vec::new();
        let mut growths = Vec::new();
        let mut sessions = BTreeMap::<&str, PromptSession>::new();
        let mut models = BTreeMap::new();
        let (mut cached, mut counted) = (0u128, 0u128);
        for (call, prompt, tools) in samples {
            // Within tool-using sessions, untooled side calls (title,
            // classifier, quota) must not create false compactions.
            if !tools
                && !prompt.parts.is_empty()
                && call.session.is_some_and(|id| tooled.contains(id))
            {
                continue;
            }
            let row = call.row;
            let n = prompt.tokens;
            values.push(n);
            report.requests += 1;
            report.window = report.window.max(prompt.window);
            report.assumed_windows += u64::from(prompt.assumed_window);
            report.measured += u64::from(prompt.counted);
            report.latest_ms = row.started_at_ms;
            report.latest_id.clone_from(&row.request_id);
            if !row.provider_model_id.is_empty() {
                *models.entry(row.provider_model_id.as_str()).or_insert(0u64) += 1;
            }
            if !prompt.parts.is_empty() {
                report.split_samples += 1;
                let mut base = 0;
                let mut mcp = 0;
                for part in prompt.parts {
                    if matches!(part.kind.as_str(), "system" | "tools" | "skills" | "memory") {
                        base += part.tokens;
                    }
                    if part.kind == "tools" {
                        mcp = part
                            .items
                            .iter()
                            .find(|p| p.kind == "Mcp")
                            .map_or(0, |p| p.tokens);
                    }
                    if let Some(total) = report.parts.iter_mut().find(|p| p.kind == part.kind) {
                        total.tokens = sum(total.tokens, part.tokens)?;
                    } else {
                        report.parts.push(PromptPart {
                            kind: part.kind,
                            tokens: part.tokens,
                            items: vec![],
                        });
                    }
                }
                bases.push(base);
                mcps.push(mcp);
            }
            let read = cache_read_tokens(row)
                .filter(|_| prompt.counted)
                .map(|value| value.min(n));
            if let Some(hit) = read {
                report.cache_samples += 1;
                cached += u128::from(hit);
                counted += u128::from(n);
            }
            let Some(id) = call.session else {
                continue;
            };
            let session = sessions.entry(id).or_insert_with(|| PromptSession {
                conversation_id: id.into(),
                ..Default::default()
            });
            let mut compact = false;
            if let Some(prev) = session.points.last() {
                compact = prev.tokens >= 20_000 && u128::from(n) < u128::from(prev.tokens) * 6 / 10;
                if compact {
                    report.compacts += 1;
                    session.compacts += 1;
                } else if n > prev.tokens {
                    growths.push(n - prev.tokens);
                }
            }
            session.requests += 1;
            session.peak = session.peak.max(n);
            session.window = session.window.max(prompt.window);
            session.points.push(PromptPoint {
                request_id: row.request_id.clone(),
                time_ms: row.started_at_ms,
                model: row.provider_model_id.clone(),
                tokens: n,
                counted: prompt.counted,
                window: prompt.window,
                assumed_window: prompt.assumed_window,
                cache_read: read,
                compact,
            });
        }
        if values.is_empty() {
            return Ok(None);
        }
        // Magpie uses the upper middle and index floor(N * .9), not
        // nearest rank. Keep Velune's original distribution separately.
        values.sort_unstable();
        report.typical = values[values.len() / 2];
        report.p90 = values[values.len() * 9 / 10];
        report.baseline = median(bases);
        report.mcp = median(mcps);
        report.growth_samples = growths.len() as u64;
        report.growth = median(growths);
        report.cache_ratio = (counted > 0).then(|| cached as f64 / counted as f64);
        let mut models = models.into_iter().collect::<Vec<_>>();
        models.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        report.models = models
            .into_iter()
            .take(3)
            .map(|(name, _)| name.into())
            .collect();
        report.sessions = sessions.len() as u64;
        report.peak_fill = sessions
            .values()
            .filter(|s| s.requests > 1)
            .map(|s| s.peak as f64 / s.window as f64)
            .reduce(f64::max);
        report.history = sessions.into_values().collect();
        report
            .history
            .sort_by_key(|s| std::cmp::Reverse(s.points.last().map(|p| p.time_ms)));
        // Keep the same history limits as Magpie's session view. Totals
        // and scores above always cover the selected period in full.
        report.history.truncate(80);
        for s in &mut report.history {
            s.points.drain(..s.points.len().saturating_sub(1000));
        }
        score::score(&mut report);
        Ok(Some(report))
    }
}

fn median(mut values: Vec<u64>) -> Option<u64> {
    let mid = values.len() / 2;
    (!values.is_empty()).then(|| *values.select_nth_unstable(mid).1)
}

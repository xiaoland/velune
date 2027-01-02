use super::*;
use crate::{ModelRoute, RoutePreference as Preference};
use std::cmp::{Ordering, Reverse};

impl Candidate<'_> {
    pub(crate) fn member(&self, depth: usize) -> &str {
        self.path
            .get(depth + 1)
            .map_or(self.model, |r| &r.record_key)
    }
    fn price(&self) -> Option<u128> {
        let b = self.budget?;
        if b.free_models.iter().any(|id| id == self.model_id) {
            return Some(0);
        }
        b.rates
            .iter()
            .find(|r| r.model_id == self.model_id)
            .map(|r| u128::from(r.input_cents_per_million) + u128::from(r.output_cents_per_million))
    }
}

#[derive(Clone, Debug)]
pub struct Decision {
    pub rank: Option<u32>,
    pub model: String,
    pub path: Vec<String>,
    pub reason: String,
    pub active: usize,
    pub latency_ms: Option<u64>,
    pub margin: Option<f64>,
    pub reset_at_ms: Option<i64>,
    pub depleted_windows: Vec<String>,
    pub daily_used: Option<f64>,
    pub cents: Option<u64>,
    pub blocked_limit: Option<crate::QuotaLimit>,
    pub retry_at_ms: Option<i64>,
}
pub(crate) struct Plan {
    pub order: Vec<usize>,
    pub decisions: Vec<Decision>,
    pub error: ScheduleUnavailable,
}
struct Group<'a> {
    key: &'a str,
    position: usize,
    leaves: Vec<usize>,
}
struct Planner<'a> {
    gateway: &'a str,
    candidates: &'a [Candidate<'a>],
    session: Option<&'a SessionIdentity>,
    state: &'a State,
    facts: &'a [quota::Facts],
    changes: BTreeMap<(String, bool), RouteState>,
    reasons: Vec<String>,
}
fn known_first<T: Ord>(a: Option<T>, b: Option<T>) -> Ordering {
    (a.is_none(), a).cmp(&(b.is_none(), b))
}
impl<'a> Planner<'a> {
    fn compare(&self, a: usize, b: usize, preference: Preference) -> Ordering {
        let ca = &self.candidates[a];
        let cb = &self.candidates[b];
        let x = &self.facts[a];
        let y = &self.facts[b];
        let pa = &self.state.providers[&(self.gateway.into(), ca.provider.into())];
        let pb = &self.state.providers[&(self.gateway.into(), cb.provider.into())];
        let margin = || y.margin.partial_cmp(&x.margin).unwrap_or(Ordering::Equal);
        match preference {
            Preference::FreeFirst => (ca.price() != Some(0))
                .cmp(&(cb.price() != Some(0)))
                .then_with(margin),
            Preference::Cheapest => known_first(ca.price(), cb.price()).then_with(margin),
            Preference::Load => pa.active.cmp(&pb.active),
            Preference::Expiring => known_first(x.reset, y.reset).then_with(margin),
            Preference::Speed => {
                let speed = |p: &ProviderState, m: &str| p.speeds.get(m).map(|v| *v as u64);
                known_first(speed(pa, ca.model), speed(pb, cb.model)).then_with(margin)
            }
            Preference::Balanced => margin().then_with(|| pa.active.cmp(&pb.active)),
        }
    }
    fn order(&mut self, indices: &[usize], depth: usize) -> Vec<usize> {
        let Some(route) = self.candidates[indices[0]].path.get(depth) else {
            return indices.to_vec();
        };
        let mut groups = Vec::new();
        for chunk in indices
            .chunk_by(|&a, &b| self.candidates[a].member(depth) == self.candidates[b].member(depth))
        {
            let key = self.candidates[chunk[0]].member(depth);
            let position = route
                .members
                .iter()
                .position(|k| k == key)
                .expect("validated member");
            let leaves = self.order(chunk, depth + 1);
            groups.push(Group {
                key,
                position,
                leaves,
            });
        }
        let mut backup = Vec::new();
        let mut primary = Vec::new();
        for g in groups {
            if route.standby.iter().any(|k| k == g.key) {
                backup.push(g)
            } else {
                primary.push(g)
            }
        }
        self.order_tier(route, &mut primary, false);
        self.order_tier(route, &mut backup, true);
        primary
            .into_iter()
            .chain(backup)
            .flat_map(|g| g.leaves)
            .collect()
    }
    fn order_tier(&mut self, route: &ModelRoute, groups: &mut [Group<'a>], backup: bool) {
        if groups.is_empty() {
            return;
        }
        let id = &route.record_key;
        let pref = route.preference.unwrap_or(Preference::Balanced);
        let reason = match route.strategy {
            RoutingStrategy::Order => "order",
            RoutingStrategy::Weight => "weight",
            RoutingStrategy::Rotate => "rotate",
            RoutingStrategy::Smart => match pref {
                Preference::Balanced => "balanced",
                Preference::Speed => "speed",
                Preference::Load => "load",
                Preference::Cheapest => "cheapest",
                Preference::FreeFirst => "freeFirst",
                Preference::Expiring => "expiring",
            },
        };
        for g in groups.iter() {
            for &i in &g.leaves {
                let step = if backup { "standby" } else { reason };
                self.reasons[i] = if self.reasons[i].is_empty() {
                    step.into()
                } else {
                    format!("{step}/{}", self.reasons[i])
                };
            }
        }
        let load = route.strategy == RoutingStrategy::Smart && pref == Preference::Load;
        if route.strategy == RoutingStrategy::Smart && !load {
            groups.sort_by(|a, b| self.compare(a.leaves[0], b.leaves[0], pref));
        }
        if route.keeps_session()
            && let Some(session) = self.session
            && let Some(binding) = self.state.sessions.get(&(
                self.gateway.into(),
                session.namespace.clone(),
                session.id.clone(),
                id.clone(),
            ))
            && (route.sticky == Some(true) || binding.at.elapsed() < Duration::from_secs(15 * 60))
            && let Some(pos) = groups.iter().position(|g| g.key == binding.model)
        {
            groups[..=pos].rotate_right(1);
            let item = &mut self.reasons[groups[0].leaves[0]];
            *item = format!("session/{item}");
            return;
        }
        if !load
            && !matches!(
                route.strategy,
                RoutingStrategy::Weight | RoutingStrategy::Rotate
            )
        {
            return;
        }
        let mut cursor = self
            .state
            .routes
            .get(&(self.gateway.into(), id.clone(), backup))
            .cloned()
            .unwrap_or_default();
        let members = route
            .members
            .iter()
            .map(|m| (m.clone(), route.weights.get(m).copied().unwrap_or(1)))
            .collect::<Vec<_>>();
        if cursor.strategy != Some(route.strategy) || cursor.members != members {
            cursor = RouteState {
                strategy: Some(route.strategy),
                members,
                ..Default::default()
            };
        }
        if load || route.strategy == RoutingStrategy::Rotate {
            let start = groups
                .iter()
                .position(|g| g.position >= cursor.cursor)
                .unwrap_or(0);
            groups.rotate_left(start);
            if load {
                groups.sort_by(|a, b| self.compare(a.leaves[0], b.leaves[0], pref));
            }
            cursor.cursor = (groups[0].position + 1) % route.members.len();
        } else {
            let mut total = 0;
            for g in groups.iter() {
                let w = i128::from(route.weights[g.key]);
                *cursor.credits.entry(g.key.into()).or_default() += w;
                total += w;
            }
            groups.sort_by_key(|g| Reverse(cursor.credits[g.key]));
            *cursor.credits.get_mut(groups[0].key).unwrap() -= total;
            cursor
                .credits
                .retain(|k, _| groups.iter().any(|g| g.key == k));
        }
        self.changes.insert((id.clone(), backup), cursor);
    }
}

impl SchedulingState {
    #[cfg(test)]
    pub(crate) fn rank(
        &self,
        gateway: &str,
        session: Option<&SessionIdentity>,
        candidates: &[Candidate<'_>],
        quotas: &dyn QuotaSource,
    ) -> Result<Vec<usize>, ScheduleUnavailable> {
        let plan = self.plan(gateway, session, candidates, quotas, true);
        if plan.order.is_empty() {
            Err(plan.error)
        } else {
            Ok(plan.order)
        }
    }
    pub(crate) fn plan(
        &self,
        gateway: &str,
        session: Option<&SessionIdentity>,
        candidates: &[Candidate<'_>],
        quotas: &dyn QuotaSource,
        advance: bool,
    ) -> Plan {
        let ms = crate::analytics::now_ms();
        let mut info = vec![quota::Facts::default(); candidates.len()];
        let admissions: Vec<_> = candidates
            .iter()
            .zip(&mut info)
            .map(|(c, f)| quota::observe(c, quotas, ms, f))
            .collect();
        let mut state = self.0.lock().expect("scheduling state");
        let mut order = Vec::new();
        let mut error = ScheduleUnavailable::new(AdmissionReason::BindingInvalidated, None);
        let mut decisions = Vec::new();
        for (index, c) in candidates.iter().enumerate() {
            let provider = state
                .providers
                .entry((gateway.into(), c.provider.into()))
                .or_default();
            let available = provider.admission(c.epoch, Instant::now()).and_then(|_| {
                admissions[index]?;
                if info[index].tight && provider.active > 0 {
                    return Err(ScheduleUnavailable::new(
                        AdmissionReason::Busy,
                        Some(Duration::from_secs(1)),
                    ));
                }
                Ok(())
            });
            let reason = match available {
                Ok(()) => {
                    order.push(index);
                    String::new()
                }
                Err(e) => {
                    if e.reason != AdmissionReason::BindingInvalidated {
                        error.merge(e)
                    }
                    e.reason.code().into()
                }
            };
            let details = &info[index];
            decisions.push(Decision {
                rank: None,
                model: c.model.into(),
                path: c.path.iter().map(|r| r.record_key.clone()).collect(),
                reason,
                active: provider.active,
                latency_ms: provider.speeds.get(c.model).map(|v| *v as u64),
                margin: details.margin,
                reset_at_ms: details.reset,
                depleted_windows: details.depleted_windows.clone(),
                daily_used: details.daily_used,
                cents: details.cents,
                blocked_limit: details
                    .window_index
                    .filter(|_| {
                        admissions[index].as_ref().err().map(|v| v.reason)
                            == available.err().map(|v| v.reason)
                    })
                    .map(|i| c.limits[i].clone()),
                retry_at_ms: available
                    .err()
                    .and_then(|e| e.retry_after)
                    .map(|t| ms.saturating_add(t.as_millis() as i64)),
            });
        }
        if !order.is_empty() {
            let mut planner = Planner {
                gateway,
                candidates,
                session,
                state: &state,
                facts: &info,
                changes: BTreeMap::new(),
                reasons: vec![String::new(); candidates.len()],
            };
            order = planner.order(&order, 0);
            for &i in &order {
                decisions[i].reason = planner.reasons[i].clone()
            }
            let mut changes = planner.changes;
            if advance {
                let winner = &candidates[order[0]];
                for (d, r) in winner.path.iter().enumerate() {
                    let backup = r.standby.iter().any(|m| m == winner.member(d));
                    if let Some(cursor) = changes.remove(&(r.record_key.clone(), backup)) {
                        state
                            .routes
                            .insert((gateway.into(), r.record_key.clone(), backup), cursor);
                    }
                }
            }
        }
        Plan {
            order,
            decisions,
            error,
        }
    }
}

use super::*;

impl SubscriptionQuota {
    pub(crate) fn query(
        self: &Arc<Self>,
        gateway_id: &str,
        provider_id: &str,
        force: bool,
    ) -> Result<ProviderQuotaStatus, crate::Error> {
        let refresh = if force {
            Refresh::Forced
        } else {
            Refresh::IfDue
        };
        self.query_binding(gateway_id, provider_id, refresh, None)
    }

    pub(crate) fn refresh_provider(
        self: &Arc<Self>,
        gateway_id: &str,
        provider_id: &str,
    ) -> Result<ProviderQuotaStatus, crate::Error> {
        self.query_binding(gateway_id, provider_id, Refresh::Explicit, None)
    }

    pub(crate) fn history(
        &self,
        gateway_id: &str,
        provider_id: &str,
        since_ms: i64,
    ) -> Result<ProviderQuotaHistory, crate::Error> {
        let epoch = self
            .state
            .lock()
            .expect("quota state")
            .entries
            .get(&(gateway_id.to_owned(), provider_id.to_owned()))
            .ok_or_else(|| crate::Error::not_found("提供商额度记录", provider_id))?
            .binding
            .as_ref()
            .map(Binding::epoch);
        let points = match epoch {
            Some(epoch) => self
                .history
                .read(gateway_id, provider_id, &epoch, since_ms, now_ms())
                .map_err(|_| crate::Error::invalid("额度历史无法读取"))?,
            None => Vec::new(),
        };
        Ok(ProviderQuotaHistory {
            gateway_id: gateway_id.into(),
            provider_id: provider_id.into(),
            points,
        })
    }

    pub(crate) fn clear_history(
        &self,
        gateway_id: &str,
        provider_id: &str,
    ) -> Result<ProviderQuotaHistory, crate::Error> {
        if !self
            .state
            .lock()
            .expect("quota state")
            .entries
            .contains_key(&(gateway_id.to_owned(), provider_id.to_owned()))
        {
            return Err(crate::Error::not_found("提供商额度记录", provider_id));
        }
        self.history
            .clear(gateway_id, provider_id)
            .map_err(|_| crate::Error::invalid("额度历史无法清除"))?;
        Ok(ProviderQuotaHistory {
            gateway_id: gateway_id.into(),
            provider_id: provider_id.into(),
            points: Vec::new(),
        })
    }

    pub(crate) fn alerts(&self, since: u64) -> QuotaAlerts {
        let state = self.state.lock().expect("quota state");
        QuotaAlerts {
            alerts: state
                .alerts
                .iter()
                .filter(|alert| alert.sequence > since)
                .cloned()
                .collect(),
            cursor: state.alert_sequence,
        }
    }

    pub(super) fn query_binding(
        self: &Arc<Self>,
        gateway_id: &str,
        provider_id: &str,
        refresh: Refresh,
        expected: Option<&ViewBinding>,
    ) -> Result<ProviderQuotaStatus, crate::Error> {
        self.query_binding_inner(gateway_id, provider_id, refresh, expected, true)
    }

    pub(super) fn query_binding_inner(
        self: &Arc<Self>,
        gateway_id: &str,
        provider_id: &str,
        refresh: Refresh,
        expected: Option<&ViewBinding>,
        renew_demand: bool,
    ) -> Result<ProviderQuotaStatus, crate::Error> {
        let key = (gateway_id.to_owned(), provider_id.to_owned());
        let mut state = self.state.lock().expect("quota state");
        let may_start = !state.stopped && state.inflight < 4;
        let entry = state
            .entries
            .get_mut(&key)
            .ok_or_else(|| crate::Error::not_found("提供商额度记录", provider_id))?;
        if expected.is_some_and(|view| {
            view.binding != entry.binding || view.incarnation != entry.incarnation
        }) {
            return Err(crate::Error::invalid("quota binding changed"));
        }
        let target_bound = entry
            .binding
            .as_ref()
            .is_some_and(Binding::uses_execution_target);
        let antigravity = entry
            .binding
            .as_ref()
            .is_some_and(|binding| binding.source == ProviderQuotaSource::AntigravityCliUsage);
        if target_bound && matches!(refresh, Refresh::Explicit) {
            entry.expire_observation();
            entry.resample |= entry.running;
        }
        let force = !matches!(refresh, Refresh::IfDue);
        if renew_demand {
            entry.demand_until = Some(Instant::now() + Duration::from_secs(120));
            self.wake_refresh();
        }
        let due = refresh_deadline(entry, Instant::now())
            .is_some_and(|deadline| deadline <= Instant::now());
        let start = may_start
            && entry.binding.as_ref().is_some_and(|b| {
                b.source != crate::config::ProviderQuotaSource::ArkCodingUsage || b.ark.is_some()
            })
            && !entry.running
            && (force || due);
        if target_bound && force && !may_start && !entry.running {
            entry.problem = Some("额度读取暂时繁忙，请稍后重新点击刷新。".into());
        }
        if start {
            entry.running = true;
            entry.resample = false;
            entry.problem = None;
            let binding = entry.binding.clone().expect("native subscription");
            let incarnation = entry.incarnation.clone();
            let cancel = entry.cancel.subscribe();
            let verified_owner = entry.owner.clone();
            entry.identity_rejected = false;
            let weak = Arc::downgrade(self);
            let home = self.home.clone();
            let worker_key = key.clone();
            state.inflight += 1;
            let jitter = worker_key
                .1
                .bytes()
                .fold(0u64, |n, b| n.wrapping_add(u64::from(b)))
                % 21;
            let refresh_ms = i64::try_from((50 + jitter) * 1000).expect("bounded interval");
            let spawned = std::thread::Builder::new()
                .name("velune-subscription-quota".into())
                .spawn(move || {
                    let (candidate_owner, result) = if let Some(kimi) = &binding.kimi {
                        collect_kimi(kimi, verified_owner, cancel, refresh_ms)
                    } else {
                        (None, collect(home, &binding, cancel, refresh_ms))
                    };
                    let Some(service) = weak.upgrade() else {
                        return;
                    };
                    let mut state = service.state.lock().expect("quota state");
                    state.inflight -= 1;
                    service.wake_refresh();
                    if state.stopped {
                        return;
                    }
                    if state.entries.get(&worker_key).is_none_or(|entry| {
                        entry.binding.as_ref() != Some(&binding) || entry.incarnation != incarnation
                    }) {
                        return;
                    }
                    let duplicate = candidate_owner.as_ref().is_some_and(|owner| {
                        state.entries.iter().any(|(key, entry)| {
                            key != &worker_key
                                && entry.owner.as_ref().or(entry.reservation.as_ref())
                                    == Some(owner)
                        })
                    });
                    let Some(entry) = state.entries.get_mut(&worker_key).filter(|entry| {
                        entry.binding.as_ref() == Some(&binding) && entry.incarnation == incarnation
                    }) else {
                        return;
                    };
                    entry.running = false;
                    service.publish(velune_application_api::DataTopic::ProviderQuota);
                    if entry.resample {
                        entry.retry_at = Instant::now();
                        return;
                    }
                    if binding.kimi.is_some() {
                        if duplicate || candidate_owner.is_none() {
                            entry.identity_rejected = true;
                            entry.problem = Some(
                                if duplicate {
                                    "此 Kimi 账户已绑定另一个提供商。"
                                } else {
                                    "Kimi 账户归属未验证；不会派发模型请求。"
                                }
                                .into(),
                            );
                            entry.retry_at = Instant::now() + Duration::from_secs(50 + jitter);
                            return;
                        }
                        let owner = candidate_owner.expect("verified Kimi owner");
                        if entry
                            .reservation
                            .as_ref()
                            .is_some_and(|previous| previous != &owner)
                        {
                            if service.defer_identity_retirement {
                                service
                                    .identity_changes
                                    .lock()
                                    .expect("quota identity changes")
                                    .insert(worker_key.clone());
                                if let Some(waker) = service.identity_waker.lock().expect("quota identity waker").as_ref() {
                                    waker.wake_by_ref();
                                }
                            } else {
                                service
                                    .scheduling
                                    .invalidate_provider(&worker_key.0, &worker_key.1);
                            }
                            entry.windows.clear();
                            entry.balances.clear();
                            entry.available = None;
                            entry.observed_at_ms = 0;
                            entry.expires_at_ms = 0;
                        }
                        entry.owner = Some(owner);
                        entry.reservation = None;
                    }
                    entry.retry_at = Instant::now() + Duration::from_secs(50 + jitter);
                    let observation = match result {
                        Ok(observation) => observation,
                        Err(()) => {
                            if binding.source == ProviderQuotaSource::DevinCliUsage {
                                entry.expire_observation();
                                entry.problem = Some("Devin 额度读取失败。请检查执行目标的 CLI 登录和网络连接。".into());
                            } else if antigravity {
                                entry.expire_observation();
                                entry.problem = Some(if entry.observed_at_ms > 0 {
                                    "Antigravity 额度读取失败。上次观测仅供参考，请确认目标的 agy 登录后再试。"
                                } else {
                                    "Antigravity 额度读取失败。请确认该目标的 agy 已登录，并使用 1.5.0 或更新的稳定版本。"
                                }.into());
                            } else {
                                entry.problem =
                                    Some("额度暂不可用；保留上次观测，稍后可重新读取。".into());
                            }
                            return;
                        }
                    };
                    let (observed, expires) =
                        (observation.observed_at_ms, observation.expires_at_ms);
                    let raised = alert_conditions(&observation, &entry.limits, antigravity);
                    let point = history_point(&observation);
                    let fresh_alerts: Vec<_> = raised
                        .iter()
                        .filter(|(key, _)| !entry.alerting.contains(*key))
                        .map(|(_, alert)| alert.clone())
                        .collect();
                    entry.alerting = raised.into_keys().collect();
                    entry.windows = observation.windows;
                    entry.balances = observation.balances;
                    entry.available = observation.available;
                    entry.observed_at_ms = observed;
                    entry.expires_at_ms = expires;
                    entry.problem = None;
                    if expires > observed {
                        let lifetime = expires.saturating_sub(now_ms()).max(1);
                        let lead = (lifetime / 5).clamp(1, 10_000);
                        entry.retry_at = Instant::now()
                            + Duration::from_millis(
                                u64::try_from((lifetime - lead).max(1000)).expect("future expiry"),
                            );
                    }
                    let raised_alerts = !fresh_alerts.is_empty();
                    for (kind, window_id, max_used_percent) in fresh_alerts {
                        state.alert_sequence += 1;
                        let alert = QuotaAlert {
                            sequence: state.alert_sequence,
                            gateway_id: worker_key.0.clone(),
                            provider_id: worker_key.1.clone(),
                            kind,
                            window_id,
                            max_used_percent,
                            observed_at_ms: observed,
                        };
                        state.alerts.push_back(alert);
                        if state.alerts.len() > RETAINED_ALERTS {
                            state.alerts.pop_front();
                        }
                    }
                    drop(state);
                    if raised_alerts {
                        service.publish(velune_application_api::DataTopic::QuotaAlerts);
                    }
                    service.history.record(&worker_key.0, &worker_key.1, &binding.epoch(), point);
                });
            self.publish(velune_application_api::DataTopic::ProviderQuota);
            if spawned.is_err() {
                state.inflight -= 1;
                if let Some(entry) = state.entries.get_mut(&key) {
                    entry.running = false;
                    entry.problem = Some("无法启动额度读取。".into());
                    entry.retry_at = Instant::now() + Duration::from_secs(60);
                }
            }
        }
        let entry = &state.entries[&key];
        Ok(ProviderQuotaStatus {
            gateway_id: gateway_id.into(),
            provider_id: provider_id.into(),
            observation: QuotaObservation {
                freshness: if entry.binding.is_none() {
                    QuotaFreshness::Unsupported
                } else if entry.binding.as_ref().is_some_and(|b| b.kimi.is_some())
                    && entry.owner.is_none()
                {
                    QuotaFreshness::Unknown
                } else if fresh(entry) {
                    QuotaFreshness::Fresh
                } else if entry.observed_at_ms == 0 {
                    QuotaFreshness::Unknown
                } else {
                    QuotaFreshness::Stale
                },
                windows: entry
                    .windows
                    .iter()
                    .map(|w| QuotaWindowObservation {
                        policy: None,
                        id: w.id.clone(),
                        model_ids: w.model_ids.clone(),
                        used_percent: w.used_percent,
                        reset_at_ms: w.reset_at_ms,
                        window_ms: w.window_ms,
                        observed_at_ms: Some(w.observed_at_ms),
                        expires_at_ms: Some(w.expires_at_ms),
                        pace: pace(w),
                    })
                    .collect(),
                balances: entry.balances.clone(),
                available: entry.available,
                refreshing: entry.running || entry.resample,
                problem: entry.problem.clone().or_else(|| {
                    entry
                        .binding
                        .as_ref()
                        .filter(|b| {
                            b.source == crate::config::ProviderQuotaSource::ArkCodingUsage
                                && b.ark.is_none()
                        })
                        .map(|_| "尚未配置额度查询认证。".into())
                }),
            },
        })
    }
}

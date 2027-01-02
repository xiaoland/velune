use super::{runtime_address::RuntimeAddress, *};
use crate::{
    ComposerQuotaContext, ComposerQuotaEntry, ModelSelection, QuotaFreshness, QuotaObservation,
    QuotaOrigin, QuotaWindowObservation, config::ProviderQuotaSource,
    provider_authentication::AuthenticationMaterial,
};

impl CoreRuntime {
    pub(super) fn native_quota_source(
        &self,
        runtime: &RuntimeInstance,
    ) -> Result<crate::native_quota_source::Capture, (crate::QuotaFreshness, String)> {
        use crate::native_quota_source::{Capture, ClaudeLogin};
        if !Capture::supported(runtime.type_id)
            || !self.runtime_availability_for(runtime).execution_enabled
        {
            return Err((QuotaFreshness::Unsupported, "此运行时不提供登录额度".into()));
        }
        // A quota read needs the login location, not launch resources.
        let execution = self
            .resolve_runtime_execution(runtime)
            .map_err(|error| (QuotaFreshness::Unknown, error.to_string()))?;
        let (target, home) = self
            .runtime_location_from(runtime, &execution)
            .map_err(|error| (QuotaFreshness::Unknown, error.to_string()))?;
        if runtime.type_id == RuntimeKind::Devin {
            return Ok(Capture::Devin {
                target,
                home,
                settings: execution.environment_settings,
            });
        }
        let directory =
            Self::native_agent_directory_from(runtime, &target, &execution.home, home.as_deref())
                .map_err(|error| (QuotaFreshness::Unknown, error.to_string()))?
                .ok_or_else(|| (QuotaFreshness::Unknown, "此运行时没有原生配置目录".into()))?;
        let resolved = self
            .checked_runtime(runtime)
            .map_err(|error| (QuotaFreshness::Unknown, error.to_string()))?;
        let binary = setting_path_optional(&resolved, "binary")
            .filter(|path| target.validate_path(path).is_ok())
            .ok_or_else(|| (QuotaFreshness::Unknown, "请先配置运行时入口".into()))?;
        Ok(Capture::Claude(ClaudeLogin {
            binary,
            target,
            home,
            directory,
            settings: execution.environment_settings,
        }))
    }

    pub(crate) fn composer_quota(
        &self,
        context: ComposerQuotaContext,
        refresh: bool,
    ) -> Result<Vec<ComposerQuotaEntry>, RuntimeError> {
        let address = self.resolve_runtime_address(&context.runtime_id);
        if matches!(&address, RuntimeAddress::Configured(instance) if !instance.instance().enabled)
        {
            return Ok(Vec::new());
        }
        let target = address.require_available()?;
        let runtime = self.project_runtime_target(&target);
        let runtime = &*runtime;
        if refresh {
            self.refresh_remote_same_account(runtime);
        }
        let entries = match &context.selection {
            Some(ModelSelection::Managed { model_record_key }) => {
                let gateway = self
                    .gateways
                    .iter()
                    .find(|g| g.id == runtime.gateway_id)
                    .ok_or_else(|| RuntimeError::not_found("网关", &runtime.gateway_id))?;
                let mut sources: Vec<QuotaGroup<'_>> = Vec::new();
                for (key, path) in gateway.member_paths(model_record_key) {
                    let resolved = gateway
                        .resolve_dispatch(&key)
                        .map_err(|reason| reason.failure())?;
                    let provider = resolved.provider();
                    let authentication = provider.authentication.description();
                    let reports_credits = matches!(
                        provider.authentication.material,
                        AuthenticationMaterial::CodexSubscription {
                            configured: true,
                            ..
                        }
                    );
                    if (provider.effective_quota_source() == ProviderQuotaSource::None
                        && !reports_credits)
                        || (authentication.method == crate::AuthenticationMethod::OAuth
                            && !authentication.configured)
                    {
                        continue;
                    }
                    let model = &resolved.model().provider_model_id;
                    let resolved = velune_ai::ModelRoute::effective_limits_with_source(
                        path.iter().copied(),
                        &provider.id,
                        &provider.quota_limits,
                    );
                    let routes = resolved
                        .iter()
                        .filter_map(|(rule, owner)| {
                            let route = gateway.route((*owner)?)?;
                            Some((rule.window_id.clone(), route.name.clone()))
                        })
                        .collect::<BTreeMap<_, _>>();
                    let limits = resolved
                        .into_iter()
                        .map(|(rule, _)| rule.clone())
                        .collect::<Vec<_>>();
                    if let Some(group) = sources.iter_mut().find(|g| {
                        g.provider.id == provider.id && g.limits == limits && g.routes == routes
                    }) {
                        if !group.models.contains(model) {
                            group.models.push(model.clone());
                        }
                    } else {
                        sources.push(QuotaGroup {
                            provider,
                            models: vec![model.clone()],
                            limits,
                            routes,
                        });
                    }
                }
                let source = self.subscription_quota.source(&gateway.id);
                let mut credit_accounts = std::collections::BTreeSet::new();
                let mut entries = Vec::with_capacity(sources.len());
                for group in &sources {
                    let QuotaGroup {
                        provider,
                        models,
                        limits,
                        routes,
                    } = group;
                    let credits = self
                        .provider_account
                        .query_credits(&gateway.id, &provider.id, refresh)?
                        .and_then(|(credits, identity)| {
                            let reported = credits.observation.as_ref().is_some_and(|credits| {
                                credits.unlimited == Some(true)
                                    || credits
                                        .balance
                                        .as_ref()
                                        .is_some_and(|balance| !balance.trim().is_empty())
                            });
                            (!reported || identity.is_none_or(|key| credit_accounts.insert(key)))
                                .then_some(credits)
                        });
                    let quota_source = provider.effective_quota_source();
                    if quota_source == ProviderQuotaSource::None && credits.is_none() {
                        continue;
                    }
                    let mut observation = self
                        .subscription_quota
                        .query(&gateway.id, &provider.id, refresh)?
                        .observation;
                    observation.windows = scoped_windows(observation.windows, models);
                    for w in &mut observation.windows {
                        if let Some(limit) = limits.iter().find(|v| v.window_id == w.id) {
                            w.policy = Some(observe_policy(
                                source.as_ref(),
                                &provider.id,
                                w,
                                limit.daily_percent.is_some(),
                                routes.get(&w.id).cloned(),
                            ));
                        }
                    }
                    if quota_source == ProviderQuotaSource::AntigravityCliUsage {
                        observation.freshness = scoped_antigravity_freshness(
                            &observation.windows,
                            crate::local::unix_ms_now(),
                        );
                    }
                    entries.push(ComposerQuotaEntry {
                        id: format!("provider:{}:{}", gateway.id, provider.id),
                        name: if sources
                            .iter()
                            .filter(|g| g.provider.id == provider.id)
                            .count()
                            > 1
                        {
                            format!("{} ({})", provider.name, models.join(", "))
                        } else {
                            provider.name.clone()
                        },
                        origin: QuotaOrigin::Provider,
                        observation,
                        limits: limits.clone(),
                        credits,
                    });
                }
                entries
            }
            _ if crate::native_quota_source::Capture::supported(runtime.type_id) => {
                let quota = self.runtime_quota.query(
                    &runtime.id,
                    self.native_quota_source(runtime),
                    refresh,
                )?;
                if runtime.type_id == RuntimeKind::Devin
                    && quota.observation.windows.is_empty()
                    && quota.observation.problem.is_some()
                    && let Some(recorded) = context
                        .conversation_id
                        .as_deref()
                        .and_then(|id| self.delivery.quota_record(id))
                        .and_then(|snapshot| recorded_quota(snapshot, runtime))
                {
                    return Ok(vec![recorded]);
                }
                vec![ComposerQuotaEntry {
                    id: format!("runtime:{}", runtime.id),
                    name: runtime.name.clone(),
                    origin: QuotaOrigin::RuntimeLogin,
                    observation: quota.observation,
                    limits: Vec::new(),
                    credits: None,
                }]
            }
            _ => context
                .conversation_id
                .as_deref()
                .and_then(|id| self.delivery.quota_record(id))
                .and_then(|snapshot| recorded_quota(snapshot, runtime))
                .into_iter()
                .collect(),
        };
        Ok(entries)
    }
}

struct QuotaGroup<'a> {
    provider: &'a crate::config::ProviderDefinition,
    models: Vec<String>,
    limits: Vec<velune_ai::QuotaLimit>,
    routes: BTreeMap<String, String>,
}

pub(super) fn observe_policy(
    source: &dyn velune_gateway::QuotaSource,
    provider: &str,
    w: &QuotaWindowObservation,
    track_daily: bool,
    route_name: Option<String>,
) -> crate::QuotaPolicyObservation {
    let daily = track_daily.then_some(()).and_then(|_| {
        let window = velune_gateway::QuotaWindow {
            id: w.id.clone(),
            model_ids: w.model_ids.clone(),
            used_percent: w.used_percent,
            reset_at_ms: w.reset_at_ms,
            window_ms: w.window_ms,
            observed_at_ms: w.observed_at_ms?,
            expires_at_ms: w.expires_at_ms?,
        };
        source.daily(provider, &window, unix_ms_now())
    });
    crate::QuotaPolicyObservation {
        route_name,
        daily_used_percent: daily.map(|v| v.0),
        daily_reset_at_ms: daily.map(|v| v.1),
    }
}

fn scoped_windows(
    mut windows: Vec<QuotaWindowObservation>,
    models: &[String],
) -> Vec<QuotaWindowObservation> {
    windows.retain(|window| {
        window
            .model_ids
            .as_ref()
            .is_none_or(|ids| ids.iter().any(|id| models.contains(id)))
    });
    windows
}

fn scoped_antigravity_freshness(windows: &[QuotaWindowObservation], now: i64) -> QuotaFreshness {
    if windows.is_empty() {
        return QuotaFreshness::Unknown;
    }
    if windows.iter().any(|window| {
        window
            .observed_at_ms
            .is_some_and(|observed| observed > 0 && observed <= now)
            && window.expires_at_ms.is_some_and(|expiry| expiry > now)
            && window.reset_at_ms.is_none_or(|reset| reset > now)
    }) {
        QuotaFreshness::Fresh
    } else {
        QuotaFreshness::Stale
    }
}

fn recorded_quota(
    snapshot: &crate::conversation::ConversationSnapshot,
    runtime: &RuntimeInstance,
) -> Option<ComposerQuotaEntry> {
    let turn = recorded_turn(
        &snapshot.context_runtime_id,
        &runtime.id,
        &snapshot.transcript_turns,
    )?;
    let windows = turn
        .usage
        .as_ref()?
        .rate_limits
        .iter()
        .enumerate()
        .map(|(index, limit)| QuotaWindowObservation {
            policy: None,
            id: limit.window_minutes.map_or_else(
                || format!("record:{index}"),
                |minutes| format!("window:{}", minutes.saturating_mul(60)),
            ),
            model_ids: None,
            used_percent: f64::from(limit.used_percent),
            reset_at_ms: limit.resets_at_unix_ms,
            window_ms: limit
                .window_minutes
                .and_then(|m| i64::try_from(m).ok())
                .and_then(|m| m.checked_mul(60_000)),
            observed_at_ms: None,
            expires_at_ms: None,
            pace: None,
        })
        .collect();
    Some(ComposerQuotaEntry {
        id: format!("record:{}:{}", snapshot.conversation.id, turn.id),
        name: runtime.name.clone(),
        origin: QuotaOrigin::ConversationRecord,
        observation: QuotaObservation {
            freshness: QuotaFreshness::Stale,
            windows,
            balances: Vec::new(),
            available: None,
            refreshing: false,
            problem: None,
        },
        limits: Vec::new(),
        credits: None,
    })
}

fn recorded_turn<'a>(
    context_runtime_id: &str,
    runtime_id: &str,
    turns: &'a [crate::conversation::TranscriptTurn],
) -> Option<&'a crate::conversation::TranscriptTurn> {
    if context_runtime_id != runtime_id {
        return None;
    }
    turns.iter().rev().find(|turn| {
        turn.settings.as_ref().is_some_and(|settings| {
            settings.runtime_id.as_deref() == Some(runtime_id)
                && !matches!(
                    settings.model_selection,
                    Some(ModelSelection::Managed { .. })
                )
        }) && turn
            .usage
            .as_ref()
            .is_some_and(|usage| !usage.rate_limits.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::{RateLimit, TranscriptTurn, TurnSettings, TurnUsage};
    #[test]
    fn provider_scope_keeps_shared_windows_and_the_union_of_route_models() {
        let windows: Vec<QuotaWindowObservation> = serde_json::from_value(json!([
            {"id":"5h","usedPercent":54}, {"id":"7d","usedPercent":25},
            {"id":"sonnet-window","usedPercent":30,"modelIds":["sonnet"]},
            {"id":"opus-window","usedPercent":40,"modelIds":["opus"]},
            {"id":"other-account-model","usedPercent":90,"modelIds":["other"]}
        ]))
        .unwrap();
        let direct = scoped_windows(windows.clone(), &["sonnet".into()]);
        assert_eq!(
            direct
                .iter()
                .map(|window| window.id.as_str())
                .collect::<Vec<_>>(),
            ["5h", "7d", "sonnet-window"]
        );
        let route = scoped_windows(windows, &["opus".into(), "sonnet".into()]);
        assert_eq!(
            route
                .iter()
                .map(|window| window.id.as_str())
                .collect::<Vec<_>>(),
            ["5h", "7d", "sonnet-window", "opus-window"]
        );
    }

    #[test]
    fn antigravity_composer_uses_the_selected_models_window_freshness() {
        let windows: Vec<QuotaWindowObservation> = serde_json::from_value(json!([
            {"id":"expired","modelIds":["hydrogen"],"usedPercent":100,"observedAtMs":1,"expiresAtMs":2},
            {"id":"current","modelIds":["argon"],"usedPercent":20,"observedAtMs":1,"expiresAtMs":4},
            {"id":"unassigned","modelIds":[],"usedPercent":0,"observedAtMs":1,"expiresAtMs":4}
        ])).unwrap();
        for (model, expected) in [
            ("hydrogen", QuotaFreshness::Stale),
            ("argon", QuotaFreshness::Fresh),
            ("other", QuotaFreshness::Unknown),
        ] {
            let scoped = scoped_windows(windows.clone(), &[model.into()]);
            assert_eq!(
                std::mem::discriminant(&scoped_antigravity_freshness(&scoped, 3)),
                std::mem::discriminant(&expected),
            );
        }
    }

    fn record(runtime: &str, selection: Option<ModelSelection>) -> TranscriptTurn {
        TranscriptTurn {
            id: "turn".into(),
            user_message_id: "user".into(),
            segments: vec![velune_conversation::TranscriptSegment {
                is_running: false,
                shows_turn_details: true,
                id: "segment".into(),
                work_message_ids: vec![],
                work_steps: Vec::new(),
                work_status: Vec::new(),
                live: None,
                reply: None,
            }],
            duration_ms: None,
            is_running: false,
            can_fork: false,
            outcome: None,
            settings: Some(TurnSettings {
                runtime_id: Some(runtime.into()),
                model_selection: selection,
                ..Default::default()
            }),
            usage: Some(TurnUsage {
                rate_limits: vec![RateLimit {
                    window_minutes: Some(300),
                    used_percent: 54,
                    resets_at_unix_ms: None,
                }],
                ..Default::default()
            }),
        }
    }
    #[test]
    fn recorded_limits_do_not_follow_a_switch_to_another_native_runtime() {
        let turns = [record("codex", None)];
        assert!(recorded_turn("codex", "codex", &turns).is_some());
        assert!(recorded_turn("codex", "pi", &turns).is_none());
        assert!(recorded_turn("pi", "pi", &turns).is_none());
    }
    #[test]
    fn managed_records_cannot_become_native_account_observations() {
        let turns = [record(
            "codex",
            Some(ModelSelection::Managed {
                model_record_key: "provider-model".into(),
            }),
        )];
        assert!(recorded_turn("codex", "codex", &turns).is_none());
    }
}

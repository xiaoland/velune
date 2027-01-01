use super::*;

pub(super) fn aggregate_report(
    sources: Vec<ProviderAnalyticsSource>,
    observed_at_ms: i64,
) -> Result<ProviderAnalyticsReport, Error> {
    let sources = deduplicate_sources(sources);
    let chatgpt_profile_totals = aggregate_chatgpt_profiles(&sources)?;
    let organization_totals = aggregate_organizations(&sources)?;
    let comparison_source_ids = Some(comparison_source_ids(&sources));
    Ok(ProviderAnalyticsReport {
        observed_at_ms,
        sources,
        chatgpt_profile_totals,
        organization_totals,
        comparison_source_ids,
    })
}

pub(super) fn comparison_source_ids(sources: &[ProviderAnalyticsSource]) -> Vec<String> {
    let mut ids = Vec::new();
    let mut organizations = BTreeMap::<_, Vec<_>>::new();
    for source in sources {
        if source.kind == ProviderAnalyticsSourceKind::ChatgptSubscription {
            if source.profile.is_some() || source.model_usage.is_some() {
                ids.push(source.id.clone());
            }
        } else if (source.usage.is_some() || source.model_usage.is_some())
            && let (Some(organization), Some(month)) =
                (&source.organization_id, source.range_start_at_ms)
        {
            organizations
                .entry((source_tag(source.kind), organization, month))
                .or_default()
                .push(source);
        }
    }
    for sources in organizations.values() {
        let scope = sources
            .iter()
            .map(|source| source.scope)
            .min()
            .expect("nonempty organization");
        let mut selected = BTreeMap::<_, &ProviderAnalyticsSource>::new();
        for source in sources
            .iter()
            .copied()
            .filter(|source| source.scope == scope)
        {
            let key = source.scope_id.as_deref();
            let quality = |source: &ProviderAnalyticsSource| {
                (source.model_usage.is_some(), metric_quality(source))
            };
            let entry = selected.entry(key).or_insert(source);
            if quality(source) > quality(entry) {
                *entry = source;
            }
        }
        ids.extend(selected.values().map(|source| source.id.clone()));
    }
    ids
}

pub(super) fn deduplicate_sources(
    sources: Vec<ProviderAnalyticsSource>,
) -> Vec<ProviderAnalyticsSource> {
    let mut unique = BTreeMap::<String, ProviderAnalyticsSource>::new();
    for mut source in sources {
        if source.kind != ProviderAnalyticsSourceKind::ChatgptSubscription {
            unique.insert(source.id.clone(), source);
            continue;
        }
        let key = source.identity_key.as_ref().map_or_else(
            || source.id.clone(),
            |identity| format!("chatgpt:{identity}"),
        );
        match unique.entry(key) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(source);
            }
            std::collections::btree_map::Entry::Occupied(mut entry) => {
                let existing = entry.get_mut();
                let candidate_is_better = source_quality(&source) > source_quality(existing);
                if candidate_is_better {
                    retain_newer_model_usage(&mut source, existing);
                    source
                        .provider_ids
                        .extend(existing.provider_ids.iter().cloned());
                    source
                        .gateway_ids
                        .extend(existing.gateway_ids.iter().cloned());
                    source
                        .provider_names
                        .extend(existing.provider_names.iter().cloned());
                    source.failures.extend(existing.failures.iter().cloned());
                    deduplicate_strings(&mut source.provider_ids);
                    deduplicate_strings(&mut source.gateway_ids);
                    deduplicate_strings(&mut source.provider_names);
                    deduplicate_failures(&mut source.failures);
                    *existing = source;
                } else {
                    retain_newer_model_usage(existing, &mut source);
                    existing.gateway_ids.extend(source.gateway_ids);
                    existing.provider_ids.extend(source.provider_ids);
                    existing.provider_names.extend(source.provider_names);
                    existing.failures.extend(source.failures);
                    deduplicate_strings(&mut existing.gateway_ids);
                    deduplicate_strings(&mut existing.provider_ids);
                    deduplicate_strings(&mut existing.provider_names);
                    deduplicate_failures(&mut existing.failures);
                }
            }
        }
    }
    unique.into_values().collect()
}

fn source_quality(source: &ProviderAnalyticsSource) -> (bool, bool, bool, Option<i64>) {
    let has_payload = source.usage.is_some()
        || source.model_usage.is_some()
        || source.costs.is_some()
        || source.profile.is_some()
        || source.credits.is_some()
        || source.banked_resets.is_some();
    (
        has_payload,
        !source.stale,
        !source.refreshing,
        source.observed_at_ms,
    )
}

fn retain_newer_model_usage(
    retained: &mut ProviderAnalyticsSource,
    alternative: &mut ProviderAnalyticsSource,
) {
    let quality = |source: &ProviderAnalyticsSource| {
        (
            source.model_usage.is_some(),
            !source
                .stale_areas
                .contains(&ProviderAnalyticsArea::ModelUsage),
            source.model_usage_observed_at_ms,
        )
    };
    if quality(alternative) > quality(retained) {
        retained.model_usage = alternative.model_usage.take();
        retained.model_usage_observed_at_ms = alternative.model_usage_observed_at_ms;
        retained
            .stale_areas
            .retain(|area| *area != ProviderAnalyticsArea::ModelUsage);
        if alternative
            .stale_areas
            .contains(&ProviderAnalyticsArea::ModelUsage)
        {
            retained.stale_areas.push(ProviderAnalyticsArea::ModelUsage);
        }
    }
}

fn metric_quality(source: &ProviderAnalyticsSource) -> (bool, bool, Option<i64>) {
    (!source.stale, !source.refreshing, source.observed_at_ms)
}

fn deduplicate_strings(values: &mut Vec<String>) {
    values.sort();
    values.dedup();
}
fn deduplicate_failures(values: &mut Vec<ProviderAnalyticsFailure>) {
    values.sort_by_key(|failure| (format!("{:?}", failure.area), failure.message.clone()));
    values.dedup_by(|a, b| a.area == b.area && a.message == b.message);
}

fn source_tag(kind: ProviderAnalyticsSourceKind) -> &'static str {
    match kind {
        ProviderAnalyticsSourceKind::ChatgptSubscription => "chatgpt",
        ProviderAnalyticsSourceKind::OpenAiOrganization => "openai",
        ProviderAnalyticsSourceKind::AnthropicOrganization => "anthropic",
    }
}

pub(super) fn aggregate_chatgpt_profiles(
    sources: &[ProviderAnalyticsSource],
) -> Result<ProviderAnalyticsChatgptProfileTotal, Error> {
    let mut profiles = BTreeMap::<
        String,
        (
            Option<(bool, bool, bool, Option<i64>)>,
            Option<crate::ProviderAccountProfile>,
        ),
    >::new();
    for source in sources
        .iter()
        .filter(|source| source.kind == ProviderAnalyticsSourceKind::ChatgptSubscription)
    {
        let Some(identity) = source
            .profile_identity_key
            .as_ref()
            .or(source.identity_key.as_ref())
        else {
            continue;
        };
        let entry = profiles.entry(identity.clone()).or_insert((None, None));
        let Some(profile) = source.profile.clone() else {
            continue;
        };
        let profile_is_stale = source.stale_areas.contains(&ProviderAnalyticsArea::Profile);
        let quality = (
            !profile_is_stale,
            !source.stale,
            !source.refreshing,
            source.profile_observed_at_ms.or(source.observed_at_ms),
        );
        if entry.0.is_none_or(|previous| quality > previous) {
            entry.0 = Some(quality);
            entry.1 = Some(profile);
        }
    }

    let mut lifetime_tokens = None;
    let mut lifetime_source_count = 0u32;
    let mut daily_reported_profile_count = 0u32;
    let mut daily = BTreeMap::<String, (u64, u32)>::new();
    for (_, profile) in profiles.values() {
        let Some(profile) = profile else { continue };
        if let Some(tokens) = profile.lifetime_tokens.filter(|value| *value >= 0) {
            lifetime_tokens = Some(checked_add(lifetime_tokens.unwrap_or(0), tokens as u64)?);
            lifetime_source_count += 1;
        }
        if let Some(buckets) = &profile.daily {
            daily_reported_profile_count += 1;
            for bucket in buckets {
                if bucket.tokens < 0 || bucket.date.is_empty() {
                    continue;
                }
                let value = daily.entry(bucket.date.clone()).or_default();
                value.0 = checked_add(value.0, bucket.tokens as u64)?;
                value.1 += 1;
            }
        }
    }
    Ok(ProviderAnalyticsChatgptProfileTotal {
        profile_count: u32::try_from(profiles.len()).unwrap_or(u32::MAX),
        profile_reported_count: u32::try_from(
            profiles
                .values()
                .filter(|(_, profile)| profile.is_some())
                .count(),
        )
        .unwrap_or(u32::MAX),
        lifetime_tokens,
        lifetime_source_count,
        daily_reported_profile_count,
        daily: daily
            .into_iter()
            .map(
                |(date, (tokens, source_count))| ProviderAnalyticsDailyTotal {
                    date,
                    tokens,
                    source_count,
                },
            )
            .collect(),
    })
}

pub(super) fn aggregate_organizations(
    sources: &[ProviderAnalyticsSource],
) -> Result<Vec<ProviderAnalyticsOrganizationTotal>, Error> {
    let mut organizations = BTreeMap::<String, Vec<&ProviderAnalyticsSource>>::new();
    for source in sources.iter().filter(|source| {
        matches!(
            source.kind,
            ProviderAnalyticsSourceKind::OpenAiOrganization
                | ProviderAnalyticsSourceKind::AnthropicOrganization
        ) && source.organization_id.is_some()
            && source.range_start_at_ms.is_some()
            && source.range_end_at_ms.is_some()
    }) {
        let service = source_tag(source.kind);
        let key = format!(
            "{service}:{}",
            source.organization_id.as_deref().unwrap_or_default()
        );
        organizations.entry(key).or_default().push(source);
    }

    let mut selected = Vec::new();
    for organization_sources in organizations.into_values() {
        let has_organization_total = organization_sources.iter().any(|source| {
            source.scope == ProviderAnalyticsScope::Organization
                && (source.usage.is_some() || source.costs.is_some())
        });
        let scope = if has_organization_total {
            ProviderAnalyticsScope::Organization
        } else if organization_sources.iter().any(|source| {
            matches!(
                source.scope,
                ProviderAnalyticsScope::Project | ProviderAnalyticsScope::Workspace
            ) && (source.usage.is_some() || source.costs.is_some())
        }) {
            organization_sources
                .iter()
                .find(|source| {
                    matches!(
                        source.scope,
                        ProviderAnalyticsScope::Project | ProviderAnalyticsScope::Workspace
                    ) && (source.usage.is_some() || source.costs.is_some())
                })
                .expect("child scope exists")
                .scope
        } else {
            ProviderAnalyticsScope::ApiKey
        };
        selected.extend(
            organization_sources
                .into_iter()
                .filter(|source| source.scope == scope),
        );
    }

    let mut groups =
        BTreeMap::<(String, i64, ProviderAnalyticsScope), Vec<&ProviderAnalyticsSource>>::new();
    for source in selected {
        let (Some(start), Some(_end)) = (source.range_start_at_ms, source.range_end_at_ms) else {
            continue;
        };
        groups
            .entry((source_tag(source.kind).into(), start, source.scope))
            .or_default()
            .push(source);
    }
    let mut output = Vec::new();
    for ((service, range_start_at_ms, scope), rows) in groups {
        let mut input_tokens = None;
        let mut output_tokens = None;
        let mut usage_source_count = 0u32;
        let mut costs = BTreeMap::<String, f64>::new();
        let mut cost_source_count = 0u32;
        let mut organization_ids = BTreeSet::new();
        let mut provider_ids = BTreeSet::new();
        let mut scope_ids = BTreeSet::new();
        let mut end_range = Vec::new();

        let mut logical_scopes = BTreeMap::<_, Vec<_>>::new();
        for source in &rows {
            let org = source.organization_id.as_deref();
            let scope_id = source.scope_id.as_deref();
            let unknown_child = (source.scope != ProviderAnalyticsScope::Organization
                && scope_id.is_none())
            .then_some(source.id.as_str());
            let scope_id = if source.scope == ProviderAnalyticsScope::Organization {
                None
            } else {
                scope_id
            };
            logical_scopes
                .entry((org, scope_id, unknown_child))
                .or_default()
                .push(*source);
        }
        let mut source_count = 0u32;
        for scope_rows in logical_scopes.into_values() {
            let best_usage = scope_rows
                .iter()
                .copied()
                .filter(|source| source.usage.is_some())
                .max_by_key(|source| metric_quality(source));
            let best_costs = scope_rows
                .iter()
                .copied()
                .filter(|source| source.costs.is_some())
                .max_by_key(|source| metric_quality(source));
            if best_usage.is_none() && best_costs.is_none() {
                continue;
            }
            source_count = source_count.saturating_add(1);
            for source in &scope_rows {
                if let Some(id) = &source.organization_id {
                    organization_ids.insert(id.clone());
                }
                provider_ids.extend(source.provider_ids.iter().cloned());
                if let Some(id) = &source.scope_id {
                    scope_ids.insert(id.clone());
                }
            }
            if let Some(source) = best_usage {
                let usage = source.usage.as_ref().expect("usage candidate");
                input_tokens = Some(checked_add(input_tokens.unwrap_or(0), usage.input_tokens)?);
                output_tokens = Some(checked_add(
                    output_tokens.unwrap_or(0),
                    usage.output_tokens,
                )?);
                usage_source_count = usage_source_count.saturating_add(1);
                if let Some(end) = source.range_end_at_ms {
                    end_range.push(end);
                }
            }
            if let Some(source) = best_costs {
                let source_costs = source.costs.as_ref().expect("cost candidate");
                cost_source_count = cost_source_count.saturating_add(1);
                for cost in source_costs {
                    if !cost.amount.is_finite() {
                        return Err(Error::invalid("提供商费用聚合无效"));
                    }
                    let currency = cost.currency.to_ascii_uppercase();
                    let amount = costs.entry(currency).or_default();
                    *amount += cost.amount;
                    if !amount.is_finite() {
                        return Err(Error::invalid("提供商费用聚合超出数值范围"));
                    }
                }
                if let Some(end) = source.range_end_at_ms {
                    end_range.push(end);
                }
            }
        }
        if source_count == 0 {
            continue;
        }
        end_range.sort_unstable();
        let range_end_min_at_ms = *end_range.first().expect("reported metric end range");
        let range_end_max_at_ms = *end_range.last().expect("reported metric end range");
        output.push(ProviderAnalyticsOrganizationTotal {
            services: vec![match service.as_str() {
                "openai" => BillingService::OpenAi,
                "anthropic" => BillingService::Anthropic,
                _ => unreachable!("known provider report service"),
            }],
            organization_ids: organization_ids.into_iter().collect(),
            provider_ids: provider_ids.into_iter().collect(),
            scope,
            scope_ids: scope_ids.into_iter().collect(),
            range_start_at_ms,
            range_end_at_ms: (range_end_min_at_ms == range_end_max_at_ms)
                .then_some(range_end_min_at_ms),
            range_end_min_at_ms,
            range_end_max_at_ms,
            range_is_heterogeneous: range_end_min_at_ms != range_end_max_at_ms,
            input_tokens,
            output_tokens,
            usage_source_count,
            source_count,
            costs: costs
                .into_iter()
                .map(|(currency, amount)| crate::BilledCost { amount, currency })
                .collect(),
            cost_source_count,
        });
    }
    Ok(output)
}

fn checked_add(left: u64, right: u64) -> Result<u64, Error> {
    left.checked_add(right)
        .ok_or_else(|| Error::invalid("提供商 Token 聚合超出数值范围"))
}

#[cfg(test)]
mod tests;

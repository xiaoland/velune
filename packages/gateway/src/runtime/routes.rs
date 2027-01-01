use super::GatewayError;
use crate::config::{
    ExecutionBackend, GatewayConfig, ModelRoute, Protocol, ProviderBudget, QuotaLimit,
};
use std::{collections::BTreeMap, sync::Arc};
use velune_ai::ProviderModelId;
use velune_ai_provider::config::{HttpEndpoint, HttpTarget, RequestProfile};

#[derive(Clone)]
pub(super) struct RouteTarget {
    pub(super) aggregate: bool,
    pub(super) reason: String,
    pub(super) route_key: String,
    pub(super) path: Vec<Arc<ModelRoute>>,
    pub(super) budget: Option<Arc<ProviderBudget>>,
    pub(super) quota_limits: Vec<QuotaLimit>,
    pub(super) context_window: Option<u32>,
    pub(super) max_output_tokens: Option<u32>,
    pub(super) request_parameters: std::collections::BTreeMap<String, String>,
    pub(super) provider_slot: usize,
    pub(super) model_slot: usize,
    pub(super) model: ProviderModelId,
    pub(super) protocol: Protocol,
    pub(super) endpoint: String,
    pub(super) config: Option<HttpTarget>,
    pub(super) execution_backend: ExecutionBackend,
    pub(super) request_profile: RequestProfile,
    pub(super) continuation_required: bool,
    pub(super) reference: String,
    pub(super) provider_id: String,
    pub(super) provider_name: String,
    pub(super) model_record_key: String,
}
pub(super) type Route = Arc<[RouteTarget]>;

fn direct_targets(
    config: &GatewayConfig,
) -> Result<BTreeMap<String, RouteTarget>, Box<dyn std::error::Error>> {
    let mut routes = BTreeMap::new();
    for (provider_slot, configured_provider) in config
        .providers
        .iter()
        .enumerate()
        .filter(|(_, provider)| provider.enabled)
    {
        for (model_slot, entry) in configured_provider.models.iter().enumerate() {
            let provider = configured_provider;
            let provider_config = match provider.execution_backend {
                ExecutionBackend::Http => Some(HttpTarget::new(
                    provider.protocol,
                    HttpEndpoint::parse(&provider.endpoint)?,
                    provider.request_profile,
                    provider.codex_client_version.as_deref(),
                )?),
                ExecutionBackend::ClaudeCli { .. } | ExecutionBackend::AcpCli => None,
            };
            let model = ProviderModelId::new(entry.provider_model_id.clone())?;
            routes.insert(
                entry.record_key.clone(),
                RouteTarget {
                    aggregate: false,
                    reason: String::new(),
                    route_key: entry.record_key.clone(),
                    path: Vec::new(),
                    budget: provider.budget.clone().map(Arc::new),
                    quota_limits: provider.quota_limits.clone(),
                    context_window: entry.context_window,
                    max_output_tokens: entry.max_output_tokens,
                    request_parameters: entry.request_parameters.clone(),
                    provider_slot: provider_slot + 1,
                    model_slot: model_slot + 1,
                    model,
                    protocol: provider.protocol,
                    endpoint: provider.endpoint.clone(),
                    config: provider_config,
                    execution_backend: provider.execution_backend.clone(),
                    request_profile: provider.request_profile,
                    continuation_required: false,
                    reference: provider
                        .credential_ref
                        .clone()
                        .unwrap_or_else(|| provider.id.clone()),
                    provider_id: provider.id.clone(),
                    provider_name: provider.name.clone(),
                    model_record_key: entry.record_key.clone(),
                },
            );
        }
    }
    Ok(routes)
}

fn logical_routes(
    config: &GatewayConfig,
    targets: &BTreeMap<String, RouteTarget>,
) -> BTreeMap<String, Route> {
    let mut logical = targets
        .iter()
        .map(|(key, target)| (key.clone(), Route::from([target.clone()])))
        .collect::<BTreeMap<_, _>>();
    let groups: BTreeMap<_, _> = config
        .routes
        .iter()
        .map(|r| (&r.record_key, Arc::new(r.clone())))
        .collect();
    for route in &config.routes {
        if !route.enabled {
            continue;
        }
        let mut members = Vec::new();
        let mut pending = vec![(&route.record_key, Vec::new())];
        while let Some((key, mut path)) = pending.pop() {
            if let Some(child) = groups.get(key).filter(|child| child.enabled) {
                path.push(child.clone());
                pending.extend(
                    child
                        .members
                        .iter()
                        .rev()
                        .map(|member| (member, path.clone())),
                );
            } else if let Some(existing) = targets.get(key) {
                let mut target = existing.clone();
                target.aggregate = true;
                target.route_key = route.record_key.clone();
                target.quota_limits = ModelRoute::effective_limits(
                    path.iter().map(Arc::as_ref),
                    &target.provider_id,
                    &target.quota_limits,
                );
                target.path = path;
                members.push(target);
            }
        }
        if !members.is_empty() {
            logical.insert(route.record_key.clone(), members.into());
        }
    }
    logical
}

pub(super) fn build_routes(
    config: &GatewayConfig,
    aliases: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, Route>, Box<dyn std::error::Error>> {
    let available_targets = direct_targets(config)?;
    let logical = logical_routes(config, &available_targets);
    let mut routes = BTreeMap::new();
    for (key, route) in &logical {
        routes.insert(format!("velune/model/{key}"), route.clone());
    }
    for (alias, logical_key) in aliases {
        let Some(target) = logical.get(logical_key).cloned() else {
            continue;
        };
        if routes.insert(alias.clone(), target).is_some() {
            return Err(Box::new(GatewayError("gateway binding identity collision")));
        }
    }
    Ok(routes)
}

pub fn preview_route(
    config: &GatewayConfig,
    key: &str,
    health: &crate::SchedulingState,
    source: &dyn crate::QuotaSource,
) -> Result<Vec<crate::scheduling::Decision>, &'static str> {
    config.validate()?;
    let routes = build_routes(config, &BTreeMap::new()).map_err(|_| "无法解析模型地址")?;
    let route = routes
        .get(&format!("velune/model/{key}"))
        .ok_or("找不到所选模型路由")?;
    let candidates: Vec<_> = route
        .iter()
        .map(|t| crate::scheduling::Candidate {
            provider: &t.provider_id,
            model: &t.model_record_key,
            model_id: t.model.as_str(),
            epoch: health.epoch(&config.id, &t.provider_id),
            limits: &t.quota_limits,
            path: &t.path,
            budget: t.budget.as_deref(),
        })
        .collect();
    let plan = health.plan(&config.id, None, &candidates, source, false);
    let mut result = plan.decisions;
    for (pos, i) in plan.order.iter().enumerate() {
        result[*i].rank = Some((pos + 1) as u32)
    }
    result.sort_by_key(|d| d.rank.unwrap_or(u32::MAX));
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_route_members_keep_their_own_client_versions() {
        let provider = |id, version| {
            json!({
                "id": id, "name": id, "protocol": "responsesV1", "executionBackend": "http",
                "requestProfile": "codexResponses", "endpoint": "https://chatgpt.com/backend-api/codex",
                "codexClientVersion": version, "quotaLimits": [],
                "models": [{"recordKey": id, "providerModelId": "gpt-6.2-sol", "nickname": ""}]
            })
        };
        let mut config: GatewayConfig = serde_json::from_value(json!({
            "id": "gateway", "name": "Gateway",
            "providers": [provider("a", "0.166.0"), provider("b", "0.167.0")],
            "routes": [{"recordKey": "both", "name": "Both", "members": ["b", "a"],
                "strategy": "order", "sticky": false, "weights": {}}]
        }))
        .unwrap();
        config.validate().unwrap();
        let routes = build_routes(&config, &BTreeMap::new()).unwrap();
        let versions = |key: &str| {
            routes[key]
                .iter()
                .map(|target| target.config.as_ref().unwrap().codex_client_version())
                .collect::<Vec<_>>()
        };
        assert_eq!(versions("velune/model/a"), [Some("0.166.0")]);
        assert_eq!(
            versions("velune/model/both"),
            [Some("0.167.0"), Some("0.166.0")]
        );

        let provider = &mut config.providers[0];
        provider.codex_client_version = None;
        assert!(config.validate().is_err());
        for version in ["0.166", "00.166.0", "0.166.0-alpha.1", "0.166.0\r\n"] {
            config.providers[0].codex_client_version = Some(version.into());
            assert!(config.validate().is_err(), "accepted {version:?}");
        }
        config.providers[0].codex_client_version = Some("0.166.0".into());
        config.providers[0].request_profile = RequestProfile::Native;
        assert!(config.validate().is_err());
    }
}

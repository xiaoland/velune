use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
pub use velune_ai::{
    CreditBudget, ModelRate, ModelRoute, Protocol, ProviderBudget, QuotaLimit, RoutePreference,
    RoutingStrategy,
};

use velune_ai_provider::config::HttpEndpoint;
pub use velune_ai_provider::config::RequestProfile;

pub(crate) const RESPONSES_STATE_FIELDS: [&str; 2] = ["previous_response_id", "conversation"];
pub(crate) const GEMINI_STATE_FIELDS: [&str; 4] = [
    "cachedContent",
    "cached_content",
    "continuationToken",
    "continuation_token",
];

fn is_route_owned_request_field(key: &str) -> bool {
    matches!(key, "model" | "stream")
        || RESPONSES_STATE_FIELDS.contains(&key)
        || GEMINI_STATE_FIELDS.contains(&key)
}

fn enabled_by_default() -> bool {
    true
}

fn is_enabled(value: &bool) -> bool {
    *value
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderModel {
    pub record_key: String,
    pub provider_model_id: String,
    pub nickname: String,
    pub icon: Option<String>,
    pub context_window: Option<u32>,
    pub max_output_tokens: Option<u32>,
    pub reasoning_levels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub request_parameters: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum ExecutionBackend {
    Http,
    ClaudeCli { binary: String },
    AcpCli,
}

impl ExecutionBackend {
    pub(crate) fn is_cli(&self) -> bool {
        matches!(self, Self::ClaudeCli { .. } | Self::AcpCli)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderDefinition {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub execution_backend: ExecutionBackend,
    pub request_profile: RequestProfile,
    pub endpoint: String,
    pub credential_ref: Option<String>,
    pub models: Vec<ProviderModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<velune_ai::ProviderBudget>,
    pub quota_limits: Vec<QuotaLimit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_client_version: Option<String>,
    #[serde(default = "enabled_by_default", skip_serializing_if = "is_enabled")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GatewayConfig {
    pub id: String,
    pub name: String,
    pub providers: Vec<ProviderDefinition>,
    pub routes: Vec<ModelRoute>,
}

impl GatewayConfig {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.id.is_empty() || self.name.is_empty() {
            return Err("gateway identity is required");
        }
        let mut models = BTreeSet::new();
        let mut providers = BTreeMap::new();
        for provider in &self.providers {
            if provider.id.is_empty()
                || provider.name.is_empty()
                || provider
                    .credential_ref
                    .as_deref()
                    .is_some_and(str::is_empty)
                || providers.insert(&provider.id, provider).is_some()
            {
                return Err("provider is unsupported or duplicated");
            }
            match &provider.execution_backend {
                ExecutionBackend::Http if provider.endpoint.is_empty() => {
                    return Err("HTTP backend requires an endpoint");
                }
                ExecutionBackend::ClaudeCli { binary }
                    if binary.trim().is_empty()
                        || binary.chars().any(char::is_control)
                        || !provider.endpoint.is_empty()
                        || provider.protocol != Protocol::Messages
                        || provider.request_profile != RequestProfile::Native =>
                {
                    return Err(
                        "Claude CLI requires a binary, Messages, native profile and no HTTP endpoint",
                    );
                }
                ExecutionBackend::AcpCli
                    if !provider.endpoint.is_empty()
                        || provider.protocol != Protocol::Messages
                        || provider.request_profile != RequestProfile::Native =>
                {
                    return Err("ACP CLI requires Messages, native profile and no HTTP endpoint");
                }
                _ => {}
            }
            provider
                .request_profile
                .check_codex_client_version(provider.codex_client_version.as_deref())
                .map_err(|error| error.0)?;
            if provider.request_profile != RequestProfile::Native {
                let endpoint = HttpEndpoint::parse(&provider.endpoint).map_err(|error| error.0)?;
                provider
                    .request_profile
                    .check_destination(provider.protocol, &endpoint)
                    .map_err(|error| error.0)?;
            }
            validate_quota_limits(&provider.quota_limits)?;
            if let Some(budget) = &provider.budget {
                if budget
                    .rates
                    .iter()
                    .any(|r| r.input_cents_per_million == 0 && r.output_cents_per_million == 0)
                {
                    return Err("零单价模型请显式标记为免费");
                }
                let mut ids = BTreeSet::new();
                for id in budget
                    .free_models
                    .iter()
                    .chain(budget.rates.iter().map(|r| &r.model_id))
                {
                    if !ids.insert(id)
                        || !provider.models.iter().any(|m| &m.provider_model_id == id)
                    {
                        return Err("预算中有重复或不存在的模型");
                    }
                }
                if let Some(credits) = &budget.credits {
                    if credits.balance_cents.is_some() != credits.as_of_ms.is_some()
                        || credits
                            .as_of_ms
                            .is_some_and(|t| t <= 0 || t > crate::analytics::now_ms())
                    {
                        return Err("请同时提供余额和有效的核对时间");
                    }
                    if credits
                        .expires_at_ms
                        .is_some_and(|end| credits.as_of_ms.is_none_or(|start| end <= start))
                    {
                        return Err("到期时间必须晚于手动余额的核对时间");
                    }
                    if credits.balance_cents.is_some()
                        && provider
                            .models
                            .iter()
                            .any(|m| !ids.contains(&m.provider_model_id))
                    {
                        return Err("估算余额需要为每个计费模型填写价格");
                    }
                }
            }
            for binding in &provider.models {
                if binding.record_key.is_empty()
                    || !models.insert(&binding.record_key)
                    || binding.provider_model_id.is_empty()
                    || binding.provider_model_id.chars().any(char::is_control)
                {
                    return Err("provider model binding is invalid");
                }
                validate_limits(binding.context_window, binding.max_output_tokens)?;
                if let Some(levels) = &binding.reasoning_levels {
                    let mut unique = BTreeSet::new();
                    if levels
                        .iter()
                        .any(|level| level.is_empty() || !unique.insert(level))
                    {
                        return Err("invalid reasoning declaration");
                    }
                }
                if binding
                    .request_parameters
                    .keys()
                    .any(|key| key.is_empty() || key.chars().any(char::is_control))
                    || binding
                        .request_parameters
                        .values()
                        .any(|value| value.chars().any(char::is_control))
                {
                    return Err("invalid request parameter declaration");
                }
                if binding
                    .request_parameters
                    .keys()
                    .any(|key| is_route_owned_request_field(key))
                {
                    return Err(
                        "model request parameters cannot set routing, streaming, or continuation fields",
                    );
                }
                if !binding.request_parameters.is_empty()
                    && !matches!(provider.execution_backend, ExecutionBackend::Http)
                {
                    return Err("request parameters require an HTTP execution backend");
                }
            }
        }
        for route in &self.routes {
            if !ModelRoute::valid_id(&route.record_key) || !models.insert(&route.record_key) {
                return Err("model route identity is invalid");
            }
        }
        let by_key: BTreeMap<_, _> = self.routes.iter().map(|r| (&r.record_key, r)).collect();
        for route in &self.routes {
            if route.strategy != RoutingStrategy::Smart && route.preference.is_some() {
                return Err("仅智能路由可指定偏好");
            }
            if route.standby.iter().collect::<BTreeSet<_>>().len() != route.standby.len()
                || route.standby.iter().any(|k| !route.members.contains(k))
            {
                return Err("后备成员无效");
            }
            if route.name.trim().is_empty() || route.members.is_empty() {
                return Err("model route needs a name and members");
            }
            if route.strategy == RoutingStrategy::Weight {
                if route.weights.len() != route.members.len()
                    || route
                        .members
                        .iter()
                        .any(|key| route.weights.get(key).is_none_or(|value| *value == 0))
                {
                    return Err("weighted route requires a positive weight for every member");
                }
            } else if !route.weights.is_empty() {
                return Err("weights only apply to weighted routes");
            }
            let mut members = BTreeSet::new();
            for key in &route.members {
                if !models.contains(key) {
                    return Err("model route member is not a provider model");
                }
                if !members.insert(key) {
                    return Err("model route member is duplicated");
                }
            }
        }
        for route in &self.routes {
            let mut pending = vec![(&route.record_key, 0)];
            let mut visited = BTreeSet::new();
            while let Some((key, depth)) = pending.pop() {
                if !visited.insert(key) {
                    return Err("路由存在循环引用或重复目标");
                }
                if let Some(child) = by_key.get(key) {
                    if depth >= 16 {
                        return Err("路由嵌套最多 16 层");
                    }
                    pending.extend(child.members.iter().map(|m| (m, depth + 1)));
                }
            }
            for (id, limits) in &route.quota_limits {
                if !self.providers.iter().any(|p| {
                    &p.id == id && p.models.iter().any(|m| visited.contains(&m.record_key))
                }) {
                    return Err("路由的限额必须属于成员提供商");
                }
                if limits.is_empty() {
                    return Err("请指定要覆盖的额度窗口，或移除此提供商的覆盖");
                }
                validate_quota_limits(limits)?;
            }
        }
        Ok(())
    }
    pub fn model(&self, key: &str) -> Option<&ProviderModel> {
        self.providers
            .iter()
            .flat_map(|p| &p.models)
            .find(|m| m.record_key == key)
    }
}

fn validate_quota_limits(limits: &[QuotaLimit]) -> Result<(), &'static str> {
    let mut windows = BTreeSet::new();
    if limits.iter().any(|limit| {
        limit.window_id.trim().is_empty()
            || limit.max_used_percent > 100
            || limit.daily_percent.is_some_and(|d| d == 0 || d > 100)
            || !windows.insert(&limit.window_id)
    }) {
        return Err("invalid provider quota limits");
    }
    Ok(())
}

fn validate_limits(context: Option<u32>, output: Option<u32>) -> Result<(), &'static str> {
    if context == Some(0) || output == Some(0) {
        return Err("invalid provider model limits");
    }
    Ok(())
}

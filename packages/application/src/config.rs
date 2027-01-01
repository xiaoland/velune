use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use velune_agent_runtime::model_projection::PiModelProjection;
pub use velune_application_api::config::*;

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
    pub request_parameters: Option<BTreeMap<String, String>>,
    pub pi_projection: Option<PiModelProjection>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderDefinition {
    pub id: String,
    pub name: String,
    pub protocol: Protocol,
    pub endpoint: String,
    pub execution_backend: ExecutionBackend,
    pub request_profile: RequestProfile,
    pub quota_source: ProviderQuotaSource,
    pub(crate) authentication: crate::provider_authentication::ProviderAuthentication,
    #[serde(default)]
    pub(crate) quota_authentication: crate::quota_authentication::QuotaAuthentication,
    #[serde(default)]
    pub(crate) billing: crate::billing::Configuration,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routes: Vec<ModelRoute>,
}

pub struct ResolvedProviderModel<'a> {
    provider: &'a ProviderDefinition,
    model: &'a ProviderModel,
}

impl<'a> ResolvedProviderModel<'a> {
    pub fn provider(&self) -> &'a ProviderDefinition {
        self.provider
    }

    pub fn model(&self) -> &'a ProviderModel {
        self.model
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConversationLink {
    pub id: String,
    pub segments: Vec<ConversationSegmentReference>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConversationSegmentReference {
    pub runtime_instance_id: String,
    pub runtime_type_id: RuntimeKind,
    pub native_conversation_id: String,
    pub cwd: Option<String>,
    pub cutoff: Option<ConversationCutoff>,
    pub handoff: Option<ConversationHandoff>,
    #[serde(default)]
    pub imported: Option<ConversationImport>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_message_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub message_origins: std::collections::BTreeMap<String, Vec<String>>,
    pub deleted: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConversationImport {
    pub prefix: ConversationCutoff,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_work_id: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConversationCutoff {
    pub message_count: u64,
    pub prefix_digest: String,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConversationHandoff {
    pub marker: String,
    pub payload_digest: String,
    pub user_message_ordinal: u64,
}

impl GatewayConfig {
    pub fn validate(&self) -> Result<(), &'static str> {
        let mut antigravity_targets = std::collections::BTreeSet::new();
        for provider in &self.providers {
            provider
                .authentication
                .validate_target(&provider.protocol, &provider.endpoint)?;
            provider.validate_composition()?;
            if let ExecutionBackend::AntigravityCli {
                ssh_destination, ..
            } = &provider.execution_backend
                && !antigravity_targets.insert(ssh_destination.as_deref())
            {
                return Err("同一个 Antigravity 执行目标只能在网关中绑定一次");
            }
            if provider.execution_backend != ExecutionBackend::Http {
                continue;
            }
            let endpoint = url::Url::parse(&provider.endpoint).map_err(|_| "提供商服务地址无效")?;
            if !matches!(endpoint.scheme(), "http" | "https")
                || endpoint.host_str().is_none()
                || !endpoint.username().is_empty()
                || endpoint.password().is_some()
                || endpoint.query().is_some()
                || endpoint.fragment().is_some()
            {
                return Err("提供商服务地址必须是没有认证信息、查询或片段的 HTTP(S) 地址");
            }
        }
        self.to_gateway_config()
            .map_err(|_| "gateway configuration encoding")?
            .validate()
    }

    pub(crate) fn authentication_revision(&self, key: &str) -> u64 {
        self.resolve_configured(key)
            .map_or(0, |resolved| resolved.provider.authentication.generation)
    }
    pub(crate) fn members(&self, key: &str) -> Vec<String> {
        self.member_paths(key)
            .into_iter()
            .map(|(key, _)| key)
            .collect()
    }
    pub(crate) fn member_paths<'a>(&'a self, key: &str) -> Vec<(String, Vec<&'a ModelRoute>)> {
        let mut pending = vec![(key, Vec::new())];
        let mut seen = std::collections::BTreeSet::new();
        let mut leaves = Vec::new();
        while let Some((key, mut path)) = pending.pop() {
            if !seen.insert(key) {
                continue;
            }
            if let Some(route) = self.route(key) {
                path.push(route);
                pending.extend(
                    route
                        .members
                        .iter()
                        .rev()
                        .map(|member| (member.as_str(), path.clone())),
                );
            } else {
                leaves.push((key.to_owned(), path));
            }
        }
        leaves
    }
    pub fn route(&self, key: &str) -> Option<&ModelRoute> {
        self.routes.iter().find(|route| route.record_key == key)
    }
    pub(crate) fn selectable_keys(&self) -> impl Iterator<Item = &str> {
        self.providers
            .iter()
            .flat_map(|p| &p.models)
            .map(|m| m.record_key.as_str())
            .chain(self.routes.iter().map(|r| r.record_key.as_str()))
    }
    pub(crate) fn prune_routes(&mut self) {
        loop {
            let keys = self
                .selectable_keys()
                .map(str::to_owned)
                .collect::<std::collections::BTreeSet<_>>();
            let before = self.routes.len();
            for r in &mut self.routes {
                r.members.retain(|k| keys.contains(k));
                r.weights.retain(|k, _| keys.contains(k));
                r.standby.retain(|k| keys.contains(k));
            }
            self.routes.retain(|r| !r.members.is_empty());
            if before == self.routes.len() {
                break;
            }
        }
        self.prune_route_limits(None);
    }
    pub(crate) fn prune_route_limits(&mut self, except: Option<&str>) {
        for i in 0..self.routes.len() {
            let route = &self.routes[i];
            if route.quota_limits.is_empty() || except == Some(route.record_key.as_str()) {
                continue;
            }
            let keys = self.members(&route.record_key);
            self.routes[i].quota_limits.retain(|id, _| {
                self.providers
                    .iter()
                    .any(|p| &p.id == id && p.models.iter().any(|m| keys.contains(&m.record_key)))
            });
        }
    }
    pub(crate) fn assign_record_keys(&mut self) {
        for model in self.providers.iter_mut().flat_map(|p| &mut p.models) {
            if model.record_key.is_empty() {
                model.record_key = crate::new_record_key();
            }
        }
        for route in &mut self.routes {
            if route.record_key.is_empty() {
                route.record_key = crate::new_record_key();
            }
        }
    }
    pub fn pi_binding_id(
        &self,
        model_record_key: &str,
        authentication_revision: u64,
    ) -> Result<String, &'static str> {
        let resolved = self.resolve_configured(model_record_key)?;
        let provider = resolved.provider();
        let binding = resolved.model();
        let identity = PiBindingIdentity {
            model_record_key,
            provider_id: provider.id.as_str(),
            protocol: provider.protocol.id(),
            execution_backend: &provider.execution_backend,
            request_profile: provider.request_profile,
            endpoint: provider.endpoint.as_str(),
            provider_model_id: binding.provider_model_id.as_str(),
            pi_projection: binding.pi_projection.as_ref(),
            authentication_generation: provider.authentication.generation,
            authentication_revision,
            context_window: binding.context_window,
            max_output_tokens: binding.max_output_tokens,
            reasoning_levels: binding.reasoning_levels.as_ref(),
            request_parameters: binding.request_parameters.as_ref(),
        };
        let canonical = serde_json::to_vec(&identity).map_err(|_| "binding identity encoding")?;
        let digest = Sha256::digest(canonical);
        if provider.protocol == Protocol::Gemini {
            let model_id = binding
                .provider_model_id
                .strip_prefix("models/")
                .unwrap_or(&binding.provider_model_id);
            let family_marker = match model_id.to_ascii_lowercase().as_str() {
                "gemini-flash-latest" | "gemini-flash-lite-latest" => "--gemini-3-flash",
                _ => "",
            };
            return Ok(format!("{model_id}{family_marker}--vln_{digest:x}"));
        }
        Ok(format!("vln_{digest:x}"))
    }

    pub fn resolve_dispatch(
        &self,
        model_record_key: &str,
    ) -> Result<ResolvedProviderModel<'_>, &'static str> {
        let summary = crate::GatewaySummary::from(self);
        let unavailable = |key: &str| {
            velune_application_api::managed_model_unavailability(
                &summary.providers,
                &summary.routes,
                key,
            )
        };
        use velune_application_api::ManagedModelUnavailableReason as Reason;
        match unavailable(model_record_key) {
            Some(Reason::ProviderDisabled) => return Err("provider is disabled"),
            Some(Reason::RouteDisabled) => return Err("model route is disabled"),
            Some(Reason::NoAvailableMembers) => return Err("model route has no available target"),
            Some(Reason::Missing) | None => {}
        }
        // A route may lead with a member whose provider is disabled.
        let keys = self.members(model_record_key);
        let key = keys
            .iter()
            .find(|key| unavailable(key).is_none())
            .or(keys.first())
            .ok_or("model route has no target")?;
        self.configured_member(key)
    }

    /// The model a key names, whether or not it may run now. Descriptions and stable
    /// identities use this; anything that starts a request uses `resolve_dispatch`.
    pub(crate) fn resolve_configured(
        &self,
        model_record_key: &str,
    ) -> Result<ResolvedProviderModel<'_>, &'static str> {
        let keys = self.members(model_record_key);
        self.configured_member(keys.first().ok_or("model route has no target")?)
    }

    fn configured_member(
        &self,
        model_record_key: &str,
    ) -> Result<ResolvedProviderModel<'_>, &'static str> {
        self.providers
            .iter()
            .find_map(|provider| {
                provider
                    .models
                    .iter()
                    .find(|model| model.record_key == model_record_key)
                    .map(|model| ResolvedProviderModel { provider, model })
            })
            .ok_or("provider model is not configured")
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PiBindingIdentity<'a> {
    model_record_key: &'a str,
    provider_id: &'a str,
    protocol: &'static str,
    execution_backend: &'a ExecutionBackend,
    request_profile: RequestProfile,
    endpoint: &'a str,
    provider_model_id: &'a str,
    pi_projection: Option<&'a PiModelProjection>,
    authentication_generation: u64,
    authentication_revision: u64,
    context_window: Option<u32>,
    max_output_tokens: Option<u32>,
    reasoning_levels: Option<&'a Vec<String>>,
    request_parameters: Option<&'a BTreeMap<String, String>>,
}

pub(crate) fn runtime_protocols(kind: RuntimeKind) -> Vec<Protocol> {
    velune_agent_runtime::version::variant(kind)
        .supported_protocols
        .to_vec()
}
pub(crate) fn runtime_ingress(kind: RuntimeKind, upstream: &Protocol) -> Option<Protocol> {
    let protocols = runtime_protocols(kind);
    protocols
        .iter()
        .find(|protocol| *protocol == upstream)
        .or_else(|| protocols.first())
        .cloned()
}

pub(crate) fn availability_neutral(gateways: &[GatewayConfig]) -> Vec<GatewayConfig> {
    let mut gateways = gateways.to_vec();
    for gateway in &mut gateways {
        for provider in &mut gateway.providers {
            provider.enabled = true;
        }
        for route in &mut gateway.routes {
            route.enabled = true;
        }
    }
    gateways
}

pub(crate) fn availability_only_change(previous: &[GatewayConfig], next: &[GatewayConfig]) -> bool {
    previous != next && availability_neutral(previous) == availability_neutral(next)
}

pub(crate) fn runtime_provider_protocols(kind: RuntimeKind) -> Vec<Protocol> {
    if runtime_protocols(kind).is_empty() {
        return Vec::new();
    }
    Protocol::ALL.to_vec()
}

impl GatewayConfig {
    pub fn to_gateway_config(&self) -> Result<velune_gateway::GatewayConfig, crate::Error> {
        Ok(velune_gateway::GatewayConfig {
            id: self.id.clone(),
            name: self.name.clone(),
            providers: self
                .providers
                .iter()
                .map(|p| {
                    Ok(velune_gateway::ProviderDefinition {
                        id: p.id.clone(),
                        name: p.name.clone(),
                        protocol: p.protocol,
                        endpoint: p.endpoint.clone(),
                        execution_backend: gateway_execution_backend(&p.execution_backend),
                        request_profile: gateway_request_profile(p.request_profile),
                        codex_client_version: p.codex_request_version().map(str::to_owned),
                        credential_ref: Some(p.credential_reference()),
                        budget: p.budget.clone(),
                        quota_limits: p.quota_limits.clone(),
                        models: p
                            .models
                            .iter()
                            .map(|m| velune_gateway::ProviderModel {
                                record_key: m.record_key.clone(),
                                nickname: m.nickname.clone(),
                                icon: m.icon.clone(),
                                provider_model_id: m.provider_model_id.clone(),
                                context_window: m.context_window,
                                max_output_tokens: m.max_output_tokens,
                                reasoning_levels: m.reasoning_levels.clone(),
                                request_parameters: m
                                    .request_parameters
                                    .clone()
                                    .unwrap_or_default(),
                            })
                            .collect(),
                        enabled: p.enabled,
                    })
                })
                .collect::<Result<Vec<_>, crate::Error>>()?,
            routes: self.routes.clone(),
        })
    }
}

/// Fields written by earlier versions (project membership and creation evidence)
/// are ignored on read and dropped on the next write.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConversationOrganization {
    #[serde(
        default,
        skip_serializing_if = "crate::local::agent_files::empty_origins"
    )]
    pub(crate) file_origins:
        std::cell::RefCell<BTreeMap<String, crate::local::agent_files::FileOrigin>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub generated_titles: BTreeMap<String, String>,
    pub read_baseline_unix_ms: i64,
    /// First activation of the attention model; failures before it are treated as settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention_baseline_unix_ms: Option<i64>,
    pub conversations: Vec<ConversationMarks>,
    pub projects: Vec<ProjectRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationMarks {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub dismissed_failures: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initiator: Option<velune_conversation::ConversationInitiator>,
    #[serde(rename = "conversationID")]
    pub conversation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_activity_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub marked_unread: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resolved_async_questions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}
impl ConversationMarks {
    pub fn is_empty(&self) -> bool {
        self.initiator.is_none()
            && self.pinned_at_unix_ms.is_none()
            && self.archived_at_unix_ms.is_none()
            && self.seen_activity_unix_ms.is_none()
            && !self.marked_unread
            && self.project.is_none()
            && self.resolved_async_questions.is_empty()
            && self.dismissed_failures.is_empty()
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectRecord {
    pub primary_folder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
}
impl ProjectRecord {
    pub fn all_folders(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.primary_folder.as_str()).chain(self.folders.iter().map(String::as_str))
    }
}
impl ProviderDefinition {
    pub(crate) fn effective_quota_source(&self) -> ProviderQuotaSource {
        use ProviderQuotaSource as Source;
        match (&self.execution_backend, self.quota_source) {
            (ExecutionBackend::AntigravityCli { .. }, Source::None) => Source::AntigravityCliUsage,
            (ExecutionBackend::DevinCli { .. }, Source::None) => Source::DevinCliUsage,
            (_, source) => source,
        }
    }

    pub(crate) fn credential_reference(&self) -> String {
        let (kind, binary, destination) = match &self.execution_backend {
            ExecutionBackend::AntigravityCli {
                binary,
                ssh_destination,
            } => ("antigravity", binary, ssh_destination),
            ExecutionBackend::DevinCli {
                binary,
                ssh_destination,
            } => ("devin", binary, ssh_destination),
            _ => return self.id.clone(),
        };
        let target = serde_json::to_vec(&(binary, destination)).expect("CLI target tuple");
        let digest = Sha256::digest(target);
        format!(
            "{kind}/{}/{digest:x}/{}",
            self.authentication.generation, self.id
        )
    }

    pub(crate) fn effective_codex_client_version(&self) -> &str {
        self.codex_client_version
            .as_deref()
            .unwrap_or(crate::default_codex_client_version())
    }

    pub(crate) fn codex_request_version(&self) -> Option<&str> {
        (self.request_profile == RequestProfile::CodexResponses)
            .then(|| self.effective_codex_client_version())
    }

    pub(crate) fn validate_composition(&self) -> Result<(), &'static str> {
        if let Some(version) = &self.codex_client_version {
            if self.request_profile != RequestProfile::CodexResponses {
                return Err("只有 Codex Responses 提供商支持设置 Codex 客户端版本");
            }
            if !velune_ai_provider::valid_codex_client_version(version) {
                return Err("Codex 客户端版本须为主版本.次版本.补丁版本");
            }
        }
        self.billing.validate(self)?;
        use crate::provider_authentication::ProviderAuthenticationSource as Auth;
        if !self
            .quota_authentication
            .valid(self.authentication.generation)
        {
            return Err("额度查询认证配置无效");
        }
        let source = self.authentication.source();
        if let crate::provider_authentication::AuthenticationMaterial::ClaudeCli {
            credential_id,
            ..
        } = &self.authentication.material
            && (credential_id.is_empty()
                || credential_id.len() > 128
                || !credential_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'))
        {
            return Err("CLI 认证引用无效");
        }
        if let crate::provider_authentication::AuthenticationMaterial::ClaudeCliLinked {
            login,
            config_dir,
            ..
        } = &self.authentication.material
            && (config_dir
                .as_deref()
                .is_some_and(|dir| !std::path::Path::new(dir).is_absolute() || dir.contains('\0'))
                || matches!(login, crate::provider_authentication::LinkedClaudeLogin::Runtime { instance_id } if instance_id.is_empty()))
        {
            return Err("沿用的 Claude Code 登录位置无效");
        }
        if self.request_profile == RequestProfile::KimiCoding
            && (self.execution_backend != ExecutionBackend::Http
                || self.protocol != Protocol::Messages
                || source != Auth::ApiKey
                || kimi_region(&self.endpoint).is_none())
        {
            return Err("Kimi Coding 请求需要 HTTP、Messages、API key 与官方 Coding 地址");
        }
        if self.quota_source == ProviderQuotaSource::KimiUsage
            && (self.execution_backend != ExecutionBackend::Http
                || source != Auth::ApiKey
                || kimi_quota_region(&self.endpoint).is_none())
        {
            return Err("Kimi Coding 额度查询需要 HTTP、API key 与官方 Coding 地址");
        }
        if self.request_profile == RequestProfile::ArkCoding
            && (self.execution_backend != ExecutionBackend::Http
                || source != Auth::ApiKey
                || !ark_endpoint(&self.endpoint, &self.protocol))
        {
            return Err("ARK Coding 请求需要 HTTP、API key 与官方 Coding 地址");
        }
        if self.quota_source == ProviderQuotaSource::ArkCodingUsage
            && (self.execution_backend != ExecutionBackend::Http
                || source != Auth::ApiKey
                || !ark_endpoint(&self.endpoint, &self.protocol))
        {
            return Err("ARK Coding 额度查询需要 HTTP、API key 与官方 Coding 地址");
        }
        if self.quota_source == ProviderQuotaSource::ApiAccount
            && (self.execution_backend != ExecutionBackend::Http
                || source != Auth::ApiKey
                || velune_application_api::api_account_service(&self.endpoint).is_none())
        {
            return Err("官方账户额度需要 HTTP、API key 与支持的官方服务地址");
        }
        match &self.execution_backend {
            ExecutionBackend::Http => {
                if source == Auth::ClaudeCli {
                    return Err("Claude CLI 认证必须由 Claude CLI 执行后端消费");
                }
                if source == Auth::DevinCli {
                    return Err("Devin 订阅只能通过 Devin CLI 调用。");
                }
                if source == Auth::AntigravityCli {
                    return Err("Antigravity CLI 登录必须绑定到 Antigravity CLI 执行后端");
                }
                if source == Auth::CodexOAuth
                    && self.request_profile != RequestProfile::CodexResponses
                {
                    return Err("Codex OAuth 必须显式选择 Codex Responses 请求配置");
                }
                if self.request_profile == RequestProfile::CodexResponses
                    && source != Auth::CodexOAuth
                {
                    return Err("Codex Responses 请求配置需要 Codex OAuth 认证");
                }
            }
            ExecutionBackend::ClaudeCli { binary } => {
                if !std::path::Path::new(binary).is_absolute() || binary.contains('\0') {
                    return Err("Claude CLI 可执行文件必须是绝对路径");
                }
                if source != Auth::ClaudeCli
                    || self.protocol != Protocol::Messages
                    || self.request_profile != RequestProfile::Native
                    || !self.endpoint.is_empty()
                {
                    return Err(
                        "Claude CLI 必须组合 Messages、Native、Claude CLI 认证和空 HTTP 地址",
                    );
                }
            }
            ExecutionBackend::AntigravityCli {
                binary,
                ssh_destination,
            } => {
                crate::acp_subscription::validate_target(binary, ssh_destination.as_deref())?;
                if source != Auth::AntigravityCli
                    || self.protocol != Protocol::Messages
                    || self.request_profile != RequestProfile::Native
                    || !self.endpoint.is_empty()
                    || !matches!(
                        self.quota_source,
                        ProviderQuotaSource::None | ProviderQuotaSource::AntigravityCliUsage
                    )
                {
                    return Err(
                        "Antigravity CLI 需要 Messages、Native 和 CLI 登录绑定，只支持其自带额度查询，服务地址须留空",
                    );
                }
            }
            ExecutionBackend::DevinCli {
                binary,
                ssh_destination,
            } => {
                crate::acp_subscription::validate_target(binary, ssh_destination.as_deref())?;
                if source != Auth::DevinCli
                    || self.protocol != Protocol::Messages
                    || self.request_profile != RequestProfile::Native
                    || !self.endpoint.is_empty()
                    || self.effective_quota_source() != ProviderQuotaSource::DevinCliUsage
                {
                    return Err(
                        "Devin 订阅使用 Messages、Devin CLI 登录和订阅额度，服务地址须留空。",
                    );
                }
            }
        }
        match self.quota_source {
            ProviderQuotaSource::CodexUsage if source != Auth::CodexOAuth => {
                Err("Codex 额度来源需要 Codex OAuth 认证")
            }
            ProviderQuotaSource::ClaudeCliUsage if source != Auth::ClaudeCli => {
                Err("Claude CLI 额度来源需要 Claude CLI 认证")
            }
            ProviderQuotaSource::DevinCliUsage if source != Auth::DevinCli => {
                Err("Devin 订阅使用 Messages、Devin CLI 登录和订阅额度，服务地址须留空。")
            }
            ProviderQuotaSource::AntigravityCliUsage if source != Auth::AntigravityCli => {
                Err("Antigravity CLI 额度只支持 Antigravity 订阅")
            }
            _ => Ok(()),
        }
    }
}

impl From<&ProviderModel> for velune_application_api::ProviderModel {
    fn from(model: &ProviderModel) -> Self {
        Self {
            record_key: model.record_key.clone(),
            provider_model_id: model.provider_model_id.clone(),
            nickname: model.nickname.clone(),
            icon: model.icon.clone(),
            context_window: model.context_window,
            max_output_tokens: model.max_output_tokens,
            reasoning_levels: model.reasoning_levels.clone(),
            request_parameters: model.request_parameters.clone(),
        }
    }
}
impl From<velune_application_api::ProviderModel> for ProviderModel {
    fn from(model: velune_application_api::ProviderModel) -> Self {
        Self {
            record_key: model.record_key,
            provider_model_id: model.provider_model_id,
            nickname: model.nickname,
            icon: model.icon,
            context_window: model.context_window,
            max_output_tokens: model.max_output_tokens,
            reasoning_levels: model.reasoning_levels,
            request_parameters: model.request_parameters,
            pi_projection: None,
        }
    }
}
pub(crate) fn gateway_execution_backend(
    value: &ExecutionBackend,
) -> velune_gateway::ExecutionBackend {
    match value {
        ExecutionBackend::Http => velune_gateway::ExecutionBackend::Http,
        ExecutionBackend::ClaudeCli { binary } => velune_gateway::ExecutionBackend::ClaudeCli {
            binary: binary.clone(),
        },
        ExecutionBackend::AntigravityCli { .. } | ExecutionBackend::DevinCli { .. } => {
            velune_gateway::ExecutionBackend::AcpCli
        }
    }
}
pub(crate) fn gateway_request_profile(value: RequestProfile) -> velune_gateway::RequestProfile {
    match value {
        RequestProfile::Native => velune_gateway::RequestProfile::Native,
        RequestProfile::CodexResponses => velune_gateway::RequestProfile::CodexResponses,
        RequestProfile::KimiCoding => velune_gateway::RequestProfile::KimiCoding,
        RequestProfile::ArkCoding => velune_gateway::RequestProfile::ArkCoding,
    }
}
pub(crate) fn kimi_region(endpoint: &str) -> Option<&'static str> {
    match endpoint {
        "https://api.kimi.com/coding/" | "https://api.kimi.com/coding" => Some("mainland-cn"),
        "https://api.kimi.ai/coding/" | "https://api.kimi.ai/coding" => Some("global"),
        _ => None,
    }
}

pub(crate) fn kimi_quota_region(endpoint: &str) -> Option<&'static str> {
    kimi_region(endpoint).or_else(|| {
        endpoint
            .trim_end_matches('/')
            .strip_suffix("/v1")
            .and_then(kimi_region)
    })
}

pub(crate) fn ark_endpoint(endpoint: &str, protocol: &Protocol) -> bool {
    endpoint.trim_end_matches('/')
        == match protocol {
            Protocol::Messages => "https://ark.cn-beijing.volces.com/api/coding",
            _ => "https://ark.cn-beijing.volces.com/api/coding/v3",
        }
}

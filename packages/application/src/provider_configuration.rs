use crate::{
    Error, GatewaySummary, ProviderDraft, ProviderSummary, config::*, provider_authentication::*,
};

#[allow(
    clippy::large_enum_variant,
    reason = "Single short-lived settings mutation, passed by reference during validation"
)]
pub(crate) enum ProviderEdit {
    Save {
        provider: ProviderDraft,
        authentication: AuthenticationEdit,
        quota_authentication: Option<crate::QuotaAuthenticationEdit>,
    },
    Delete {
        provider_id: String,
    },
    SaveRoute {
        route: ModelRoute,
    },
    MoveQuotaLimit {
        provider_id: String,
        route_id: String,
        window_id: String,
        to_route: bool,
    },
    DeleteRoute {
        route_record_key: String,
    },
}

pub(crate) fn draft_from_provider(provider: &ProviderDefinition) -> crate::ProviderDraft {
    crate::ProviderDraft {
        id: provider.id.clone(),
        name: provider.name.clone(),
        protocol: provider.protocol,
        endpoint: provider.endpoint.clone(),
        execution_backend: provider.execution_backend.clone(),
        request_profile: provider.request_profile,
        authentication_source: provider.authentication.source(),
        quota_source: provider.quota_source,
        models: provider.models.iter().map(Into::into).collect(),
        budget: provider.budget.clone(),
        quota_limits: provider.quota_limits.clone(),
        codex_client_version: provider.codex_client_version.clone(),
        enabled: provider.enabled,
    }
}

pub(crate) fn availability_only_save(
    gateways: &[GatewayConfig],
    gateway_id: &str,
    edit: &ProviderEdit,
) -> bool {
    let Some(gateway) = gateways.iter().find(|gateway| gateway.id == gateway_id) else {
        return false;
    };
    match edit {
        ProviderEdit::Save {
            provider,
            authentication: crate::AuthenticationEdit::Keep,
            quota_authentication: None,
        } => {
            let Some(existing) = gateway.providers.iter().find(|item| item.id == provider.id)
            else {
                return false;
            };
            let mut expected = draft_from_provider(existing);
            expected.enabled = provider.enabled;
            expected == *provider
        }
        ProviderEdit::SaveRoute { route } => {
            let Some(existing) = gateway
                .routes
                .iter()
                .find(|item| item.record_key == route.record_key)
            else {
                return false;
            };
            let mut expected = existing.clone();
            expected.enabled = route.enabled;
            expected == *route
        }
        _ => false,
    }
}

pub(crate) fn edit_provider(
    gateways: &mut Vec<GatewayConfig>,
    gateway_id: &str,
    edit: ProviderEdit,
    link: &dyn Fn(&LinkedClaudeLogin) -> Result<Option<String>, Error>,
) -> Result<(), Error> {
    let index = match gateways.iter().position(|g| g.id == gateway_id) {
        Some(i) => i,
        None if gateway_id == "default" && matches!(edit, ProviderEdit::Save { .. }) => {
            gateways.push(GatewayConfig {
                id: gateway_id.into(),
                name: "默认网关".into(),
                providers: Vec::new(),
                routes: Vec::new(),
            });
            gateways.len() - 1
        }
        None => return Err(Error::not_found("网关", gateway_id)),
    };
    let gateway = &mut gateways[index];
    match edit {
        ProviderEdit::Save {
            provider: mut draft,
            authentication: edit,
            quota_authentication: quota_edit,
        } => {
            if cfg!(windows)
                && matches!(
                    &draft.execution_backend,
                    ExecutionBackend::AntigravityCli {
                        ssh_destination: Some(_),
                        ..
                    }
                )
            {
                return Err(Error::invalid(crate::antigravity_cli::SSH_UNSUPPORTED));
            }
            if draft.authentication_source == ProviderAuthenticationSource::DevinCli
                && !matches!(edit, AuthenticationEdit::Keep)
            {
                return Err(Error::invalid("请使用 devin auth login 管理 Devin 账户。"));
            }
            if draft.authentication_source == ProviderAuthenticationSource::AntigravityCli
                && matches!(edit, AuthenticationEdit::Clear)
            {
                return Err(Error::invalid(
                    "Antigravity 登录由官方 agy 管理，可删除此提供商来解除绑定",
                ));
            }
            if draft.id.is_empty() {
                draft.id = crate::new_record_key();
            }
            let previous = gateway.providers.iter().find(|p| p.id == draft.id);
            let target_changed = previous.is_some_and(|p| {
                p.endpoint != draft.endpoint
                    || p.protocol != draft.protocol
                    || p.request_profile != draft.request_profile
                    || p.quota_source != draft.quota_source
            });
            let mut authentication = previous
                .map(|p| p.authentication.clone())
                .unwrap_or_default();
            let source_changed = authentication.source() != draft.authentication_source;
            let reset = source_changed || matches!(edit, AuthenticationEdit::Clear);
            if reset {
                authentication.material = match draft.authentication_source {
                    ProviderAuthenticationSource::None => AuthenticationMaterial::None,
                    ProviderAuthenticationSource::ApiKey => AuthenticationMaterial::ApiKey {
                        value: String::new(),
                    },
                    ProviderAuthenticationSource::CodexOAuth => {
                        AuthenticationMaterial::CodexSubscription {
                            credential_id: crate::new_record_key(),
                            configured: false,
                        }
                    }
                    ProviderAuthenticationSource::ClaudeCli => AuthenticationMaterial::ClaudeCli {
                        credential_id: crate::new_record_key(),
                        configured: false,
                        account_label: None,
                        identity: None,
                    },
                    ProviderAuthenticationSource::DevinCli => AuthenticationMaterial::DevinCli,
                    ProviderAuthenticationSource::AntigravityCli => {
                        AuthenticationMaterial::AntigravityCli
                    }
                    ProviderAuthenticationSource::RuntimeProvider => {
                        return Err(Error::invalid("运行时认证来源只能由提供商导入建立"));
                    }
                };
            }
            let changed = reset
                || (matches!(
                    authentication.material,
                    AuthenticationMaterial::AntigravityCli | AuthenticationMaterial::DevinCli
                ) && previous.is_some_and(|p| p.execution_backend != draft.execution_backend))
                || (target_changed
                    && matches!(
                        authentication.material,
                        AuthenticationMaterial::ApiKey { .. }
                    ))
                || matches!(
                    edit,
                    AuthenticationEdit::SetApiKey { .. }
                        | AuthenticationEdit::UseClaudeCodeLogin { .. }
                );
            if let AuthenticationEdit::UseClaudeCodeLogin { login } = &edit {
                if draft.authentication_source != ProviderAuthenticationSource::ClaudeCli {
                    return Err(Error::invalid("只有 Claude Code 订阅可以沿用既有登录"));
                }
                authentication.material = AuthenticationMaterial::ClaudeCliLinked {
                    config_dir: link(login)?,
                    login: login.clone(),
                    configured: false,
                    account_label: None,
                    identity: None,
                };
            }
            if let AuthenticationEdit::SetApiKey { value } = edit {
                if draft.authentication_source != ProviderAuthenticationSource::ApiKey
                    || value.trim().is_empty()
                    || value.chars().any(char::is_control)
                {
                    return Err(Error::invalid("API key 来源或内容无效"));
                }
                authentication.material = AuthenticationMaterial::ApiKey { value };
            }
            if changed {
                authentication.generation = authentication
                    .generation
                    .checked_add(1)
                    .ok_or_else(|| Error::invalid("无法记录这次认证状态更新"))?;
            }
            let mut quota_authentication = previous
                .map(|p| p.quota_authentication.clone())
                .unwrap_or_default();
            if draft.quota_source == ProviderQuotaSource::ArkCodingUsage {
                quota_authentication.apply(quota_edit, authentication.generation, matches!(&authentication.material, AuthenticationMaterial::ApiKey { value } if !value.is_empty()), target_changed)?;
            } else if quota_edit
                .as_ref()
                .is_some_and(|edit| !matches!(edit, crate::QuotaAuthenticationEdit::Clear))
            {
                return Err(Error::invalid("此额度来源不接受新的独立额度查询认证"));
            } else {
                quota_authentication.apply(
                    quota_edit,
                    authentication.generation,
                    false,
                    target_changed,
                )?;
            }
            let models = draft
                .models
                .into_iter()
                .map(|model| {
                    let projection = previous
                        .filter(|p| p.protocol == draft.protocol)
                        .and_then(|p| {
                            p.models.iter().find(|old| {
                                old.record_key == model.record_key
                                    && old.provider_model_id == model.provider_model_id
                            })
                        })
                        .and_then(|old| old.pi_projection.clone());
                    let mut stored: ProviderModel = model.into();
                    stored.pi_projection = projection;
                    stored
                })
                .collect();
            let mut provider = ProviderDefinition {
                id: draft.id.clone(),
                name: draft.name,
                protocol: draft.protocol,
                endpoint: draft.endpoint,
                execution_backend: draft.execution_backend,
                request_profile: draft.request_profile,
                quota_source: draft.quota_source,
                authentication,
                quota_authentication,
                billing: previous.map(|p| p.billing.clone()).unwrap_or_default(),
                models,
                budget: draft.budget,
                quota_limits: draft.quota_limits,
                codex_client_version: draft
                    .codex_client_version
                    .as_deref()
                    .map(str::trim)
                    .filter(|version| !version.is_empty())
                    .map(str::to_owned),
                enabled: draft.enabled,
            };
            if provider.billing.settings.as_ref().is_some_and(|settings| {
                crate::billing::supported(&provider) != Some(settings.service)
            }) {
                provider.billing = Default::default();
            }
            gateway.providers.retain(|p| p.id != draft.id);
            gateway.providers.push(provider);
            gateway.assign_record_keys();
            gateway.prune_routes();
            gateway.validate().map_err(|error| Error::invalid(error))?;
        }
        ProviderEdit::Delete { provider_id } => {
            if !gateway.providers.iter().any(|p| p.id == provider_id) {
                return Err(Error::not_found("提供商", &provider_id));
            }
            gateway.providers.retain(|p| p.id != provider_id);
            gateway.prune_routes();
        }
        ProviderEdit::SaveRoute { mut route } => {
            if route.name.trim().is_empty() {
                return Err(Error::rejected_input("路由名称", "路由名称不能为空"));
            }
            if route.members.is_empty() {
                return Err(Error::invalid("路由至少需要一个模型"));
            }
            if route.record_key.is_empty() {
                route.record_key = crate::new_record_key();
            }
            let edited = route.record_key.clone();
            match gateway
                .routes
                .iter_mut()
                .find(|r| r.record_key == route.record_key)
            {
                Some(existing) => *existing = route,
                None => gateway.routes.push(route),
            }
            gateway.prune_route_limits(Some(&edited));
            gateway.validate().map_err(|error| {
                Error::invalid(match error {
                    "model route identity is invalid" => {
                        "路由 ID 只能包含 ASCII 字母、数字、点、连字符和下划线，且不能重复"
                    }
                    "model route member is duplicated" => "路由中的模型不能重复",
                    "model route member is not a provider model" => "路由中的模型已不存在",
                    other => other,
                })
            })?;
        }
        ProviderEdit::MoveQuotaLimit {
            provider_id,
            route_id,
            window_id,
            to_route,
        } => {
            let provider = gateway
                .providers
                .iter_mut()
                .find(|p| p.id == provider_id)
                .ok_or_else(|| Error::not_found("提供商", &provider_id))?;
            let route = gateway
                .routes
                .iter_mut()
                .find(|r| r.record_key == route_id)
                .ok_or_else(|| Error::not_found("模型路由", &route_id))?;
            let defaults = &mut provider.quota_limits;
            let overrides = route.quota_limits.entry(provider_id.clone()).or_default();
            let (source, target) = if to_route {
                (defaults, overrides)
            } else {
                (overrides, defaults)
            };
            let pos = source
                .iter()
                .position(|limit| limit.window_id == window_id)
                .ok_or_else(|| Error::invalid("来源没有这个窗口的限额"))?;
            if target.iter().any(|limit| limit.window_id == window_id) {
                return Err(Error::invalid("目标已设置同一窗口的限额，请先核对两条规则"));
            }
            target.push(source.remove(pos));
            if !to_route && source.is_empty() {
                route.quota_limits.remove(&provider_id);
            }
            gateway.validate().map_err(Error::invalid)?;
        }
        ProviderEdit::DeleteRoute { route_record_key } => {
            if !gateway
                .routes
                .iter()
                .any(|r| r.record_key == route_record_key)
            {
                return Err(Error::invalid("找不到所选模型路由"));
            }
            gateway.routes.retain(|r| r.record_key != route_record_key);
            gateway.prune_routes();
        }
    }
    validate_ark_bindings(gateways)?;
    Ok(())
}
fn validate_ark_bindings(gateways: &[GatewayConfig]) -> Result<(), Error> {
    let mut keys = std::collections::BTreeSet::new();
    let mut query_keys = std::collections::BTreeSet::new();
    for provider in gateways
        .iter()
        .flat_map(|g| &g.providers)
        .filter(|p| p.request_profile == RequestProfile::ArkCoding)
    {
        if let AuthenticationMaterial::ApiKey { value } = &provider.authentication.material
            && !value.is_empty()
            && !keys.insert(value.as_str())
        {
            return Err(Error::invalid("相同的 ARK 模型 Key 已配置到另一个提供商"));
        }
        if let Some(key) = provider.quota_authentication.access_key()
            && !query_keys.insert(key.id.as_str())
        {
            return Err(Error::invalid(
                "相同的 ARK 查询凭据已关联另一个提供商；同一订阅只配置一个实例",
            ));
        }
    }
    Ok(())
}
pub(crate) fn save_template(
    templates: &mut Vec<ModelTemplate>,
    mut template: ModelTemplate,
) -> Result<(), Error> {
    if template.name.trim().is_empty() {
        return Err(Error::rejected_input("模板名称", "模板名称不能为空"));
    }
    if template.id.is_empty() {
        template.id = crate::new_record_key();
    }
    validate_template(&template)?;
    templates.retain(|t| t.id != template.id);
    templates.push(template);
    Ok(())
}
pub(crate) fn validate_template(template: &ModelTemplate) -> Result<(), Error> {
    if template.context_window == Some(0) || template.max_output_tokens == Some(0) {
        return Err(Error::invalid("模板能力参数无效"));
    }
    if let Some(levels) = &template.reasoning_levels {
        let mut seen = std::collections::BTreeSet::new();
        if levels
            .iter()
            .any(|l| l.is_empty() || l.chars().any(char::is_control) || !seen.insert(l))
        {
            return Err(Error::invalid("模板推理等级无效"));
        }
    }
    Ok(())
}
pub(crate) fn summaries(gateways: &[GatewayConfig]) -> Vec<GatewaySummary> {
    gateways.iter().map(GatewaySummary::from).collect()
}

#[cfg(test)]
mod antigravity_tests;
#[cfg(all(test, unix))]
mod devin_tests;

impl From<&GatewayConfig> for GatewaySummary {
    fn from(g: &GatewayConfig) -> Self {
        Self {
            id: g.id.clone(),
            name: g.name.clone(),
            providers: g
                .providers
                .iter()
                .map(|p| ProviderSummary {
                    id: p.id.clone(),
                    name: p.name.clone(),
                    protocol: p.protocol,
                    endpoint: p.endpoint.clone(),
                    execution_backend: p.execution_backend.clone(),
                    request_profile: p.request_profile,
                    authentication_source: p.authentication.source(),
                    quota_source: p.effective_quota_source(),
                    authentication_generations: Some(crate::ProviderAuthenticationGenerations {
                        model: p.authentication.generation,
                        quota: p.quota_authentication.generation,
                    }),
                    quota_authentication: p
                        .quota_authentication
                        .description(p.authentication.generation),
                    authentication: {
                        let mut description = p.authentication.description();
                        if p.request_profile == crate::config::RequestProfile::KimiCoding
                            || p.quota_source == ProviderQuotaSource::KimiUsage
                        {
                            description.disclosure =
                                Some(crate::SubscriptionDisclosure::kimi_coding_plan());
                        }
                        if p.request_profile == crate::config::RequestProfile::ArkCoding
                            || p.quota_source == ProviderQuotaSource::ArkCodingUsage
                        {
                            description.disclosure =
                                Some(crate::SubscriptionDisclosure::ark_coding_plan());
                        }
                        description
                    },
                    budget: p.budget.clone(),
                    quota_limits: p.quota_limits.clone(),
                    models: p.models.iter().map(Into::into).collect(),
                    codex_client_version: p.codex_client_version.clone(),
                    enabled: p.enabled,
                })
                .collect(),
            routes: g.routes.clone(),
        }
    }
}

#[cfg(test)]
mod codex_client_version_tests;

#[cfg(test)]
mod quota_composition_tests;

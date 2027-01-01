mod quota;
use super::*;
use crate::{Command, ProviderDraft};
use serde_json::{Value, json};
use velune_application_api::ProviderModel;
use velune_application_api::{AgentHarnessInput, HarnessHomePolicy, HarnessRuntimeBinding};
use velune_mcp::{self as api, Code, Error, Object, Reference, Result};

pub(crate) const SECTIONS: &[&str] = &[
    "outline_presentation",
    "linked_conversation_opening",
    "usage_display",
    "context_usage_display",
    "status_line",
];

pub(crate) fn remote_unavailable() -> Error {
    Error::new(Code::Unavailable, "远控服务尚未启动")
}

pub(crate) fn remote_section(
    bridge: Option<&dyn crate::RemoteConfigBridge>,
    device: &str,
    section: api::RemoteSettingsSection,
) -> Result<Value> {
    let mut value = bridge.ok_or_else(remote_unavailable)?.read(section)?;
    value["ref"] = json!(Reference::new(device, Object::Config(section.name().into())).to_string());
    value["section"] = json!(section.name());
    Ok(value)
}

pub(crate) fn missing() -> Error {
    Error::new(Code::NotFound, "没有这个配置对象")
}

pub(crate) fn invalid() -> Error {
    Error::new(Code::InvalidArgument, "配置类型、引用或参数无效")
}

pub(crate) fn endpoint_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

pub(crate) fn provider_identity(id: &str) -> (&str, &str) {
    id.split_once('/').unwrap_or(("default", id))
}

fn provider_key(gateway: &str, id: &str) -> String {
    if gateway == "default" {
        id.into()
    } else {
        format!("{gateway}/{id}")
    }
}

fn model_records(models: Vec<String>) -> Result<Vec<ProviderModel>> {
    let mut seen = BTreeSet::new();
    models
        .into_iter()
        .map(|model| {
            if model.trim().is_empty() || !seen.insert(model.clone()) {
                return Err(invalid());
            }
            Ok(ProviderModel {
                record_key: crate::new_record_key(),
                provider_model_id: model,
                nickname: String::new(),
                icon: None,
                context_window: None,
                max_output_tokens: None,
                reasoning_levels: None,
                request_parameters: None,
            })
        })
        .collect()
}

fn route_command(key: &str, spec: velune_ai::RouteSpec) -> Result<Command> {
    let (gateway, id) = provider_identity(key);
    if !velune_gateway::ModelRoute::valid_id(id) {
        return Err(invalid());
    }
    Ok(Command::SaveModelRoute {
        gateway_id: gateway.into(),
        route: spec.with_id(id.into()),
    })
}
pub(crate) fn create(object: Object, value: api::NewConfiguration) -> Result<Command> {
    match (object, value) {
        (Object::Route(key), api::NewConfiguration::Route { route }) => route_command(&key, route),
        (
            Object::Runtime(id),
            api::NewConfiguration::Harness {
                name,
                adapter,
                environment,
                gateway,
                binary,
                node_binary,
                agent_directory,
            },
        ) => {
            let kind = RuntimeKind::ALL
                .into_iter()
                .find(|kind| kind.id() == adapter)
                .ok_or_else(invalid)?;
            let mut settings = BTreeMap::from([("binary".into(), binary)]);
            edit_paths(&mut settings, None, node_binary, agent_directory);
            Ok(Command::UpsertAgentHarness {
                harness: AgentHarnessInput {
                    id,
                    name,
                    enabled: true,
                    type_id: kind,
                    gateway_id: gateway.unwrap_or_else(|| "default".into()),
                    runtime_id: environment,
                    home: HarnessHomePolicy::Inherit,
                    settings,
                    launch: None,
                },
            })
        }
        (
            Object::Provider(key),
            api::NewConfiguration::Provider {
                name,
                endpoint,
                protocol,
                models,
            },
        ) => {
            let (gateway, id) = provider_identity(&key);
            if gateway.is_empty() || id.is_empty() || id.contains('/') || name.trim().is_empty() {
                return Err(invalid());
            }
            let url = url::Url::parse(&endpoint).map_err(|_| invalid())?;
            if !matches!(url.scheme(), "http" | "https")
                || url.host_str().is_none()
                || url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                return Err(invalid());
            }
            let protocol = match protocol {
                api::ProviderProtocol::ChatCompletions => crate::config::Protocol::ChatCompletions,
                api::ProviderProtocol::Responses => crate::config::Protocol::Responses,
                api::ProviderProtocol::Messages => crate::config::Protocol::Messages,
                api::ProviderProtocol::Gemini => crate::config::Protocol::Gemini,
            };
            Ok(save_provider(
                gateway,
                ProviderDraft {
                    id: id.into(),
                    name,
                    endpoint,
                    protocol,
                    execution_backend: crate::config::ExecutionBackend::Http,
                    request_profile: crate::config::RequestProfile::Native,
                    authentication_source: crate::ProviderAuthenticationSource::None,
                    quota_source: crate::config::ProviderQuotaSource::None,
                    models: model_records(models)?,
                    budget: None,
                    quota_limits: Vec::new(),
                    codex_client_version: None,
                    enabled: true,
                },
            ))
        }
        _ => Err(invalid()),
    }
}

fn save_provider(gateway: &str, provider: ProviderDraft) -> Command {
    Command::SaveProvider {
        gateway_id: gateway.into(),
        provider,
        authentication_edit: crate::AuthenticationEdit::Keep,
        quota_authentication_edit: None,
    }
}

fn edit_paths(
    settings: &mut BTreeMap<String, String>,
    binary: Option<String>,
    node: Option<String>,
    agent: Option<String>,
) {
    for (key, value) in [
        ("binary", binary),
        ("nodeBinary", node),
        ("agentDir", agent),
    ] {
        if let Some(value) = value {
            settings.insert(key.into(), value);
        }
    }
}

pub(crate) fn section_command(section: &str, value: api::SectionValue) -> Result<Command> {
    let value = serde_json::to_value(value).map_err(|_| invalid())?;
    if value["section"] != section {
        return Err(invalid());
    }
    let value = value["value"].clone();
    Ok(match section {
        "outline_presentation" => Command::SetOutlinePresentation {
            presentation: serde_json::from_value(value).map_err(|_| invalid())?,
        },
        "linked_conversation_opening" => Command::SetLinkedConversationOpening {
            opening: serde_json::from_value(value).map_err(|_| invalid())?,
        },
        "usage_display" => Command::SetUsageDisplay {
            display: serde_json::from_value(value).map_err(|_| invalid())?,
        },
        "context_usage_display" => Command::SetContextUsageDisplay {
            display: serde_json::from_value(value).map_err(|_| invalid())?,
        },
        "status_line" => Command::SetStatusLine {
            items: serde_json::from_value(value).map_err(|_| invalid())?,
        },
        _ => return Err(invalid()),
    })
}

impl CoreRuntime {
    pub(crate) fn mcp_configuration_exists(&self, object: &Object) -> bool {
        match object {
            Object::Runtime(id) => self.agent_harnesses.iter().any(|h| h.id == *id),
            Object::Route(key) => self.mcp_route(key).is_some(),
            Object::Provider(key) => self.mcp_provider(key).is_some(),
            Object::Config(section) => SECTIONS.contains(&section.as_str()),
            _ => false,
        }
    }

    pub(crate) fn mcp_route(&self, key: &str) -> Option<&crate::config::ModelRoute> {
        let (gateway, id) = provider_identity(key);
        self.gateways.iter().find(|g| g.id == gateway)?.route(id)
    }
    pub(crate) fn mcp_routes(&self, device: &str, revision: Option<u64>) -> Vec<Value> {
        self.gateways
            .iter()
            .flat_map(|gateway| {
                gateway.routes.iter().map(move |route| {
                    let id = provider_key(&gateway.id, &route.record_key);
                    json!({
                        "ref": Reference::new(device, Object::Route(id)).to_string(),
                        "revision": revision.map(|v| v.to_string()),
                        "gateway": gateway.id,
                        "id": route.record_key,
                        "name": route.name,
                        "route": route.clone().into_spec()
                    })
                })
            })
            .collect()
    }
    fn mcp_provider(&self, key: &str) -> Option<&crate::config::ProviderDefinition> {
        let (gateway, id) = provider_identity(key);
        self.gateways
            .iter()
            .find(|g| g.id == gateway)?
            .providers
            .iter()
            .find(|p| p.id == id)
    }

    pub(crate) fn mcp_update(
        &self,
        object: &Object,
        value: api::ConfigurationEdit,
    ) -> Result<Command> {
        match (object, value) {
            (
                Object::Runtime(id),
                api::ConfigurationEdit::Harness {
                    name,
                    enabled,
                    gateway,
                    binary,
                    node_binary,
                    agent_directory,
                },
            ) => {
                let harness = self
                    .agent_harnesses
                    .iter()
                    .find(|h| h.id == *id)
                    .ok_or_else(missing)?;
                let HarnessRuntimeBinding::Bound { runtime_id, home } = &harness.runtime_binding
                else {
                    return Err(Error::new(
                        Code::Unsupported,
                        "请在宿主中迁移旧版 Harness 的执行环境",
                    ));
                };
                let mut settings = harness.settings.clone();
                settings.remove(ACP_LAUNCH_SETTING);
                edit_paths(&mut settings, binary, node_binary, agent_directory);
                Ok(Command::UpsertAgentHarness {
                    harness: AgentHarnessInput {
                        id: id.clone(),
                        name: name.unwrap_or_else(|| harness.name.clone()),
                        enabled: enabled.unwrap_or(harness.enabled),
                        type_id: harness.type_id,
                        gateway_id: gateway.unwrap_or_else(|| harness.gateway_id.clone()),
                        runtime_id: runtime_id.clone(),
                        home: home.clone(),
                        settings,
                        launch: None,
                    },
                })
            }
            (object, api::ConfigurationEdit::Gateway(edit)) => self.mcp_gateway_edit(object, edit),
            (Object::Provider(key), api::ConfigurationEdit::Provider { name, add_models }) => {
                let (gateway, _) = provider_identity(key);
                let mut draft = crate::provider_configuration::draft_from_provider(
                    self.mcp_provider(key).ok_or_else(missing)?,
                );
                if let Some(name) = name {
                    draft.name = name;
                }
                if let Some(add) = add_models {
                    let additions = add
                        .into_iter()
                        .filter(|id| !draft.models.iter().any(|m| m.provider_model_id == *id))
                        .collect();
                    draft.models.extend(model_records(additions)?);
                }
                Ok(save_provider(gateway, draft))
            }
            (Object::Config(section), api::ConfigurationEdit::Section { value }) => {
                section_command(section, value)
            }
            _ => Err(invalid()),
        }
    }

    fn mcp_gateway_edit(&self, object: &Object, value: api::GatewayEdit) -> Result<Command> {
        match (object, value) {
            (Object::Route(key), api::GatewayEdit::Route { route }) => {
                self.mcp_route(key).ok_or_else(missing)?;
                route_command(key, route)
            }
            (
                Object::Provider(key),
                api::GatewayEdit::MoveLimit {
                    route_id,
                    window_id,
                    to,
                },
            ) => {
                let (gateway, id) = provider_identity(key);
                self.mcp_provider(key).ok_or_else(missing)?;
                Ok(Command::MoveQuotaLimit {
                    gateway_id: gateway.into(),
                    provider_id: id.into(),
                    route_id,
                    window_id,
                    to_route: matches!(to, api::LimitOwner::Route),
                })
            }
            (
                Object::Provider(key),
                api::GatewayEdit::Budget {
                    budget,
                    limits,
                    clear_budget,
                },
            ) => {
                let (gateway, _) = provider_identity(key);
                let mut draft = crate::provider_configuration::draft_from_provider(
                    self.mcp_provider(key).ok_or_else(missing)?,
                );
                quota::patch(&mut draft, budget, limits, clear_budget)?;
                Ok(save_provider(gateway, draft))
            }
            _ => Err(invalid()),
        }
    }

    pub(crate) fn mcp_section(&self, section: &str) -> Result<Value> {
        Ok(match section {
            "outline_presentation" => json!(self.outline_presentation),
            "linked_conversation_opening" => json!(self.linked_conversation_opening),
            "usage_display" => json!(self.usage_display),
            "context_usage_display" => json!(self.context_usage_display),
            "status_line" => json!(self.status_line),
            _ => return Err(missing()),
        })
    }

    pub(crate) fn mcp_providers(&self, device: &str, revision: Option<u64>) -> Vec<Value> {
        self.public_gateways()
            .into_iter()
            .flat_map(|gateway| {
                gateway.providers.into_iter().map(move |provider| {
                    let id = provider_key(&gateway.id, &provider.id);
                    let models: Vec<_> = provider
                        .models
                        .iter()
                        .map(|model| {
                            json!({
                                "model_id": model.provider_model_id,
                                "record_key": model.record_key,
                                "effort": model.reasoning_levels,
                            })
                        })
                        .collect();
                    let credential_status = if provider.authentication.configured {
                        "present"
                    } else {
                        match provider.authentication_source {
                            crate::ProviderAuthenticationSource::None => "not_required",
                            crate::ProviderAuthenticationSource::CodexOAuth
                            | crate::ProviderAuthenticationSource::ClaudeCli
                            | crate::ProviderAuthenticationSource::DevinCli
                            | crate::ProviderAuthenticationSource::AntigravityCli => {
                                "login_required"
                            }
                            _ => "missing",
                        }
                    };
                    json!({
                        "ref": Reference::new(device, Object::Provider(id)).to_string(),
                        "revision": revision.map(|r| r.to_string()),
                        "provider_id": provider.id,
                        "budget": provider.budget,
                        "limits": provider.quota_limits,
                        "gateway": gateway.id,
                        "name": provider.name,
                        "protocol": provider.protocol,
                        "endpoint_origin": endpoint_origin(&provider.endpoint),
                        "credential_status": credential_status,
                        "quota_source": provider.quota_source,
                        "models": models,
                        "model_source": "saved_gateway",
                    })
                })
            })
            .collect()
    }

    pub(crate) fn mcp_effective_runtime(&self, id: &str) -> Result<Value> {
        let runtime = self
            .resolve_runtime_address(id)
            .configured_instance()
            .map_err(|_| missing())?;
        let harness = self
            .agent_harnesses
            .iter()
            .find(|h| h.id == id)
            .ok_or_else(missing)?;
        let execution = self.resolve_runtime_execution(runtime);
        let saved = json!({
            "gateway": harness.gateway_id,
            "adapter": harness.type_id.id(),
            "binary": harness.settings.get("binary"),
            "node_binary": harness.settings.get("nodeBinary"),
            "configuration_directory": harness.settings.get("agentDir"),
            "binding": match &harness.runtime_binding {
                HarnessRuntimeBinding::Bound { runtime_id, home } => json!({"environment":runtime_id,"home": match home {
                    HarnessHomePolicy::Inherit => "inherit",
                    HarnessHomePolicy::Managed => "managed",
                    HarnessHomePolicy::Existing { .. } => "existing",
                }}),
                _ => Value::Null,
            },
        });
        let managed = execution
            .as_ref()
            .is_ok_and(|execution| execution.allows_host_loopback())
            && !runtime.type_id.uses_acp_client()
            && runtime.type_id != RuntimeKind::Cohub;
        let providers = self
            .mcp_providers("", None)
            .into_iter()
            .filter(|provider| managed && provider["gateway"] == harness.gateway_id)
            .map(|provider| {
                json!({
                    "provider_id":provider["provider_id"],
                    "credential_status":provider["credential_status"],
                    "models":provider["models"],
                })
            })
            .collect::<Vec<_>>();
        let permission_modes = configured_permission_modes(runtime.type_id);
        let defaults = self
            .next_turn_defaults(runtime, None, None)
            .map_err(collaboration::mcp_failure)?;
        let permission = defaults.resolve_permission(&permission_modes);
        let source = match (&defaults.agent_permission, &permission) {
            (_, None) => "agent_default",
            (Some(velune_application_api::AgentPermissionDefault::Fixed { .. }), _) => "configured",
            _ => "last_chosen",
        };
        let preparation = execution
            .as_ref()
            .ok()
            .map(|_| self.execution_preparation(runtime));
        let error = execution
            .as_ref()
            .err()
            .or_else(|| preparation.as_ref()?.as_ref().err());
        Ok(json!({
            "saved": saved,
            "execution_error": error.map(|e| collaboration::diagnostic(crate::Failure::from(e))),
            "effective": execution.as_ref().ok().map(|execution| json!({
                "source": "harness_binding",
                "environment": saved["binding"]["environment"],
                "local": execution.target.is_local(),
                "gateway": managed.then_some(&harness.gateway_id),
                "configuration_directory": preparation.as_ref().and_then(|result| result.as_ref().ok())
                    .map(|(context, _)| &context.agent_dir),
            })),
            "execution_status": if error.is_none() && self.runtime_execution_enabled(runtime) { "resolved" } else { "unavailable" },
            "native_credential_status": "unverified",
            "providers": providers,
            "permission_modes": permission_modes,
            "default_permission_mode": permission.map(|m| m.id).or_else(|| match runtime.type_id {
                RuntimeKind::Codex166 => Some("workspace".to_owned()),
                RuntimeKind::Devin => self.model_catalogs.borrow().default_permission(runtime, execution.as_ref().ok()?),
                _ => None,
            }),
            "permission_mode_source": source,
        }))
    }
}

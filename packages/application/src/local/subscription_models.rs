use super::CoreRuntime;
use crate::{
    Error,
    config::{ExecutionBackend, RequestProfile},
    provider_authentication::AuthenticationMaterial as Auth,
    subscription_auth::{AccountDataEndpoint, read_provider_account_data},
};
use serde_json::Value;
use std::{path::PathBuf, time::Duration};
use velune_ai_provider::claude_code::{self, ClaudeCodeConfig};
use velune_application_api::{SubscriptionModel, SubscriptionModelSource};

pub(crate) enum Catalog {
    Acp(ExecutionBackend, Vec<String>),
    Codex {
        home: PathBuf,
        id: String,
        generation: u64,
        version: String,
    },
    Claude(ClaudeCodeConfig),
    Coding {
        url: String,
        key: String,
    },
}

const LOGIN: &str = "请先在执行环境中登录订阅账户。";
const UNSUPPORTED: &str = "此提供商不支持从订阅读取模型。";
const READ: &str = "无法读取订阅模型，请检查执行环境和 CLI 路径。";
const FORMAT: &str = "订阅未返回有效的模型目录。";

impl CoreRuntime {
    // Resolve the saved account on its owner. No tokens or account directories cross the wire.
    pub(crate) fn subscription_catalog(
        &self,
        source: SubscriptionModelSource,
    ) -> Result<Catalog, Error> {
        let (gateway_id, provider_id) = match source {
            SubscriptionModelSource::Acp { backend } => return Ok(Catalog::Acp(backend, vec![])),
            SubscriptionModelSource::AcpSelection { backend, model_ids } => {
                return Ok(Catalog::Acp(backend, model_ids));
            }
            SubscriptionModelSource::Saved {
                gateway_id,
                provider_id,
            } => (gateway_id, provider_id),
        };
        let provider = self.provider(&gateway_id, &provider_id)?;
        provider.validate_composition().map_err(Error::invalid)?;
        let home = &self.options.home_directory;
        let auth = &provider.authentication.material;
        match (&provider.execution_backend, auth) {
            (
                ExecutionBackend::Http,
                Auth::CodexSubscription {
                    credential_id,
                    configured: true,
                },
            ) => Ok(Catalog::Codex {
                home: home.clone(),
                id: credential_id.clone(),
                generation: provider.authentication.generation,
                version: provider.effective_codex_client_version().to_owned(),
            }),
            (ExecutionBackend::ClaudeCli { binary }, _) => {
                let config_dir = match auth {
                    Auth::ClaudeCli {
                        credential_id,
                        configured: true,
                        ..
                    } => Some(crate::claude_cli::directory(home, credential_id)),
                    Auth::ClaudeCliLinked {
                        config_dir,
                        configured: true,
                        ..
                    } => config_dir.as_ref().map(PathBuf::from),
                    _ => return Err(Error::invalid(LOGIN)),
                };
                Ok(Catalog::Claude(ClaudeCodeConfig {
                    executable: binary.into(),
                    config_dir,
                    session: None,
                    binding: String::new(),
                    cache_scope: None,
                }))
            }
            (ExecutionBackend::Http, Auth::ApiKey { value }) => {
                let url = match provider.request_profile {
                    RequestProfile::KimiCoding => {
                        format!("{}/v1/models", provider.endpoint.trim_end_matches('/'))
                    }
                    RequestProfile::ArkCoding => {
                        "https://ark.cn-beijing.volces.com/api/coding/v3/models".into()
                    }
                    _ => return Err(Error::invalid(UNSUPPORTED)),
                };
                Ok(Catalog::Coding {
                    url,
                    key: value.clone(),
                })
            }
            (_, Auth::CodexSubscription { .. } | Auth::None) => Err(Error::invalid(LOGIN)),
            _ => Err(Error::invalid(UNSUPPORTED)),
        }
    }
}

impl Catalog {
    pub(crate) fn read(self) -> Result<Vec<SubscriptionModel>, Error> {
        if let Self::Acp(backend, ids) = self {
            return crate::acp_subscription::list_models(backend, &ids);
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| Error::invalid(READ))?;
        runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(30), self.fetch()).await })
            .map_err(|_| Error::invalid("读取订阅模型超时，请检查连接后重试。"))?
    }

    async fn fetch(self) -> Result<Vec<SubscriptionModel>, Error> {
        let models = match self {
            Self::Codex {
                home,
                id,
                generation,
                version,
            } => {
                let data = read_provider_account_data(
                    home,
                    id,
                    generation,
                    AccountDataEndpoint::Models,
                    &version,
                )
                .await
                .map_err(|e| {
                    Error::invalid(match e {
                        velune_gateway::CredentialResolutionError::AuthenticationExpired => LOGIN,
                        _ => "无法读取 Codex 订阅模型，请检查账户和连接。",
                    })
                })?;
                parse_models(&data, true)?
            }
            Self::Claude(config) => claude_code::probe_models(&config)
                .await
                .map_err(|_| Error::invalid(READ))?,
            Self::Coding { url, key } => parse_models(&coding_models(&url, &key).await?, false)?,
            Self::Acp(..) => unreachable!(),
        };
        Ok(options(models))
    }
}

pub(crate) fn options(
    models: impl IntoIterator<Item = (String, String)>,
) -> Vec<SubscriptionModel> {
    let mut seen = std::collections::HashSet::new();
    models
        .into_iter()
        .filter(|(id, _)| !id.trim().is_empty() && seen.insert(id.clone()))
        .map(|(id, label)| SubscriptionModel {
            label: if label.trim().is_empty() {
                id.clone()
            } else {
                label
            },
            id,
            reasoning_levels: None,
            needs_selection: false,
        })
        .collect()
}

fn parse_models(data: &Value, codex: bool) -> Result<Vec<(String, String)>, Error> {
    let (field, id) = if codex {
        ("models", "slug")
    } else {
        ("data", "id")
    };
    let list = data[field]
        .as_array()
        .ok_or_else(|| Error::invalid(FORMAT))?;
    Ok(list
        .iter()
        .filter(|m| {
            !codex
                || (m["visibility"].as_str().is_none_or(|v| v == "list")
                    && m["supported_in_api"] != false)
        })
        .filter_map(|m| {
            Some((
                m[id].as_str()?.into(),
                m["display_name"]
                    .as_str()
                    .or_else(|| m["name"].as_str())
                    .unwrap_or_default()
                    .into(),
            ))
        })
        .collect())
}

async fn coding_models(url: &str, key: &str) -> Result<Value, Error> {
    let failure = |_: reqwest::Error| Error::invalid("无法读取订阅模型，请检查服务连接。");
    let mut response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(failure)?
        .get(url)
        .bearer_auth(key)
        .send()
        .await
        .map_err(failure)?;
    if !response.status().is_success() {
        return Err(Error::invalid_message(format!(
            "读取订阅模型失败（HTTP {}）。",
            response.status().as_u16()
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failure)? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err(Error::invalid(FORMAT));
        }
        bytes.extend(chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Error::invalid(FORMAT))
}

#[test]
fn subscription_models_preserve_ids_and_exclude_hidden_codex_entries() {
    let codex = serde_json::json!({"models":[{"slug":"a","display_name":"A","visibility":"list"},{"slug":"b","visibility":"hide"},{"slug":"a"},{"slug":" "}]});
    let result = options(parse_models(&codex, true).unwrap());
    assert_eq!(result.len(), 1);
    assert_eq!((&*result[0].id, &*result[0].label), ("a", "A"));
    let coding = serde_json::json!({"data":[{"id":"coding"}]});
    assert_eq!(
        options(parse_models(&coding, false).unwrap())[0].label,
        "coding"
    );
    assert!(parse_models(&coding, true).is_err());
}

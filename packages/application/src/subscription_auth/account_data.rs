use super::*;

pub(crate) async fn read_usage(
    home: PathBuf,
    id: String,
    generation: u64,
    codex_client_version: &str,
) -> Result<Value, CredentialResolutionError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| failure())?;
    let mut auth = resolve(home.clone(), id.clone(), generation, None).await?;
    for attempt in 0..2 {
        let velune_gateway::CredentialMaterial::Http {
            authorization,
            account_id: Some(account_id),
        } = &auth.material
        else {
            return Err(CredentialResolutionError::UnauthorizedTarget);
        };
        let mut bearer =
            reqwest::header::HeaderValue::from_str(&format!("Bearer {}", authorization.secret()))
                .map_err(|_| CredentialResolutionError::InvalidContract)?;
        bearer.set_sensitive(true);
        let endpoint = AccountDataEndpoint::Usage;
        let mut response = account_data_request(
            &client,
            endpoint.url(),
            bearer,
            account_id,
            endpoint,
            codex_client_version,
        )
        .send()
        .await
        .map_err(|_| failure())?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            if attempt == 0 {
                auth = resolve(
                    home.clone(),
                    id.clone(),
                    generation,
                    Some(
                        auth.token()
                            .ok_or(CredentialResolutionError::InvalidContract)?
                            .to_owned(),
                    ),
                )
                .await?;
                continue;
            }
            invalidate(
                home,
                id,
                generation,
                auth.token()
                    .ok_or(CredentialResolutionError::InvalidContract)?
                    .to_owned(),
            )
            .await;
            return Err(CredentialResolutionError::AuthenticationExpired);
        }
        if !response.status().is_success() {
            return Err(failure());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
            if bytes.len() + chunk.len() > LIMIT as usize {
                return Err(CredentialResolutionError::InvalidContract);
            }
            bytes.extend_from_slice(&chunk);
        }
        return serde_json::from_slice(&bytes)
            .map_err(|_| CredentialResolutionError::InvalidContract);
    }
    Err(failure())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccountDataEndpoint {
    Usage,
    Models,
    Resets,
    Profile,
    ModelUsage {
        kind: AccountAnalyticsKind,
        start: chrono::NaiveDate,
        end: chrono::NaiveDate,
    },
    ModelTurns {
        start: chrono::NaiveDate,
        end: chrono::NaiveDate,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccountAnalyticsKind {
    Personal,
    Business,
    Enterprise,
}

impl AccountAnalyticsKind {
    fn from_plan(plan: Option<&str>) -> Self {
        match plan {
            Some(
                "team"
                | "self_serve_business_prolite"
                | "self_serve_business_usage_based"
                | "sci"
                | "sci_plus",
            ) => Self::Business,
            Some(
                "business"
                | "ent26"
                | "enterprise"
                | "enterprise_cbp_automation"
                | "enterprise_cbp_usage_based"
                | "edu"
                | "edu_plus"
                | "edu_pro",
            ) => Self::Enterprise,
            _ => Self::Personal,
        }
    }
}

impl AccountDataEndpoint {
    fn url(self) -> &'static str {
        match self {
            Self::Models => "https://chatgpt.com/backend-api/codex/models",
            Self::Usage => "https://chatgpt.com/backend-api/wham/usage",
            Self::Resets => "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits",
            Self::Profile => "https://chatgpt.com/backend-api/wham/profiles/me",
            Self::ModelUsage {
                kind: AccountAnalyticsKind::Personal,
                ..
            } => "https://chatgpt.com/backend-api/wham/usage/daily-token-usage-breakdown",
            Self::ModelUsage { .. } => {
                "https://chatgpt.com/backend-api/wham/usage/daily-workspace-user-token-usage-breakdown"
            }
            Self::ModelTurns { .. } => {
                "https://chatgpt.com/backend-api/wham/analytics/daily-workspace-usage-counts"
            }
        }
    }

    fn body_limit(self) -> usize {
        match self {
            Self::Models | Self::ModelUsage { .. } | Self::ModelTurns { .. } => 2 * 1024 * 1024,
            _ => LIMIT as usize,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccountIdentity {
    pub account_scope_key: String,
    pub profile_subject_key: String,
    pub analytics_kind: AccountAnalyticsKind,
}

pub(crate) fn account_identity(
    home: &Path,
    id: &str,
    generation: u64,
) -> Result<AccountIdentity, CredentialResolutionError> {
    let (file, _lock) = lock(home, id)?;
    let session = read(&file)?;
    if session.generation != generation {
        return Err(CredentialResolutionError::StaleBinding);
    }
    if session.invalidated {
        return Err(CredentialResolutionError::AuthenticationExpired);
    }
    let id_claims = claims(&session.id_token).ok_or(CredentialResolutionError::InvalidContract)?;
    let subject = id_claims["sub"]
        .as_str()
        .filter(|value| nonempty(value))
        .ok_or(CredentialResolutionError::InvalidContract)?;
    let hash = |scope: &str| {
        let mut digest = Sha256::new();
        digest.update(b"velune-provider-account-v1\0");
        digest.update(scope.as_bytes());
        format!("sha256:{:x}", digest.finalize())
    };
    let profile_subject_key = hash(&format!("profile\0{subject}"));
    let account_scope_key = hash(&format!("account\0{subject}\0{}", session.account_id));
    let auth = "https://api.openai.com/auth";
    let plan = id_claims[auth]["chatgpt_plan_type"].as_str();
    let analytics_kind = if plan.is_some() {
        AccountAnalyticsKind::from_plan(plan)
    } else {
        let access_claims = claims(&session.access_token);
        let plan = access_claims
            .as_ref()
            .and_then(|claims| claims[auth]["chatgpt_plan_type"].as_str());
        AccountAnalyticsKind::from_plan(plan)
    };
    Ok(AccountIdentity {
        account_scope_key,
        profile_subject_key,
        analytics_kind,
    })
}

pub(crate) async fn read_provider_account_data(
    home: PathBuf,
    id: String,
    generation: u64,
    endpoint: AccountDataEndpoint,
    codex_client_version: &str,
) -> Result<Value, CredentialResolutionError> {
    let client = account_data_client(reqwest::Client::builder().timeout(Duration::from_secs(20)))?;
    let mut auth = resolve(home.clone(), id.clone(), generation, None).await?;
    for attempt in 0..2 {
        let velune_gateway::CredentialMaterial::Http {
            authorization,
            account_id: Some(account_id),
        } = &auth.material
        else {
            return Err(CredentialResolutionError::UnauthorizedTarget);
        };
        let mut bearer =
            reqwest::header::HeaderValue::from_str(&format!("Bearer {}", authorization.secret()))
                .map_err(|_| CredentialResolutionError::InvalidContract)?;
        bearer.set_sensitive(true);
        let response = account_data_request(
            &client,
            endpoint.url(),
            bearer,
            account_id,
            endpoint,
            codex_client_version,
        )
        .send()
        .await
        .map_err(|_| failure())?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            if attempt == 0 {
                auth = resolve(
                    home.clone(),
                    id.clone(),
                    generation,
                    Some(
                        auth.token()
                            .ok_or(CredentialResolutionError::InvalidContract)?
                            .to_owned(),
                    ),
                )
                .await?;
                continue;
            }
            invalidate(
                home,
                id,
                generation,
                auth.token()
                    .ok_or(CredentialResolutionError::InvalidContract)?
                    .to_owned(),
            )
            .await;
            return Err(CredentialResolutionError::AuthenticationExpired);
        }
        return account_data_body(response, endpoint).await;
    }
    Err(failure())
}

fn account_data_client(
    builder: reqwest::ClientBuilder,
) -> Result<reqwest::Client, CredentialResolutionError> {
    builder
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| failure())
}

async fn account_data_body(
    mut response: reqwest::Response,
    endpoint: AccountDataEndpoint,
) -> Result<Value, CredentialResolutionError> {
    if !response.status().is_success() {
        return Err(failure());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
        if bytes.len() + chunk.len() > endpoint.body_limit() {
            return Err(CredentialResolutionError::InvalidContract);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| CredentialResolutionError::InvalidContract)
}

fn account_data_request(
    client: &reqwest::Client,
    url: &str,
    bearer: reqwest::header::HeaderValue,
    account_id: &str,
    endpoint: AccountDataEndpoint,
    codex_client_version: &str,
) -> reqwest::RequestBuilder {
    match endpoint {
        AccountDataEndpoint::Resets => client
            .get(url)
            .header("authorization", bearer)
            .header("chatgpt-account-id", account_id)
            .header("accept", "application/json")
            .header("openai-beta", "codex-1")
            .header("originator", "Codex Desktop")
            .header("user-agent", "codex-cli/1.0.0"),
        _ => {
            let request = client
                .get(url)
                .header("authorization", bearer)
                .header("chatgpt-account-id", account_id)
                .header("accept", "application/json")
                .header("originator", "codex_cli_rs")
                .header(
                    "user-agent",
                    velune_ai_provider::codex_user_agent(codex_client_version),
                );
            match endpoint {
                AccountDataEndpoint::Models => {
                    request.query(&[("client_version", codex_client_version)])
                }
                AccountDataEndpoint::ModelUsage { kind, start, end } => {
                    let request = request.query(&[
                        ("start_date", start.to_string()),
                        ("end_date", end.to_string()),
                        ("group_by", "day".into()),
                    ]);
                    if kind == AccountAnalyticsKind::Enterprise {
                        request.query(&[
                            ("breakdown_by", "model"),
                            ("modes", "codex"),
                            ("modes", "work"),
                        ])
                    } else {
                        request
                    }
                }
                AccountDataEndpoint::ModelTurns { start, end } => request.query(&[
                    ("start_date", start.to_string()),
                    ("end_date", end.to_string()),
                    ("group_by", "day".into()),
                    ("workspace_user", "true".into()),
                ]),
                _ => request,
            }
        }
    }
}

#[cfg(test)]
mod account_analytics_tests {
    use super::{
        AccountAnalyticsKind as Kind, AccountDataEndpoint as Endpoint, account_data_request,
    };
    use chrono::NaiveDate;

    const OVERRIDE_VERSION: &str = "0.166.7";

    #[test]
    fn subscription_models_use_configured_codex_version_and_account() {
        let endpoint = Endpoint::Models;
        let request = account_data_request(
            &reqwest::Client::new(),
            endpoint.url(),
            reqwest::header::HeaderValue::from_static("Bearer synthetic"),
            "synthetic-account",
            endpoint,
            OVERRIDE_VERSION,
        )
        .build()
        .unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://chatgpt.com/backend-api/codex/models?client_version=0.166.7"
        );
        assert_eq!(request.headers()["chatgpt-account-id"], "synthetic-account");
    }

    #[test]
    fn analytics_get_routes_use_plan_and_fixed_account_scope() {
        let start = NaiveDate::from_ymd_opt(2026, 10, 21).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 11, 19).unwrap();
        let client = reqwest::Client::new();
        for (plan, kind, path) in [
            ("pro", Kind::Personal, "usage/daily-token-usage-breakdown"),
            (
                "team",
                Kind::Business,
                "usage/daily-workspace-user-token-usage-breakdown",
            ),
            (
                "business",
                Kind::Enterprise,
                "usage/daily-workspace-user-token-usage-breakdown",
            ),
        ] {
            assert_eq!(Kind::from_plan(Some(plan)), kind);
            let endpoint = Endpoint::ModelUsage { kind, start, end };
            let request = account_data_request(
                &client,
                endpoint.url(),
                reqwest::header::HeaderValue::from_static("Bearer synthetic"),
                "synthetic-account",
                endpoint,
                OVERRIDE_VERSION,
            )
            .build()
            .unwrap();
            assert_eq!(request.method(), reqwest::Method::GET);
            assert_eq!(request.url().scheme(), "https");
            assert_eq!(request.url().host_str(), Some("chatgpt.com"));
            assert_eq!(request.url().path(), format!("/backend-api/wham/{path}"));
            assert_eq!(request.headers()["chatgpt-account-id"], "synthetic-account");
            assert_eq!(
                request.headers()["user-agent"],
                "codex_cli_rs/0.166.7 Velune/0.1"
            );
            let extra = if kind == Kind::Enterprise {
                "&breakdown_by=model&modes=codex&modes=work"
            } else {
                ""
            };
            let query = format!("start_date=2026-10-21&end_date=2026-11-19&group_by=day{extra}");
            assert_eq!(request.url().query(), Some(query.as_str()));
        }
        let endpoint = Endpoint::ModelTurns { start, end };
        let request = account_data_request(
            &client,
            endpoint.url(),
            reqwest::header::HeaderValue::from_static("Bearer synthetic"),
            "synthetic-account",
            endpoint,
            OVERRIDE_VERSION,
        )
        .build()
        .unwrap();
        assert_eq!(
            request.url().path(),
            "/backend-api/wham/analytics/daily-workspace-usage-counts",
        );
        assert_eq!(
            request.url().query(),
            Some("start_date=2026-10-21&end_date=2026-11-19&group_by=day&workspace_user=true"),
        );
    }
}

#[cfg(test)]
#[path = "../subscription_auth_http_tests.rs"]
mod account_http_tests;

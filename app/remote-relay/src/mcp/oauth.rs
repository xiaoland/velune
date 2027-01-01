use std::{sync::Arc, time::Duration};

use super::{Config, events};

use anyhow::Result;
use axum::{
    extract::{Request, State},
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) struct Auth {
    pub(super) http: reqwest::Client,
    pub(super) issuer: String,
    pub(super) resource: String,
    pub(super) introspection_url: String,
    pub(super) client_id: String,
    pub(super) client_secret: String,
    pub(super) subject: String,
    pub(super) scope: String,
}

#[derive(Deserialize)]
pub(super) struct Token {
    active: bool,
    sub: Option<String>,
    iss: Option<String>,
    #[serde(default)]
    aud: Audience,
    pub(super) exp: Option<u64>,
    scope: Option<String>,
    #[serde(default)]
    pub(super) client_id: Option<String>,
    #[serde(default)]
    pub(super) velune_delegation: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(untagged)]
enum Audience {
    #[default]
    Absent,
    One(String),
    Many(Vec<String>),
}

impl Audience {
    fn contains(&self, value: &str) -> bool {
        match self {
            Self::Absent => false,
            Self::One(audience) => audience == value,
            Self::Many(audiences) => audiences.iter().any(|audience| audience == value),
        }
    }
}

impl Token {
    fn authorizes(
        &self,
        issuer: &str,
        subject: &str,
        resource: &str,
        scope: &str,
        now: u64,
    ) -> bool {
        self.active
            && self.sub.as_deref() == Some(subject)
            && self.iss.as_deref().is_none_or(|value| value == issuer)
            && self.aud.contains(resource)
            && self.exp.is_some_and(|end| end > now)
            && self.scope.as_deref().is_some_and(|value| {
                value
                    .split_ascii_whitespace()
                    .any(|granted| granted == scope)
            })
    }
}

impl Auth {
    pub(super) fn open(config: &Config, client_secret: String) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()?,
            issuer: config.issuer.clone(),
            resource: config.resource.clone(),
            introspection_url: config.introspection_url.clone(),
            client_id: config.introspection_client_id.clone(),
            client_secret,
            subject: config.allowed_subject.clone(),
            scope: config.required_scope.clone(),
        }))
    }

    pub(super) async fn identity(&self, bearer: &str) -> Result<Option<events::Caller>> {
        let response = self
            .http
            .post(&self.introspection_url)
            .basic_auth(&self.client_id, Some(&self.client_secret))
            .form(&[("token", bearer), ("token_type_hint", "access_token")])
            .send()
            .await?
            .error_for_status()?;
        let token: Token = response.json().await?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        Ok(token
            .authorizes(
                &self.issuer,
                &self.subject,
                &self.resource,
                &self.scope,
                now,
            )
            .then(|| events::Caller::new(self, &token, bearer)))
    }

    pub(super) fn metadata(&self) -> Value {
        json!({"resource":self.resource, "authorization_servers":[self.issuer],
               "scopes_supported":[self.scope], "bearer_methods_supported":["header"]})
    }

    fn challenge(&self) -> Response {
        let metadata_url = self
            .resource
            .strip_suffix("/mcp")
            .expect("validated MCP path");
        let challenge = format!(
            "Bearer resource_metadata=\"{metadata_url}/.well-known/oauth-protected-resource/mcp\""
        );
        (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, challenge)],
        )
            .into_response()
    }
}

pub(super) async fn authenticate(
    State(auth): State<Arc<Auth>>,
    mut request: Request,
    next: Next,
) -> Response {
    let bearer = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty() && value.len() <= 8192);
    match bearer {
        Some(value) => match auth.identity(value).await {
            Ok(Some(caller)) => {
                request.extensions_mut().insert(caller);
                next.run(request).await
            }
            Ok(None) => auth.challenge(),
            Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
        },
        None => auth.challenge(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_bound_to_the_account_and_resource() {
        let token = json!({"active":true,"iss":"issuer","sub":"owner",
            "aud":["https://relay.example/mcp"],"scope":"openid control","exp":9000});
        let authorize = |input: Value| {
            serde_json::from_value::<Token>(input).unwrap().authorizes(
                "issuer",
                "owner",
                "https://relay.example/mcp",
                "control",
                8000,
            )
        };
        assert!(authorize(token.clone()));
        for (field, wrong) in [
            ("active", json!(false)),
            ("iss", json!("another-issuer")),
            ("sub", json!("another-account")),
            ("aud", json!("https://another.example/mcp")),
            ("scope", json!("control-other")),
            ("exp", json!(8000)),
        ] {
            let mut invalid = token.clone();
            invalid[field] = wrong;
            assert!(!authorize(invalid), "accepted wrong {field}");
        }
    }
}

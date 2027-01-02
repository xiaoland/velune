use crate::HttpClient;
use crate::config::{
    CredentialMaterial, HttpAuthorization, HttpTarget, RequestProfile, ResolvedCredential,
};
use crate::translation::{IncomingRequest, PrepareError, PreparedRequest};
use crate::{gemini, responses, service_error::USER_AGENT};
use reqwest::header::HeaderValue;
use velune_ai::{
    InvalidContract, NativeCompletion, NativeErrorKind, NativeFailure, NativeProvider,
    NativeRequest, NativeSink, OperationFuture, Payload, Protocol,
};

pub(crate) mod response;
mod stream_failure;

pub struct NativeHttp {
    target: HttpTarget,
    client: HttpClient,
    credential: ResolvedCredential,
}

impl NativeHttp {
    pub fn prepare_request(
        input: IncomingRequest,
        to: Protocol,
    ) -> Result<PreparedRequest, PrepareError> {
        if input.from == to {
            return Ok(PreparedRequest::native(input.body));
        }
        crate::translation::prepare(input.from, to, &input.body, input.target_output_limit)
            .map_err(PrepareError::Translation)
    }

    pub fn new(
        target: HttpTarget,
        client: HttpClient,
        credential: ResolvedCredential,
    ) -> Result<Self, InvalidContract> {
        let CredentialMaterial::Http {
            authorization,
            account_id,
        } = &credential.material
        else {
            return Err(InvalidContract(
                "HTTP providers require HTTP authentication",
            ));
        };
        if authorization.secret().is_empty() {
            return Err(InvalidContract("provider credential is empty"));
        }
        match (target.protocol(), authorization) {
            (Protocol::ChatCompletions | Protocol::Responses, HttpAuthorization::ApiKey(_)) => {
                return Err(InvalidContract(
                    "OpenAI protocols require bearer authentication",
                ));
            }
            (Protocol::Gemini, HttpAuthorization::Bearer(_)) => {
                return Err(InvalidContract("Gemini Developer API requires an API key"));
            }
            _ => {}
        }
        if target.request_profile() == RequestProfile::CodexResponses
            && account_id
                .as_ref()
                .is_none_or(|value| value.is_empty() || HeaderValue::from_str(value).is_err())
        {
            return Err(InvalidContract(
                "Codex request profile requires an account identity",
            ));
        }
        Ok(Self {
            target,
            client,
            credential,
        })
    }

    fn prepare(&self, mut request: NativeRequest) -> Result<reqwest::Request, NativeErrorKind> {
        let protocol = self.target.protocol();
        if !request.matches_protocol(protocol) {
            return Err(NativeErrorKind::InvalidInput);
        }
        if self.target.request_profile() == RequestProfile::CodexResponses {
            let mut body = request.body.into_inner();
            if !request.stream || responses::codex_request(&mut body).is_err() {
                return Err(NativeErrorKind::Unsupported);
            }
            request.body = Payload::new(body);
        } else if self.credential.request_capabilities.explicit_output_cap == Some(false)
            && request.has_explicit_output_cap(protocol)
        {
            return Err(NativeErrorKind::Unsupported);
        }
        if protocol == Protocol::Messages
            && !request.headers.iter().any(|header| {
                header.name.eq_ignore_ascii_case("anthropic-version")
                    && !header.value.trim().is_empty()
                    && HeaderValue::from_str(&header.value).is_ok()
            })
        {
            return Err(NativeErrorKind::InvalidInput);
        }
        self.build(&request)
    }

    fn build(&self, request: &NativeRequest) -> Result<reqwest::Request, NativeErrorKind> {
        let body = request.body.get();
        let protocol = self.target.protocol();
        let profile = self.target.request_profile();
        let codex_client_version = self.target.codex_client_version();
        let base = self.target.endpoint();
        let endpoint = match protocol {
            Protocol::ChatCompletions => base.url("/chat/completions"),
            Protocol::Responses => base.url("/responses"),
            Protocol::Messages => base.url("/v1/messages"),
            Protocol::Gemini => gemini::url(base, &request.model, request.stream)?,
        };
        let CredentialMaterial::Http {
            authorization,
            account_id,
        } = &self.credential.material
        else {
            unreachable!("validated HTTP credential")
        };
        let (name, value) = match authorization {
            HttpAuthorization::ApiKey(value) => (
                if protocol == Protocol::Gemini {
                    "x-goog-api-key"
                } else {
                    "x-api-key"
                },
                value.clone(),
            ),
            HttpAuthorization::Bearer(value) => ("authorization", format!("Bearer {value}")),
        };
        let mut auth = HeaderValue::from_str(&value).map_err(|_| NativeErrorKind::InvalidInput)?;
        auth.set_sensitive(true);
        let mut builder = self.client.inner.post(endpoint).header(name, auth).header(
            "accept",
            if request.stream {
                "text/event-stream"
            } else {
                "application/json"
            },
        );
        let own_agent = matches!(
            profile,
            RequestProfile::KimiCoding | RequestProfile::ArkCoding
        );
        for header in &request.headers {
            let name = header.name.to_ascii_lowercase();
            let replaced = matches!(
                name.as_str(),
                "authorization"
                    | "x-api-key"
                    | "x-goog-api-key"
                    | "host"
                    | "content-length"
                    | "connection"
            ) || (own_agent && name == "user-agent")
                || (codex_client_version.is_some()
                    && matches!(
                        name.as_str(),
                        "accept"
                            | "cookie"
                            | "chatgpt-account-id"
                            | "originator"
                            | "user-agent"
                            | "openai-beta"
                            | "version"
                    ));
            if replaced {
                continue;
            }
            if let Ok(value) = HeaderValue::from_str(&header.value) {
                builder = builder.header(&header.name, value);
            }
        }
        if own_agent {
            builder = builder.header("user-agent", USER_AGENT);
        }
        if let Some(version) = codex_client_version {
            let account = account_id.as_deref().expect("validated Codex account");
            let mut account = HeaderValue::from_str(account).expect("validated account header");
            account.set_sensitive(true);
            builder = builder
                .header("chatgpt-account-id", account)
                .header("openai-beta", "responses=experimental")
                .header("originator", "codex_cli_rs")
                .header("version", version)
                .header("user-agent", responses::codex_user_agent(version));
            if let Some(key) = body["prompt_cache_key"].as_str()
                && let Ok(value) = HeaderValue::from_str(key)
            {
                builder = builder
                    .header("session-id", value.clone())
                    .header("thread-id", value);
            }
        }
        builder
            .json(body)
            .build()
            .map_err(|_| NativeErrorKind::InvalidInput)
    }
}

impl NativeProvider for NativeHttp {
    fn send(
        &self,
        request: NativeRequest,
        events: NativeSink,
    ) -> OperationFuture<NativeCompletion> {
        let stream = request.stream;
        let http = match self.prepare(request) {
            Ok(http) => http,
            Err(kind) => return Box::pin(async move { Err(NativeFailure::unsent(kind)) }),
        };
        let client = self.client.inner.clone();
        let protocol = self.target.protocol();
        let profile = self.target.request_profile();
        Box::pin(async move {
            let response = client
                .execute(http)
                .await
                .map_err(|error| NativeFailure::sent(response::transport_kind(&error), None))?;
            response::receive(protocol, profile, response, stream, events).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CredentialRecovery, HttpEndpoint, RequestCapabilities};
    use serde_json::{Value, json};
    use velune_ai::{ProviderModelId, http::Header};

    #[test]
    fn codex_subscription_uses_provider_client_version_and_preserves_model() {
        let provider = NativeHttp::new(
            HttpTarget::new(
                Protocol::Responses,
                HttpEndpoint::parse("https://chatgpt.com/backend-api/codex").unwrap(),
                RequestProfile::CodexResponses,
                Some("0.166.0"),
            )
            .unwrap(),
            HttpClient::new(reqwest::Client::builder()).unwrap(),
            ResolvedCredential {
                material: CredentialMaterial::Http {
                    authorization: HttpAuthorization::Bearer("test-token".into()),
                    account_id: Some("test-account".into()),
                },
                recovery: CredentialRecovery::None,
                request_capabilities: RequestCapabilities::default(),
            },
        )
        .unwrap();
        let model = "gpt-6.2-sol";
        let request = provider
            .prepare(NativeRequest {
                model: ProviderModelId::new(model).unwrap(),
                body: Payload::new(json!({"model": model, "input": "test prompt"})),
                headers: vec![
                    Header {
                        name: "Version".into(),
                        value: "0.162.0".into(),
                    },
                    Header {
                        name: "User-Agent".into(),
                        value: "codex_cli_rs/0.162.0".into(),
                    },
                ],
                stream: true,
            })
            .unwrap();

        let headers = request.headers();
        assert_eq!(headers.get_all("version").iter().count(), 1);
        assert_eq!(headers["version"], "0.166.0");
        assert_eq!(headers.get_all("user-agent").iter().count(), 1);
        assert_eq!(headers["user-agent"], "codex_cli_rs/0.166.0 Velune/0.1");
        let body: Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(body["model"], model);
    }
}

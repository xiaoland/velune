use crate::{
    DeliveryError, InvalidContract, OperationFuture, Payload,
    http::{Header, ResponseBody, ResponseMeta},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Protocol {
    #[serde(rename = "chatCompletionsV1")]
    ChatCompletions,
    #[serde(rename = "responsesV1")]
    Responses,
    #[serde(rename = "messagesV1")]
    Messages,
    #[serde(rename = "geminiGenerateContent")]
    Gemini,
}

impl Protocol {
    pub const ALL: [Self; 4] = [
        Self::ChatCompletions,
        Self::Responses,
        Self::Messages,
        Self::Gemini,
    ];

    /// JSON field containing the ordered input, independent of the transport.
    pub const fn input_field(self) -> &'static str {
        match self {
            Self::ChatCompletions | Self::Messages => "messages",
            Self::Responses => "input",
            Self::Gemini => "contents",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chatCompletionsV1",
            Self::Responses => "responsesV1",
            Self::Messages => "messagesV1",
            Self::Gemini => "geminiGenerateContent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProviderModelId(String);
impl ProviderModelId {
    pub fn new(value: impl Into<String>) -> Result<Self, InvalidContract> {
        let value = value.into();
        if value.is_empty() || value.chars().any(char::is_control) {
            return Err(InvalidContract(
                "provider model identifier is empty or contains control characters",
            ));
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone)]
pub struct NativeRequest {
    pub model: ProviderModelId,
    pub body: Payload<Value>,
    pub headers: Vec<Header>,
    pub stream: bool,
}

impl NativeRequest {
    /// Presence matters even for null or zero. Providers may forbid the field itself.
    pub fn has_explicit_output_cap(&self, protocol: Protocol) -> bool {
        let body = self.body.get();
        match protocol {
            Protocol::ChatCompletions => {
                body.get("max_tokens").is_some() || body.get("max_completion_tokens").is_some()
            }
            Protocol::Responses => body.get("max_output_tokens").is_some(),
            Protocol::Messages => body.get("max_tokens").is_some(),
            Protocol::Gemini => ["generationConfig", "generation_config"]
                .iter()
                .any(|config| {
                    body[*config].get("maxOutputTokens").is_some()
                        || body[*config].get("max_output_tokens").is_some()
                }),
        }
    }

    /// Gemini encodes the model and streaming mode in the endpoint.
    pub fn matches_protocol(&self, protocol: Protocol) -> bool {
        let Some(body) = self.body.get().as_object() else {
            return false;
        };
        match protocol {
            Protocol::Gemini => !body.contains_key("model") && !body.contains_key("stream"),
            Protocol::ChatCompletions | Protocol::Responses | Protocol::Messages => {
                body.get("model").and_then(Value::as_str) == Some(self.model.as_str())
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum NativeEvent {
    Headers(ResponseMeta),
    Body(Payload<Vec<u8>>),
}

pub type NativeSink =
    Box<dyn FnMut(NativeEvent) -> OperationFuture<Result<(), DeliveryError>> + Send>;

#[derive(Debug, Clone)]
pub enum NativeOutput {
    Json(ResponseBody),
    Stream(ResponseMeta),
}

#[derive(Debug, Clone)]
pub struct NativeSuccess {
    pub output: NativeOutput,
    pub completed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeErrorKind {
    InvalidInput,
    Unsupported,
    Authentication,
    Permission,
    RateLimited,
    QuotaExhausted,
    Overloaded,
    Timeout,
    Transport,
    ProviderFailure,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct NativeFailure {
    pub kind: NativeErrorKind,
    pub response: Option<ResponseMeta>,
    pub body: Option<Payload<Vec<u8>>>,
    pub submitted: bool,
}
impl NativeFailure {
    pub fn unsent(kind: NativeErrorKind) -> Self {
        Self {
            kind,
            response: None,
            body: None,
            submitted: false,
        }
    }
    pub fn sent(kind: NativeErrorKind, response: Option<ResponseMeta>) -> Self {
        Self {
            kind,
            response,
            body: None,
            submitted: true,
        }
    }
}

impl From<NativeErrorKind> for NativeFailure {
    fn from(kind: NativeErrorKind) -> Self {
        Self::unsent(kind)
    }
}

pub type NativeCompletion = Result<NativeSuccess, NativeFailure>;

pub trait NativeProvider: Send + Sync {
    fn send(&self, request: NativeRequest, events: NativeSink)
    -> OperationFuture<NativeCompletion>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(body: Value) -> NativeRequest {
        NativeRequest {
            model: ProviderModelId::new("selected").unwrap(),
            body: Payload::new(body),
            headers: vec![],
            stream: false,
        }
    }

    #[test]
    fn output_caps_are_protocol_specific_and_include_wire_aliases() {
        use Protocol::*;
        for (body, protocols) in [
            (json!({"max_tokens": null}), vec![ChatCompletions, Messages]),
            (json!({"max_completion_tokens": 0}), vec![ChatCompletions]),
            (json!({"max_output_tokens": 1}), vec![Responses]),
            (
                json!({"generationConfig":{"maxOutputTokens": 1}}),
                vec![Gemini],
            ),
            (
                json!({"generation_config":{"max_output_tokens": 1}}),
                vec![Gemini],
            ),
            (
                json!({"generation_config":{"maxOutputTokens": 1}}),
                vec![Gemini],
            ),
            (json!({}), vec![]),
        ] {
            let request = request(body);
            for protocol in Protocol::ALL {
                assert_eq!(
                    request.has_explicit_output_cap(protocol),
                    protocols.contains(&protocol)
                );
            }
        }
    }

    #[test]
    fn endpoint_and_body_models_cannot_disagree() {
        for protocol in Protocol::ALL {
            assert!(!request(Value::Null).matches_protocol(protocol));
            assert!(!request(json!({"model":"other"})).matches_protocol(protocol));
            let input = json!({(protocol.input_field()): []});
            assert_eq!(
                request(input).matches_protocol(protocol),
                protocol == Protocol::Gemini
            );
            assert_eq!(
                request(json!({"model":"selected"})).matches_protocol(protocol),
                protocol != Protocol::Gemini
            );
        }
        assert!(!request(json!({"stream":false})).matches_protocol(Protocol::Gemini));
    }
}

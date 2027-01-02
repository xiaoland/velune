use super::{ExecutionBackend, Protocol, RequestProfile};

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

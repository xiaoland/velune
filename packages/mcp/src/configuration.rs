use serde::{Deserialize, Serialize};
use velune_ai::{ModelRate, QuotaLimit, RouteSpec};

use crate::{Code, Error, Object, Reference, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryKind {
    Harness,
    Provider,
    Schedule,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Discover {
    pub kind: DiscoveryKind,
    pub device: Option<String>,
    pub source: Option<String>,
    pub environment: Option<String>,
    pub gateway: Option<String>,
    pub source_directory: Option<String>,
    pub time_zone: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Configure {
    CreateFromCandidate {
        candidate: Candidate,
        fingerprint: String,
    },
    Create {
        #[serde(rename = "ref")]
        reference: String,
        value: NewConfiguration,
        expect_absent: ExpectAbsent,
    },
    Update {
        #[serde(rename = "ref")]
        reference: String,
        value: ConfigurationEdit,
        if_revision: String,
    },
    /// Preview a budget, quota move, or existing route without saving. Reuse the returned revision on update.
    Preview {
        #[serde(rename = "ref")]
        reference: String,
        value: GatewayEdit,
    },
    Validate {
        #[serde(rename = "ref")]
        reference: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ExpectAbsent {
    Absent,
}

impl Configure {
    pub fn remote_settings(&self) -> Option<RemoteSettingsSection> {
        match self.reference().parse().ok()? {
            Reference::Device {
                object: Object::Config(section),
                ..
            } => RemoteSettingsSection::parse(&section),
            _ => None,
        }
    }

    pub fn reference(&self) -> &str {
        match self {
            Self::CreateFromCandidate { candidate, .. } => candidate.reference(),
            Self::Create { reference, .. }
            | Self::Update { reference, .. }
            | Self::Preview { reference, .. }
            | Self::Validate { reference } => reference,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Candidate {
    Harness {
        candidate_ref: String,
        environment: String,
        name: Option<String>,
        gateway: Option<String>,
    },
    Provider {
        candidate_ref: String,
        source: String,
        gateway: String,
        model_keys: Vec<String>,
    },
}

impl Candidate {
    fn reference(&self) -> &str {
        match self {
            Self::Harness { candidate_ref, .. } | Self::Provider { candidate_ref, .. } => {
                candidate_ref
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NewConfiguration {
    /// The final segment of routes/{id} is the ASCII model ID. Use provider record keys or other route IDs as members.
    Route { route: RouteSpec },
    Harness {
        name: String,
        adapter: String,
        environment: String,
        gateway: Option<String>,
        binary: String,
        node_binary: Option<String>,
        agent_directory: Option<String>,
    },
    Provider {
        name: String,
        endpoint: String,
        protocol: ProviderProtocol,
        models: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ProviderProtocol {
    ChatCompletions,
    Responses,
    Messages,
    Gemini,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GatewayEdit {
    Route {
        route: RouteSpec,
    },
    /// Patch a provider. Omitted fields and null are unchanged. Supply [] to remove all limits.
    Budget {
        budget: Option<BudgetPatch>,
        limits: Option<Vec<QuotaLimit>>,
        #[serde(default)]
        clear_budget: bool,
    },
    /// Move one whole provider window rule atomically. Use the provider ref and the target route ID in the same gateway.
    MoveLimit {
        route_id: String,
        window_id: String,
        to: LimitOwner,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConfigurationEdit {
    Harness {
        name: Option<String>,
        enabled: Option<bool>,
        gateway: Option<String>,
        binary: Option<String>,
        node_binary: Option<String>,
        agent_directory: Option<String>,
    },
    Provider {
        name: Option<String>,
        add_models: Option<Vec<String>>,
    },
    Section {
        value: SectionValue,
    },
    #[serde(untagged)]
    Gateway(GatewayEdit),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LimitOwner {
    Provider,
    Route,
}

/// Replace only supplied groups. Amounts are USD cents, timestamps are Unix milliseconds.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BudgetPatch {
    pub free_models: Option<Vec<String>>,
    pub rates: Option<Vec<ModelRate>>,
    pub credits: Option<CreditPatch>,
    #[serde(default)]
    pub clear_credits: bool,
}

/// Omitted values are unchanged. Supply balanceCents and asOfMs together to
/// reconcile a manual balance, or useProviderBalance to remove the manual estimate.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreditPatch {
    pub reserve_cents: Option<u64>,
    pub balance_cents: Option<u64>,
    pub as_of_ms: Option<i64>,
    pub expires_at_ms: Option<i64>,
    #[serde(default)]
    pub clear_expiry: bool,
    #[serde(default)]
    pub use_provider_balance: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(
    tag = "section",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum SectionValue {
    OutlinePresentation(OutlinePresentation),
    LinkedConversationOpening(LinkedConversationOpening),
    UsageDisplay(UsageDisplay),
    ContextUsageDisplay(UsageDisplay),
    StatusLine(Vec<StatusLineItem>),
    RemoteRelay(RemoteRelayEdit),
    McpGateway(McpGatewayEdit),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteSettingsSection {
    Relay,
    Gateway,
}

impl RemoteSettingsSection {
    pub const ALL: [Self; 2] = [Self::Relay, Self::Gateway];

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|section| section.name() == value)
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Relay => "remote_relay",
            Self::Gateway => "mcp_gateway",
        }
    }

    pub fn forbidden() -> Error {
        Error::new(Code::Forbidden, "中继与 MCP 网关配置只允许在本机修改")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RemoteRelayEdit {
    pub add_urls: Option<Vec<String>>,
    pub remove_urls: Option<Vec<String>>,
    pub built_in: Option<bool>,
    pub set_credential: Option<RelayCredentialInput>,
    pub remove_credential_url: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RelayCredentialInput {
    pub url: String,
    #[cfg_attr(feature = "server", schemars(extend("writeOnly" = true)))]
    pub token: Option<String>,
    #[cfg_attr(feature = "server", schemars(extend("writeOnly" = true)))]
    pub token_file: Option<String>,
}

impl std::fmt::Debug for RelayCredentialInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("RelayCredentialInput([REDACTED])")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct McpGatewayEdit {
    pub mcp_url: String,
    pub gateway_id: String,
}

macro_rules! section_options {
    ($name:ident { $($variant:ident),+ }) => {
        #[derive(Debug, Clone, Copy, Serialize, Deserialize)]
        #[cfg_attr(feature = "server", derive(schemars::JsonSchema))]
        #[serde(rename_all = "camelCase")]
        pub enum $name { $($variant),+ }
    };
}
section_options!(OutlinePresentation { Popover, InPlace });
section_options!(LinkedConversationOpening {
    CurrentTab,
    NewTab,
    Sheet,
    NewWindow
});
section_options!(UsageDisplay { Used, Remaining });
section_options!(StatusLineItem {
    ContextUsage,
    SessionTokens,
    WorkingDirectory,
    RateLimits,
    SessionCost
});

pub fn parse_revision(value: &str) -> Result<u64> {
    value
        .parse()
        .ok()
        .filter(|n: &u64| n.to_string() == value)
        .ok_or_else(|| {
            Error::new(
                Code::InvalidArgument,
                "if_revision 须使用读取结果中的十进制修订号",
            )
        })
}

pub mod acp;
mod api_account;
mod billing;
pub use billing::*;
pub mod authentication;
mod catalog;
mod change_feed;
mod cloudflare_provisioning;
mod cohub_agent;
mod command;
mod composer;
mod composer_slash;
mod conversation_management;
mod conversation_menu;
pub use composer::*;
pub use composer_slash::*;
pub use conversation_management::*;
pub use conversation_menu::*;
mod scheduled_tasks;
pub use scheduled_tasks::*;
mod agent_rows;
pub use agent_rows::*;
mod session_info;
pub use session_info::*;
mod token_display;
pub use token_display::*;
pub mod config;
mod project_library;
pub use project_library::*;
mod conversation_order;
mod failure;
mod first_turn;
mod handoff;
mod list_projection;
mod next_turn;
mod observed_analytics;
mod provider_account;
mod provider_analytics;
pub use observed_analytics::*;
pub mod executable;
mod provider_template;
mod quota_display;
mod quota_text;
pub mod records;
pub mod resource_library;
mod runtime_auto_compaction;
pub mod runtime_catalog;
pub mod runtime_execution;
mod runtime_start;
mod runtime_workspace;
pub mod transcript_delivery;
mod transcript_link;
pub use transcript_link::*;
pub mod transcript_wire;
mod workspace_projection;
pub use acp::*;
pub use api_account::{ApiAccountService, api_account_service, can_report_usd_balance};
pub use authentication::*;
pub use catalog::*;
pub use change_feed::*;
pub use cloudflare_provisioning::*;
pub use cohub_agent::*;
pub use command::*;
pub use config::*;
pub use conversation_order::*;
pub use executable::*;
pub use failure::*;
pub use first_turn::*;
pub use handoff::*;
pub use list_projection::*;
pub use next_turn::*;
pub use provider_account::*;
pub use provider_analytics::*;
pub use provider_template::{
    ProviderTemplate, ProviderTemplateKind, SubscriptionModel, SubscriptionModelSource,
    provider_quota_sources, provider_subscription_template, provider_templates,
};
pub use quota_display::*;
pub use quota_text::*;
pub use records::*;
pub use resource_library::*;
pub use runtime_auto_compaction::*;
pub use runtime_execution::*;
pub use runtime_management::*;
pub use runtime_start::*;
pub use runtime_workspace::*;
pub use transcript_delivery::*;
pub use velune_conversation as conversation;
pub use velune_conversation::bytes;
pub use velune_conversation::resources as runtime_management;
pub use velune_conversation::{
    AutoCompactionSetting, BackgroundTaskInfo, BackgroundTaskList, BackgroundTaskOutput,
    BackgroundTaskOutputStatus, BackgroundTaskStatus, ModelAutoCompaction,
};
pub use workspace_projection::*;

#[derive(Clone, Debug, Default, Eq, PartialEq, uniffi::Record)]
pub struct ShutdownImpact {
    #[uniffi(default = None)]
    pub blocking_failure: Option<failure::ApplicationFailure>,
    #[uniffi(default = [])]
    pub affected_work: Vec<ShutdownWork>,
    pub stopping_work_count: u32,
    pub resumable_stopping_work_count: u32,
    pub non_restorable_stopping_queued_message_count: u32,
    #[uniffi(default = 0)]
    pub stopping_queued_message_count: u32,
    pub detaching_work_count: u32,
    pub detaching_queued_message_count: u32,
    pub detaching_pending_interaction_count: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ShutdownWorkKind {
    Turn,
    BackgroundTask,
    PendingOperation,
    Interaction,
    QueuedInput,
    Login,
    Handoff,
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ShutdownSession {
    pub runtime_name: String,
    pub detaches: bool,
    pub resumable: bool,
    pub turn_source: Option<ShutdownTurnSource>,
    pub terminal_count: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ShutdownTurnSource {
    Scheduled,
    Collaboration,
    PreviousCollaboration,
}

#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct ShutdownWork {
    #[uniffi(default = None)]
    pub session: Option<ShutdownSession>,
    pub kind: ShutdownWorkKind,
    pub id: String,
    pub title: Option<String>,
}

uniffi::setup_scaffolding!();

pub type StringMap = std::collections::BTreeMap<String, String>;
uniffi::custom_type!(StringMap, std::collections::HashMap<String, String>, {
    remote,
    lower: |map| map.into_iter().collect(),
    try_lift: |map| Ok(map.into_iter().collect()),
});
pub type WeightMap = std::collections::BTreeMap<String, u32>;
uniffi::custom_type!(WeightMap, std::collections::HashMap<String, u32>, {
    remote,
    lower: |map| map.into_iter().collect(),
    try_lift: |map| Ok(map.into_iter().collect()),
});

pub type RouteQuotaMap = std::collections::BTreeMap<String, Vec<config::QuotaLimit>>;
uniffi::custom_type!(RouteQuotaMap, std::collections::HashMap<String, Vec<config::QuotaLimit>>, {
    remote,
    lower: |map| map.into_iter().collect(),
    try_lift: |map| Ok(map.into_iter().collect()),
});

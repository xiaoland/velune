pub mod creation;
pub use velune_conversation as conversation;
pub(crate) mod background;

mod client;
pub(crate) mod elicitation;
pub mod model_projection;
mod process_tree;
#[cfg(feature = "receive-budget-test-support")]
#[doc(hidden)]
pub use process_tree::{gate_process_reap_for_test, hold_process_reap_for_test};
mod transport;
pub use transport::{WriteCompletion, WriteFact};
mod projection;

pub use client::*;
pub use projection::{PiProjection, PiResumeContext};
mod pi_dialogs;
mod pi_session;
pub use pi_session::{PiSession, compaction_reserves as pi_compaction_reserves};

pub mod acp;
pub mod acp_adapter;
pub mod activity;
pub mod authentication;
pub mod cohub;
pub mod control;
pub mod devin;
pub mod probe;
pub mod provider_inventory;
pub mod provider_source;
#[doc(hidden)]
pub mod reaping;

pub mod execution;
mod live;
pub mod send_plan;
pub use live::{BackgroundWork, LiveConversation, LiveError, LiveResult};
pub mod history;
pub mod import;
pub mod management;
pub mod mcp;
pub mod native;
pub mod projects;
pub mod version;
pub mod work;

pub mod transcript;

mod attachment;
pub use attachment::{ImageType, TurnImage};

#[derive(Debug, Clone)]
pub struct TurnInput {
    pub text: String,
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    pub images: Vec<TurnImage>,
}

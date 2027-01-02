pub mod auth;
pub mod config;
mod failures;
pub mod history;
mod pool;
pub mod session;
#[cfg(test)]
mod tests;

pub use auth::{CohubLogin, RuntimeAuthStatus, inspect as inspect_auth, logout as logout_auth};
pub use config::{CohubConfig, CohubEndpointConfig};
pub use history::{
    CohubHistoryPage, CohubHistoryRead, ensure_home_space, fork_conversation,
    list_active_conversations, list_models, list_projects, read_session, read_session_history_page,
    read_summary, rename_session, set_archived,
};
pub use session::{
    CohubOpen, CohubPromptKind, CohubPromptReceipt, CohubPromptSource, CohubPromptTicket,
    CohubResumeSeed, CohubSession,
};

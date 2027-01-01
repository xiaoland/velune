use crate::config::RuntimeKind;
use std::path::PathBuf;
use velune_agent_runtime::{
    execution::{ExecutionTarget, RuntimeEnvironmentSettings},
    probe::ProbeBudget,
};

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Capture {
    Claude(ClaudeLogin),
    Devin {
        target: ExecutionTarget,
        home: Option<PathBuf>,
        settings: RuntimeEnvironmentSettings,
    },
}
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ClaudeLogin {
    pub(crate) binary: PathBuf,
    pub(crate) target: ExecutionTarget,
    pub(crate) home: Option<PathBuf>,
    pub(crate) directory: PathBuf,
    pub(crate) settings: RuntimeEnvironmentSettings,
}
impl Capture {
    pub(crate) fn supported(kind: RuntimeKind) -> bool {
        matches!(kind, RuntimeKind::ClaudeCode | RuntimeKind::Devin)
    }
    pub(crate) fn read(
        &self,
        ttl_ms: i64,
        budget: &ProbeBudget,
    ) -> Result<Vec<velune_gateway::QuotaWindow>, ()> {
        match self {
            Self::Devin {
                target,
                home,
                settings,
            } => crate::devin_quota::read_native(target, home.as_deref(), settings, ttl_ms, budget),
            Self::Claude(login) => {
                let output = velune_agent_runtime::native::claude_subscription_usage_at(
                    &login.target,
                    &login.binary,
                    &login.directory,
                    login.home.as_deref(),
                    &login.settings,
                    budget,
                )
                .map_err(|_| ())?;
                crate::claude_quota::parse_control(&output, ttl_ms)
            }
        }
    }
}

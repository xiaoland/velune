use crate::{acp::ConfigOption, devin};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The configured runtime selects the adapter. A peer's advertised identity
/// is display data and never participates in dispatch.
#[derive(Clone, PartialEq, Eq)]
pub enum Adapter {
    Generic {
        args: Vec<String>,
        environment: BTreeMap<String, String>,
    },
    Devin,
}

#[derive(Default)]
pub(crate) struct Extensions {
    pub new_session_meta: Option<Value>,
    pub mid_turn_prompts: bool,
}

impl Adapter {
    pub(crate) fn launch(
        &self,
        target: &crate::execution::ExecutionTarget,
        home: Option<&std::path::Path>,
    ) -> (Vec<String>, BTreeMap<String, String>) {
        match self {
            Self::Generic { args, environment } => (args.clone(), environment.clone()),
            Self::Devin => (
                vec![devin::ACP_COMMAND.into()],
                devin::environment(target, home),
            ),
        }
    }

    pub(crate) fn negotiate(&self, meta: Option<&Map<String, Value>>) -> Extensions {
        match self {
            Self::Generic { .. } => Extensions::default(),
            Self::Devin => devin::negotiate(meta),
        }
    }

    /// Interpret a structured error using only the explicitly selected adapter.
    pub fn rate_limit(&self, error: &Value) -> Option<crate::conversation::RateLimit> {
        match self {
            Self::Generic { .. } => None,
            Self::Devin => devin::rate_limit(error, time::OffsetDateTime::now_utc()),
        }
    }

    pub(crate) fn permission<'a>(&self, options: &'a [ConfigOption]) -> Option<&'a ConfigOption> {
        match self {
            Self::Generic { .. } => None,
            Self::Devin => options.iter().find(|option| option.id == "mode"),
        }
    }

    pub(crate) fn effort<'a>(&self, options: &'a [ConfigOption]) -> Option<&'a ConfigOption> {
        match self {
            Self::Generic { .. } => None,
            Self::Devin => devin::effort(options),
        }
    }
}

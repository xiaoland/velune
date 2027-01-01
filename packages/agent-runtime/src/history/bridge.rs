use super::{Error, HistoryConfig, HistoryError, HistoryFailureKind, RuntimeKind};
use serde::Serialize;
use std::path::Path;

/// Each operation sends only the fields its helper consumes.
#[derive(Serialize)]
#[serde(
    tag = "operation",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(super) enum Request<'a> {
    Index,
    SetPin {
        native_id: &'a str,
        pinned: bool,
    },
    PreviewIndex {
        limit: usize,
        included: &'a [String],
        excluded: &'a [String],
    },
    Summaries {
        native_ids: &'a [String],
        paths: &'a std::collections::HashMap<String, std::path::PathBuf>,
        seeds: &'a std::collections::HashMap<String, super::SummarySeed>,
    },
    Title {
        native_id: &'a str,
    },
    BackgroundTasks {
        native_id: &'a str,
        cursor: Option<&'a super::claude_tasks::Cursor>,
    },
    BackgroundOutput {
        native_id: &'a str,
        project: Option<&'a str>,
        task_id: &'a str,
        path: &'a str,
    },
    Read {
        native_id: &'a str,
        known_revision: Option<&'a str>,
    },
    TurnUsage {
        native_id: &'a str,
        anchor_id: &'a str,
        tail_bytes: u64,
    },
    ContainsReplayMessage {
        native_id: &'a str,
        before_message_id: &'a str,
        through_message_id: Option<&'a str>,
    },
    ExportContext {
        native_id: &'a str,
        before_message_id: Option<&'a str>,
        through_message_id: Option<&'a str>,
        expected_end: Option<&'a str>,
    },
    ExportContextWithoutMany {
        native_id: &'a str,
        without_message_ids: &'a [String],
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Envelope<'a> {
    provider: &'static str,
    home: &'a Path,
    roots: [&'a Path; 1],
    runtime_id: &'a str,
    #[serde(flatten)]
    request: Request<'a>,
}

impl Request<'_> {
    pub(super) fn run(
        self,
        config: &HistoryConfig,
        runtime_id: &str,
    ) -> Result<Vec<u8>, HistoryError> {
        if !matches!(config.kind, RuntimeKind::DeepSeek | RuntimeKind::ClaudeCode) {
            return Err(HistoryError::new(
                HistoryFailureKind::UnsupportedProvider,
                "validate",
            ));
        }
        // Claude receives its Python reader on stdin, without a Node installation
        // or a deployed resources directory in the guest.
        let mut paths = vec![&config.root, &config.home];
        if config.kind == RuntimeKind::DeepSeek {
            paths.extend([&config.node_binary, &config.resources_directory]);
        }
        for path in paths {
            if config.execution.validate_path(path).is_err() {
                return Err(HistoryError::new(
                    HistoryFailureKind::InvalidConfiguration,
                    "validate",
                ));
            }
        }
        let provider = if config.kind == RuntimeKind::ClaudeCode {
            "claude-code"
        } else {
            "deepseek"
        };
        let request = Envelope {
            provider,
            home: &config.home,
            roots: [&config.root],
            runtime_id,
            request: self,
        };
        let mut prepared = if config.kind == RuntimeKind::ClaudeCode {
            config.execution.python_helper(
                "claude_history.py",
                concat!(
                    include_str!("../../resources/claude_context.py"),
                    "\n",
                    include_str!("../../resources/claude_summary.py"),
                    "\n",
                    include_str!("../../resources/claude_pins.py"),
                    "\n",
                    include_str!("../../resources/claude_background.py"),
                    "\n",
                    include_str!("../../resources/claude_history.py")
                ),
            )
        } else {
            let mut command = velune_process::command(&config.node_binary);
            command.arg(config.execution.join_path(
                &config.resources_directory,
                Path::new("huihua_sessions.mts"),
            ));
            command.into()
        };
        let input = serde_json::to_vec(&request).map_err(|error| {
            HistoryError::new(HistoryFailureKind::BridgeContract, "request")
                .with_detail(error.to_string())
        })?;
        prepared.command.env("CLAUDE_CONFIG_DIR", &config.home);
        config
            .execution
            .output_with_settings(
                prepared,
                Some(input),
                config.os_home.as_deref(),
                &config.environment_settings,
            )
            .map_err(Error::from)
            .map_err(|error| {
                let kind =
                    super::cage_history_kind(error.code()).unwrap_or_else(|| match error.code() {
                        "spawn" => HistoryFailureKind::Spawn,
                        "timeout" => HistoryFailureKind::Timeout,
                        "process_exit" => HistoryFailureKind::ProcessExit,
                        _ => HistoryFailureKind::Transport,
                    });
                HistoryError::new(kind, "helper").with_detail(error.detail())
            })
    }
}

pub fn set_pin(
    config: &HistoryConfig,
    native_id: &str,
    pinned: bool,
) -> Result<bool, HistoryError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Receipt {
        contract_version: u32,
        native_id: String,
        pinned: bool,
        changed: bool,
    }
    let bytes = Request::SetPin { native_id, pinned }.run(config, "")?;
    let receipt: Receipt = serde_json::from_slice(&bytes).map_err(|_| {
        let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
        match response["error"]["code"].as_str() {
            Some("pin_unconfirmed") | None => {
                HistoryError::new(HistoryFailureKind::BridgeContract, "set_pin")
            }
            Some(code) => {
                HistoryError::new(HistoryFailureKind::ProviderRead, "set_pin").with_detail(code)
            }
        }
    })?;
    if receipt.contract_version != 1 || receipt.native_id != native_id || receipt.pinned != pinned {
        return Err(HistoryError::new(
            HistoryFailureKind::BridgeContract,
            "set_pin",
        ));
    }
    Ok(receipt.changed)
}

//! A launch owns a private overlay, never a second history or login directory.
use super::*;
use crate::native::SessionResources;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Layer {
    files: BTreeMap<String, (Vec<u8>, bool)>,
    hooks: BTreeMap<String, Vec<Value>>,
    instructions: Vec<String>,
}
impl std::fmt::Debug for Layer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Layer")
            .field("file_count", &self.files.len())
            .finish_non_exhaustive()
    }
}
impl Layer {
    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.hooks.is_empty() && self.instructions.is_empty()
    }
    pub(super) fn add(
        &mut self,
        kind: RuntimeKind,
        canonical: &Canonical,
        files: Vec<RenderedFile>,
    ) -> Result<()> {
        let prefix = match canonical {
            Canonical::Hook { config } => {
                self.hooks
                    .entry(config.event.clone())
                    .or_default()
                    .push(hooks::group(config)?);
                return Ok(());
            }
            Canonical::Instructions { body } => {
                self.instructions.push(body.clone());
                return Ok(());
            }
            Canonical::Skill { .. } => "skills",
            Canonical::Command { .. } => "prompts",
            Canonical::Subagent { .. } => "agents",
            Canonical::PathRule { .. } if kind == RuntimeKind::Devin => "user/.devin/rules",
            Canonical::PathRule { .. } | Canonical::CommandPolicy { .. } => "rules",
            _ => return Err(Error::new(ErrorCode::Unsupported, "资源没有原生文件位置")),
        };
        for file in files {
            let path = format!("{prefix}/{}", file.key.path);
            if self
                .files
                .insert(path, (file.bytes, file.executable.unwrap_or(false)))
                .is_some()
            {
                return Err(Error::new(ErrorCode::Invalid, "会话资源文件重名"));
            }
        }
        Ok(())
    }
}

/// Immutable input for any number of executions. No path in here is a live
/// lease. Only the target process creates a directory or may release one.
#[derive(PartialEq, Eq)]
pub struct LaunchPlan(Vec<u8>);

#[cfg(test)]
mod tests;

pub fn prepare(
    kind: RuntimeKind,
    items: &[OverlayInput<'_>],
    target: &ExecutionTarget,
    projection: &Path,
    original: Option<&Path>,
) -> Result<SessionResources> {
    let mut overlay = build_overlay(kind, items, Path::new(""))?;
    let plan = if overlay.files.is_empty() && overlay.home.is_empty() {
        None
    } else {
        let invalid = || Error::new(ErrorCode::Invalid, "会话资源需要有效的执行目录");
        target.validate_path(projection).map_err(|_| invalid())?;
        let source = if overlay.home.is_empty() {
            None
        } else {
            let path = original.ok_or_else(invalid)?;
            target.validate_path(path).map_err(|_| invalid())?;
            Some(path)
        };
        // File arguments are relative to a new execution directory chosen on
        // the target. Codex -c options are ordinary flags, not file arguments.
        let args = if overlay.files.is_empty() {
            Vec::new()
        } else {
            let args = std::mem::take(&mut overlay.args);
            if !args.len().is_multiple_of(2) {
                return Err(invalid());
            }
            args.as_chunks::<2>()
                .0
                .iter()
                .map(|pair| [pair[0].clone(), pair[1].replace('\\', "/")])
                .collect()
        };
        let files: Vec<_> = overlay
            .home
            .files
            .into_iter()
            .map(|(name, (bytes, executable))| json!([name, STANDARD.encode(bytes), executable]))
            .collect();
        let extra: Vec<_> = overlay
            .files
            .into_iter()
            .map(|(path, bytes)| {
                json!([
                    path.to_string_lossy().replace('\\', "/"),
                    STANDARD.encode(bytes),
                    false
                ])
            })
            .collect();
        let data = json!({
            "projection":projection, "source": source, "args":args,
            "kind":kind.id(), "files":files, "extra":extra,
            "hooks":overlay.home.hooks, "instructions":overlay.home.instructions,
        });
        Some(Arc::new(LaunchPlan(
            serde_json::to_vec(&data).map_err(|_| invalid())?,
        )))
    };
    Ok(SessionResources {
        args: overlay.args,
        plan,
        output_style: overlay.output_style,
        acp_servers: overlay.acp_servers,
    })
}

impl SessionResources {
    /// File contents travel in the startup pipe, outside of argv and reconnect replay.
    pub(crate) fn launch(
        &self,
        target: &ExecutionTarget,
        command: std::process::Command,
    ) -> crate::execution::PreparedCommand {
        let Some(plan) = &self.plan else {
            return command.into();
        };
        let mut run =
            target.python_launch("velune_execution_home.py", include_str!("session_home.py"));
        run.command
            .arg(command.get_program())
            .args(command.get_args());
        for (key, value) in command.get_envs() {
            if let Some(value) = value {
                run.command.env(key, value);
            } else {
                run.command.env_remove(key);
            }
        }
        if let Some(cwd) = command.get_current_dir() {
            run.command.current_dir(cwd);
        }
        run.input_prefix
            .extend_from_slice(&(plan.0.len() as u64).to_be_bytes());
        run.input_prefix.extend_from_slice(&plan.0);
        run
    }
}

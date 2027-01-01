use super::{Error, Result, claude};
use crate::{execution::ExecutionTarget, version::RuntimeKind};
use std::{path::Path, process::Command};

pub fn interactive_history_command(
    kind: RuntimeKind,
    binary: &Path,
    node: Option<&Path>,
    native_id: &str,
    agent_dir: &Path,
    home: Option<&Path>,
    settings: &crate::execution::RuntimeEnvironmentSettings,
) -> Result<Command> {
    let target = ExecutionTarget::Local;
    target.validate_path(binary)?;
    target.validate_path(agent_dir)?;
    let command = match kind {
        RuntimeKind::Codex166 => {
            let mut command = velune_process::command(binary);
            command
                .args(["resume", "--", native_id])
                .env("CODEX_HOME", agent_dir);
            if let Some(node_dir) = node.and_then(Path::parent) {
                let path = std::env::var_os("PATH").unwrap_or_default();
                let paths =
                    std::iter::once(node_dir.to_path_buf()).chain(std::env::split_paths(&path));
                command.env(
                    "PATH",
                    std::env::join_paths(paths).map_err(|error| Error::new(error.to_string()))?,
                );
            }
            command
        }
        RuntimeKind::ClaudeCode => {
            let mut command = velune_process::command(binary);
            command.args(["--resume", native_id]);
            claude::configure_claude_config_directory(&mut command, &target, agent_dir, home);
            command
        }
        RuntimeKind::Pi => {
            if !Path::new(native_id).is_file() {
                return Err(Error::new("Pi 原生会话文件已不可用"));
            }
            let node = node.ok_or_else(|| Error::new("Pi 缺少 Node 入口"))?;
            let cli = crate::version::resolve_pi_binary_at(binary, node, &target, home, settings)
                .map_err(|error| Error::new(error.to_string()))?;
            let mut command = velune_process::command(node);
            command
                .arg(cli)
                .args(["--session", native_id])
                .env("PI_CODING_AGENT_DIR", agent_dir);
            command
        }
        RuntimeKind::DeepSeek => {
            let node = node.ok_or_else(|| Error::new("DeepSeek Harness 缺少 Node 入口"))?;
            target.validate_path(node)?;
            let mut command = velune_process::command(node);
            command
                .arg(binary)
                .args(["--profile", "tui", "--resume", native_id])
                .env("DSH_HOME", agent_dir);
            command
        }
        RuntimeKind::Devin => {
            let mut command = velune_process::command(binary);
            let environment = crate::devin::environment(&target, home);
            command.args(["--resume", native_id]).envs(environment);
            command
        }
        RuntimeKind::Acp | RuntimeKind::Cohub => {
            return Err(Error::new("此代理暂不支持原生查看"));
        }
    };
    Ok(target
        .prepare_with_settings(command, home, settings)?
        .command)
}

pub fn custom_history_command(
    binary: &Path,
    args: Vec<String>,
    home: Option<&Path>,
    settings: &crate::execution::RuntimeEnvironmentSettings,
) -> Result<Command> {
    let target = ExecutionTarget::Local;
    target.validate_path(binary)?;
    let mut command = velune_process::command(binary);
    command.args(args);
    Ok(target
        .prepare_with_settings(command, home, settings)?
        .command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepseek_native_view_requests_the_tui_profile_and_original_session() {
        let root = std::env::temp_dir();
        let node = root.join("node");
        let binary = root.join("dsh.js");
        let agent_dir = root.join("dsh-home");
        let command = interactive_history_command(
            RuntimeKind::DeepSeek,
            &binary,
            Some(&node),
            "session-existing",
            &agent_dir,
            None,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(command.get_program(), node);
        let mut args = command.get_args();
        assert_eq!(args.next(), Some(binary.as_os_str()));
        assert!(args.eq(["--profile", "tui", "--resume", "session-existing"]));
        assert!(
            command.get_envs().any(|(name, value)| {
                name == "DSH_HOME" && value == Some(agent_dir.as_os_str())
            })
        );
    }
}

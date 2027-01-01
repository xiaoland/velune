//! A Devin subscription is a model backend. Its private CLI process receives
//! only this request's instructions and tool bridge, never an agent workspace.
use crate::acp_subscription::{Workspace, target};
use std::path::{Path, PathBuf};
use velune_agent_runtime::{acp_adapter::Adapter, execution::ExecutionTarget};
use velune_ai::{NativeErrorKind as Error, OperationFuture};
use velune_ai_provider::acp_cli::{Launch, Process, SessionProfile};
use velune_process::command;

const SETTINGS: &str = r#"{
    "subagents_enabled":false,
    "permissions":{
        "allow":["mcp__velune__*"],
        "deny":["read","edit","grep","glob","exec","Fetch(*)"]
    },
    "read_config_from":{
        "agents_standard":true,"cursor":false,"windsurf":false,"claude":false,
        "copilot":false,"codex":false,"kiro":false,"opencode":false,"zed":false
    }
}"#;

#[derive(Clone)]
pub(crate) struct Launcher {
    binary: String,
    destination: Option<String>,
}

impl Launcher {
    pub(crate) fn new(binary: String, destination: Option<String>) -> Self {
        Self {
            binary,
            destination,
        }
    }

    fn prepare_process(
        binary: &str,
        target: ExecutionTarget,
        bridge: &str,
        instructions: &str,
    ) -> Result<Process, Error> {
        // The provider runs in a disposable directory. Only the caller's MCP
        // tools can reach the actual workspace, even for same-named built-ins.
        let bridged;
        let instructions = if bridge.is_empty() {
            instructions
        } else {
            bridged = format!(
                "{instructions}\n\nWorkspace tools\n\
                 This CLI runs in an empty temporary directory. The caller owns the workspace. \
                 Use only the tools from the velune MCP server (mcp__velune__*) for workspace operations, \
                 including reading files, searching, editing, and running commands. \
                 Built-in tools with similar names are disabled. Do not request local access. \
                 If the required tool is unavailable, report the missing tool to the caller."
            );
            &bridged
        };
        let workspace = Workspace::create(
            target,
            &[
                (".config/devin/config.json", SETTINGS, 0o600),
                (".config/devin/AGENTS.md", instructions, 0o600),
                ("work/.devin/config.json", "{}", 0o600),
            ],
        )
        .map_err(|_| Error::Transport)?;
        link_login(&workspace)?;
        let home = &workspace.path;
        let mut child = command(binary);
        child
            .current_dir(home.join("work"))
            .args(["acp", "--process-model", "in-process"])
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .env("XDG_STATE_HOME", home.join(".local/state"))
            .env_remove("DEVIN_MODEL")
            .env_remove("DEVIN_REFUSAL_FALLBACK")
            .env_remove("DEVIN_PERMISSION_MODE");
        let profile = SessionProfile {
            effort_option: Some("thought_level"),
            supports_mid_turn_prompts: Some(|capabilities| {
                velune_agent_runtime::devin::supports_mid_turn_prompts(
                    capabilities["_meta"].as_object(),
                )
            }),
            classify_error: Some(|error| {
                Adapter::Devin.rate_limit(error).map(|_| Error::RateLimited)
            }),
            ..Default::default()
        };
        workspace.prepare(child, bridge, profile)
    }
}

impl Launch for Launcher {
    fn prepare(
        &self,
        loopback_mcp: String,
        system: String,
    ) -> OperationFuture<Result<Process, Error>> {
        let launcher = self.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let host = target(&launcher.binary, launcher.destination.as_deref())?;
                Self::prepare_process(&launcher.binary, host, &loopback_mcp, &system)
            })
            .await
            .map_err(|_| Error::Transport)?
        })
    }
}

// Keep the CLI's own credential store on the execution host. Sharing the
// entire data directory would add gateway requests to the user's session list.
pub(super) fn login_path(home: Option<&Path>) -> Option<PathBuf> {
    if let Some(home) = home {
        return Some(home.join(".local/share/devin/credentials.toml"));
    }
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/share")))
        .map(|root| root.join("devin/credentials.toml"))
}

fn link_login(workspace: &Workspace) -> Result<(), Error> {
    let private = workspace.path.join(".local/share/devin");
    if workspace.target.is_local() {
        link_local(&login_path(None).ok_or(Error::Authentication)?, &private)
    } else {
        let mut helper = command("python3");
        helper
            .args([
                "-c",
                r#"
import os, sys
root=os.environ.get("XDG_DATA_HOME","")
if not os.path.isabs(root):
    root=os.path.expanduser("~/.local/share")
login=os.path.join(root,"devin","credentials.toml")
if os.path.isfile(login):
    os.makedirs(sys.argv[1],mode=0o700)
    os.symlink(login,os.path.join(sys.argv[1],"credentials.toml"))
    print("bound")
"#,
            ])
            .arg(private);
        let reply = workspace
            .target
            .output(helper, None, None)
            .map_err(|_| Error::Transport)?;
        if reply == b"bound\n" {
            Ok(())
        } else {
            Err(Error::Authentication)
        }
    }
}

#[cfg(unix)]
fn link_local(login: &Path, directory: &Path) -> Result<(), Error> {
    if !login.is_file() {
        return Err(Error::Authentication);
    }
    std::fs::create_dir_all(directory).map_err(|_| Error::Transport)?;
    std::os::unix::fs::symlink(login, directory.join("credentials.toml"))
        .map_err(|_| Error::Transport)
}

#[cfg(not(unix))]
fn link_local(_: &Path, _: &Path) -> Result<(), Error> {
    Err(Error::Unsupported)
}

#[cfg(all(test, unix))]
#[test]
fn ssh_catalog_uses_the_guest_login_and_cleans_up_the_guest_profile() {
    use std::time::Duration;
    use velune_agent_runtime::execution::SshTarget;
    use velune_test_support::{TempRoot, wait_until};

    // Run the real guest bootstrap through a private SSH stand-in. Only the
    // guest has the synthetic login. Forwarding commands are not supported.
    let root = TempRoot::new("devin-ssh");
    let binary = root.executable(
        "devin",
        include_str!("../tests/fixtures/devin-provider/fake-devin.py"),
    );
    root.write("data/devin/credentials.toml", "guest-only");
    root.write("data/devin/daily-session", "untouched");
    let ssh = root.executable(
        "ssh",
        r#"#!/usr/bin/env python3
import os, pathlib, shlex, sys
root = pathlib.Path(__file__).parent
assert sys.argv[-2] == "guest"
cmd = shlex.split(sys.argv[-1])
assert cmd[:2] == ["python3", "-c"]
os.environ.update(HOME=str(root), XDG_DATA_HOME=str(root / "data"), DEVIN_MODEL="guest-default")
os.execvp(cmd[0], cmd)
"#,
    );
    let host = ExecutionTarget::Ssh(SshTarget {
        binary: ssh,
        destination: "guest".into(),
        port: None,
    });
    let process = Launcher::prepare_process(binary.to_str().unwrap(), host, "", "").unwrap();
    let profile = PathBuf::from(&process.cwd).parent().unwrap().to_owned();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let catalog = runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(15),
            velune_ai_provider::acp_cli::probe_models(process),
        )
        .await
        .unwrap()
        .unwrap()
    });
    assert_eq!(catalog[1].id, "explicit-variant");
    assert!(wait_until(Duration::from_secs(10), || !profile.exists()));
    assert_eq!(
        std::fs::read_to_string(root.join("data/devin/credentials.toml")).unwrap(),
        "guest-only"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("data/devin/daily-session")).unwrap(),
        "untouched"
    );
}

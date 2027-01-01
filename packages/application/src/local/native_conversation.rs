use super::*;
use std::process::Command;
use velune_agent_runtime::execution::RuntimeEnvironmentSettings;

pub(crate) enum NativeConversationLaunch {
    Browser(url::Url),
    Terminal(Box<TerminalConversationLaunch>),
}

pub(crate) struct TerminalConversationLaunch {
    frontend: TerminalFrontend,
    cwd: Option<PathBuf>,
    os_home: Option<PathBuf>,
    environment: RuntimeEnvironmentSettings,
}

enum TerminalFrontend {
    Harness {
        kind: RuntimeKind,
        binary: PathBuf,
        node: Option<PathBuf>,
        native_id: String,
        agent_dir: PathBuf,
    },
    Custom {
        binary: PathBuf,
        args: Vec<String>,
    },
}

impl CoreRuntime {
    pub(crate) fn native_conversation_launch(
        &self,
        runtime_id: &str,
        conversation_id: &str,
    ) -> Result<NativeConversationLaunch, RuntimeError> {
        let address = self.conversation_source_address(runtime_id, conversation_id)?;
        let runtime_id = address.source_runtime_id.as_str();
        let tail = self
            .conversation_links
            .iter()
            .find(|link| link.id == conversation_id)
            .and_then(|link| link.segments.last());
        let (runtime_id, native_conversation_id) = match tail {
            Some(tail) if !tail.deleted => (
                tail.runtime_instance_id.as_str(),
                tail.native_conversation_id.as_str(),
            ),
            Some(tail) => {
                return Err(RuntimeError::not_found(
                    "原生会话",
                    &tail.native_conversation_id,
                ));
            }
            None => (runtime_id, conversation_id),
        };
        let runtime = self
            .resolve_runtime_address(runtime_id)
            .require_configured()?
            .instance();
        if tail.is_some_and(|segment| segment.runtime_type_id != runtime.type_id) {
            return Err(RuntimeError::invalid("会话来源代理 已变更"));
        }
        let native_id = native_conversation_id
            .strip_prefix(runtime_id)
            .and_then(|suffix| suffix.strip_prefix(':'))
            .ok_or_else(|| {
                RuntimeError::invalid_conversation_id(native_conversation_id, runtime_id)
            })?;
        let active = std::iter::once(&self.session)
            .chain(&self.parked)
            .filter(|session| session.side.is_none() && session.unsubmitted_draft.is_none())
            .filter_map(session::Session::projected)
            .find(|snapshot| snapshot.conversation.id == native_conversation_id)
            .map(|snapshot| &snapshot.conversation);
        let listed = self
            .listed_summary(runtime, native_conversation_id)
            .or_else(|| {
                self.listed_sources()
                    .get(native_conversation_id)
                    .map(|source| source.summary.clone())
            });
        let summary = active.or(listed.as_deref());
        if summary.is_some_and(|summary| summary.parent_conversation_id.is_some()) {
            return Err(RuntimeError::unsupported("请从父会话查看其子 Agent".into()));
        }
        if tail.is_none() && summary.is_none() {
            return Err(RuntimeError::not_found("原生会话", native_conversation_id));
        }
        if runtime.type_id == RuntimeKind::Cohub {
            let base = |key: &str| {
                runtime
                    .settings
                    .get(key)
                    .map(|value| value.trim())
                    .filter(|value| !value.is_empty())
            };
            let url = velune_agent_runtime::cohub::config::session_web_url(
                native_id,
                base("apiBaseUrl"),
                base("webBaseUrl"),
            )
            .map_err(|error| RuntimeError::context("准备打开 Cohub 会话", error))?;
            return Ok(NativeConversationLaunch::Browser(url));
        }
        let execution = self.resolve_runtime_execution(runtime)?;
        if !execution.target.is_local() {
            return Err(RuntimeError::unsupported(
                "请在原生会话所在的机器上打开".into(),
            ));
        }
        let pi_location = (runtime.type_id == RuntimeKind::Pi)
            .then(|| {
                pi_location::PiLocation::resolve(
                    &self.pi_history_config(runtime)?,
                    &runtime.id,
                    native_id,
                )
            })
            .transpose()?;
        match runtime.type_id {
            RuntimeKind::Codex166 | RuntimeKind::ClaudeCode if agent_uri::uuid(native_id) => (),
            RuntimeKind::Pi => (),
            RuntimeKind::Codex166 | RuntimeKind::ClaudeCode => {
                return Err(RuntimeError::invalid("会话缺少可打开的原生会话身份"));
            }
            RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::DeepSeek
                if !native_id.is_empty()
                    && !native_id.starts_with('-')
                    && !native_id.chars().any(char::is_control) => {}
            RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::DeepSeek => {
                return Err(RuntimeError::invalid("原生会话标识无效"));
            }
            RuntimeKind::Cohub => unreachable!("Cohub opens in the browser"),
        }

        let cwd = summary
            .and_then(|summary| summary.cwd.as_deref())
            .or_else(|| tail.and_then(|tail| tail.cwd.as_deref()))
            .map(PathBuf::from)
            .filter(|path| execution.target.validate_path(path).is_ok());
        let (_, os_home) = self.runtime_location_from(runtime, &execution)?;
        let resolved = executable_health::resolve_launch(
            &self.launch_health(),
            runtime,
            executable_health::LaunchLocation {
                target: &execution.target,
                home: os_home.as_deref(),
                environment: &execution.environment_settings,
            },
            None,
            false,
            &velune_agent_runtime::probe::ProbeBudget::new(std::time::Duration::from_secs(10)),
        )?;
        let frontend = if runtime.type_id == RuntimeKind::Acp {
            let mut args = runtime
                .native_view_args()
                .map_err(|error| RuntimeError::invalid(error))?
                .ok_or_else(|| {
                    RuntimeError::unsupported("请先为此 ACP 实例设置原生查看参数".into())
                })?;
            for arg in &mut args {
                if arg == "{sessionId}" {
                    *arg = native_id.to_owned();
                }
            }
            TerminalFrontend::Custom {
                binary: match pi_composition::setting_path_optional(runtime, "nativeViewBinary") {
                    Some(binary) => binary,
                    None => pi_composition::setting_path(runtime, "binary")?,
                },
                args,
            }
        } else {
            let context = self.execution_context_from(runtime, &execution)?;
            TerminalFrontend::Harness {
                kind: runtime.type_id,
                binary: pi_composition::setting_path(&resolved, "binary")?,
                node: pi_composition::setting_path_optional(&resolved, "nodeBinary"),
                native_id: pi_location.as_ref().map_or_else(
                    || native_id.into(),
                    |location| location.path().to_string_lossy().into_owned(),
                ),
                agent_dir: context.agent_dir,
            }
        };

        Ok(NativeConversationLaunch::Terminal(Box::new(
            TerminalConversationLaunch {
                frontend,
                cwd,
                os_home,
                environment: execution.environment_settings,
            },
        )))
    }
}

impl NativeConversationLaunch {
    pub(crate) fn open(self) -> Result<Option<String>, RuntimeError> {
        match self {
            Self::Browser(url) => Ok(Some(url.into())),
            Self::Terminal(launch) => {
                open_in_terminal(launch.command()?)?;
                Ok(None)
            }
        }
    }
}

impl TerminalConversationLaunch {
    fn command(self) -> Result<Command, RuntimeError> {
        let mut command = match self.frontend {
            TerminalFrontend::Harness {
                kind,
                binary,
                node,
                native_id,
                agent_dir,
            } => velune_agent_runtime::native::interactive_history_command(
                kind,
                &binary,
                node.as_deref(),
                &native_id,
                &agent_dir,
                self.os_home.as_deref(),
                &self.environment,
            ),
            TerminalFrontend::Custom { binary, args } => {
                velune_agent_runtime::native::custom_history_command(
                    &binary,
                    args,
                    self.os_home.as_deref(),
                    &self.environment,
                )
            }
        }
        .map_err(|error| RuntimeError::context("准备打开原生会话", error))?;
        if let Some(cwd) = self
            .cwd
            .filter(|path| path.is_dir())
            .or_else(std::env::home_dir)
        {
            command.current_dir(cwd);
        }
        Ok(command)
    }
}

#[cfg(target_os = "macos")]
fn terminal_script(
    command: &Command,
    script: &Path,
    directory: &Path,
) -> Result<String, RuntimeError> {
    use std::fmt::Write;
    fn quote(value: &std::ffi::OsStr) -> Result<String, RuntimeError> {
        let value = value
            .to_str()
            .filter(|value| !value.contains('\0'))
            .ok_or_else(|| RuntimeError::invalid("终端启动参数无法编码"))?;
        Ok(format!("'{}'", value.replace('\'', "'\\''")))
    }

    let mut body = format!(
        "#!/bin/sh\n/bin/rm -f {}\n/bin/rmdir {}\n",
        quote(script.as_os_str())?,
        quote(directory.as_os_str())?,
    );
    if let Some(cwd) = command.get_current_dir() {
        writeln!(body, "cd {} || exit 1", quote(cwd.as_os_str())?).unwrap();
    }
    for (name, value) in command.get_envs() {
        let name = quote(name)?;
        match value {
            Some(value) => writeln!(body, "export {name}={}", quote(value)?).unwrap(),
            None => writeln!(body, "unset {name}").unwrap(),
        }
    }
    write!(body, "exec {}", quote(command.get_program())?).unwrap();
    for arg in command.get_args() {
        write!(body, " {}", quote(arg)?).unwrap();
    }
    body.push('\n');
    Ok(body)
}

#[cfg(target_os = "macos")]
fn open_in_terminal(command: Command) -> Result<(), RuntimeError> {
    use std::{
        fs::{DirBuilder, OpenOptions},
        io::Write,
        os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    };
    let directory = std::env::temp_dir().join(format!("velune-native-{}", crate::new_record_key()));
    DirBuilder::new().mode(0o700).create(&directory)?;
    let path = directory.join("Open session.command");
    let result = (|| {
        let script = terminal_script(&command, &path, &directory)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&path)?
            .write_all(script.as_bytes())?;
        let output = velune_process::command("/usr/bin/open")
            .args(["-a", "/System/Applications/Utilities/Terminal.app"])
            .arg(&path)
            .output()?;
        if !output.status.success() {
            return Err(RuntimeError::context(
                "打开终端",
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ));
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(directory);
    }
    result
}

#[cfg(windows)]
fn open_in_terminal(mut command: Command) -> Result<(), RuntimeError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    command.creation_flags(CREATE_NEW_CONSOLE).spawn()?;
    Ok(())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn open_in_terminal(_: Command) -> Result<(), RuntimeError> {
    Err(RuntimeError::unsupported("此宿主尚未接入终端打开".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_test_support::TempRoot;

    fn terminal(launch: NativeConversationLaunch) -> TerminalConversationLaunch {
        let NativeConversationLaunch::Terminal(launch) = launch else {
            panic!("expected terminal launch")
        };
        *launch
    }

    const NATIVE_ID: &str = "6a88235f-f4b5-4b0b-8842-b4d989566976";

    #[test]
    fn native_conversation_launch_resolves_the_link_tail_with_its_own_home() {
        let root = TempRoot::new("native-view");
        let mut app = crate::Application::open(RuntimeOptions {
            home_directory: root.join("velune"),
            resources_directory: root.dir("resources"),
        })
        .unwrap();
        let core = &mut app.runtime;
        let agent_dir = root.dir("codex");
        let binary = root
            .join("bin")
            .join(if cfg!(windows) { "codex.exe" } else { "codex" });
        core.runtime_instances.push(RuntimeInstance {
            enabled: true,
            id: "tail".into(),
            name: "Native Codex".into(),
            type_id: RuntimeKind::Codex166,
            gateway_id: String::new(),
            settings: BTreeMap::from([
                ("binary".into(), binary.to_str().unwrap().into()),
                ("agentDir".into(), agent_dir.to_str().unwrap().into()),
            ]),
        });
        let cwd = root.dir("tail cwd");
        let link = serde_json::from_value(serde_json::json!({
            "id": "logical:example",
            "segments": [
                {
                    "runtimeInstanceId": "source",
                    "runtimeTypeId": "claude-code-2.1",
                    "nativeConversationId": format!("source:{NATIVE_ID}"),
                    "cwd": root.join("origin"),
                    "deleted": false
                },
                {
                    "runtimeInstanceId": "tail",
                    "runtimeTypeId": "codex-0.166",
                    "nativeConversationId": format!("tail:{NATIVE_ID}"),
                    "cwd": cwd,
                    "deleted": false
                }
            ]
        }))
        .unwrap();
        core.conversation_links.push(link);
        let command = terminal(
            core.native_conversation_launch("source", "logical:example")
                .unwrap(),
        )
        .command()
        .unwrap();
        assert_eq!(command.get_program(), binary);
        assert_eq!(command.get_current_dir(), Some(cwd.as_path()));
        assert!(command.get_args().eq(["resume", "--", NATIVE_ID]));
        assert!(
            command.get_envs().any(|(key, value)| {
                key == "CODEX_HOME" && value == Some(agent_dir.as_os_str())
            })
        );
        assert!(
            core.native_conversation_launch("tail", "logical:example")
                .is_err()
        );

        std::fs::remove_dir(&cwd).unwrap();
        let command = terminal(
            core.native_conversation_launch("source", "logical:example")
                .unwrap(),
        )
        .command()
        .unwrap();
        assert_ne!(command.get_current_dir(), Some(cwd.as_path()));
        assert!(command.get_args().eq(["resume", "--", NATIVE_ID]));
    }

    #[test]
    fn native_conversation_launch_opens_cohub_web_from_a_cold_list() {
        let root = TempRoot::new("cohub-native-view");
        let mut app = crate::Application::open(RuntimeOptions {
            home_directory: root.join("velune"),
            resources_directory: root.dir("resources"),
        })
        .unwrap();
        let core = &mut app.runtime;
        let runtime_id = "cohub-test";
        let id = "cohub-test:my-space/my-chat";
        core.runtime_instances.push(RuntimeInstance {
            enabled: true,
            id: runtime_id.into(),
            name: "Cohub".into(),
            type_id: RuntimeKind::Cohub,
            gateway_id: String::new(),
            settings: BTreeMap::from([
                ("apiBaseUrl".into(), "https://api.example.test".into()),
                ("webBaseUrl".into(), "https://chat.example.test".into()),
            ]),
        });
        let summary: ConversationSummary = serde_json::from_value(serde_json::json!({
            "id": id,
            "title": velune_conversation::conversation_title(Some("Example chat"), None),
            "runtimeId": runtime_id,
            "cwd": null,
        }))
        .unwrap();
        core.last_listed.get_mut().entries.insert(
            id.into(),
            organization::ListedSource {
                summary: summary.into(),
                archived_natively: false,
                provisional: false,
            },
        );
        let address = core
            .native_conversation_launch(runtime_id, id)
            .unwrap()
            .open()
            .unwrap();
        assert_eq!(
            address.as_deref(),
            Some("https://chat.example.test/spaces/my-space/sessions/my-chat")
        );
        assert!(
            core.native_conversation_launch(runtime_id, "cohub-test:my-space/other-chat")
                .is_err()
        );
    }

    #[test]
    fn native_conversation_launch_substitutes_only_a_single_acp_argument() {
        let root = TempRoot::new("acp-native-view");
        let mut app = crate::Application::open(RuntimeOptions {
            home_directory: root.join("velune"),
            resources_directory: root.dir("resources"),
        })
        .unwrap();
        let core = &mut app.runtime;
        let native = "session with spaces";
        let id = format!("generic:{native}");
        let binary = root.join("native");
        let settings = BTreeMap::from([
            (
                "binary".into(),
                root.join("bridge").to_string_lossy().into_owned(),
            ),
            (
                "nativeViewBinary".into(),
                binary.to_string_lossy().into_owned(),
            ),
            (
                "nativeViewArgs".into(),
                r#"["--resume","{sessionId}"]"#.into(),
            ),
        ]);
        core.runtime_instances.push(RuntimeInstance {
            enabled: true,
            id: "generic".into(),
            name: "Generic ACP".into(),
            type_id: RuntimeKind::Acp,
            gateway_id: String::new(),
            settings,
        });
        let summary: ConversationSummary = serde_json::from_value(serde_json::json!({
            "id": id,
            "title": velune_conversation::conversation_title(Some("ACP session"), None),
            "runtimeId": "generic",
            "cwd": root.path(),
        }))
        .unwrap();
        core.last_listed.get_mut().entries.insert(
            id.clone(),
            organization::ListedSource {
                summary: summary.into(),
                archived_natively: false,
                provisional: false,
            },
        );
        let command = terminal(core.native_conversation_launch("generic", &id).unwrap())
            .command()
            .unwrap();
        assert_eq!(command.get_program(), binary);
        assert!(command.get_args().eq(["--resume", native]));
        assert_eq!(command.get_current_dir(), Some(root.path()));

        core.runtime_instances
            .last_mut()
            .unwrap()
            .settings
            .remove("nativeViewArgs");
        assert!(core.native_conversation_launch("generic", &id).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_conversation_launch_script_preserves_arguments_and_environment() {
        let root = TempRoot::new("native-terminal");
        let directory = root.dir("launch 'directory");
        let script = directory.join("Open session.command");
        let cwd = root.dir("project space");
        let value = "'quoted' $(printf unintended); 中文";
        let mut command = velune_process::command("/bin/sh");
        command
            .current_dir(&cwd)
            .env("NATIVE_TEST_VALUE", value)
            .args([
                "-c",
                "printf '%s\\n' \"$PWD\" \"$NATIVE_TEST_VALUE\" \"$1\"",
                "native",
                value,
            ]);
        std::fs::write(
            &script,
            terminal_script(&command, &script, &directory).unwrap(),
        )
        .unwrap();
        let output = velune_process::command("/bin/sh")
            .arg(script)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            format!("{}\n{value}\n{value}\n", cwd.display())
        );
        assert!(!directory.exists());
    }
}

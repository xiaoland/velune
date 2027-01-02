use super::{
    Error, PreparedCommand, Result, RuntimeEnvironmentSettings, run_prepared, validate_posix_path,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, ffi::OsStr, process::Command};

mod program;
pub(super) use program::PROGRAM;
pub(super) const FILENAME: &str = "remote_bootstrap.py";

pub(super) trait BootstrapDriver {
    fn bootstrap_command(&self) -> Result<PreparedCommand>;
}

pub(super) struct BootstrapTransport<'a> {
    driver: &'a dyn BootstrapDriver,
}

impl<'a> BootstrapTransport<'a> {
    pub(super) fn new(driver: &'a dyn BootstrapDriver) -> Self {
        Self { driver }
    }

    pub(super) fn prepare_launch(
        &self,
        command: Command,
        settings: &RuntimeEnvironmentSettings,
        interactive: bool,
        use_guest_default_claude_config: bool,
    ) -> Result<PreparedCommand> {
        self.prepare_request(&launch_request(
            &command,
            settings,
            interactive,
            use_guest_default_claude_config,
        )?)
    }

    pub(super) fn prepare_request(&self, request: &Value) -> Result<PreparedCommand> {
        prepare_bootstrap(self.driver.bootstrap_command()?, request)
    }

    pub(super) fn request(&self, request: &Value) -> Result<Vec<u8>> {
        run_prepared(self.prepare_request(request)?, None)
    }
}

pub(super) fn launch_request(
    command: &Command,
    settings: &RuntimeEnvironmentSettings,
    interactive: bool,
    use_guest_default_claude_config: bool,
) -> Result<Value> {
    let RemoteCommand {
        argv,
        environment,
        cwd,
        ..
    } = RemoteCommand::new(command, settings)?;
    Ok(json!({
        "operation": "launch",
        "argv": argv,
        "environment": environment,
        "cwd": cwd,
        "interactive": interactive,
        "use_guest_default_claude_config": use_guest_default_claude_config,
    }))
}

pub(super) fn prepare_bootstrap(
    mut prepared: PreparedCommand,
    request: &Value,
) -> Result<PreparedCommand> {
    prepared.input_prefix.extend(encode_request(request)?);
    Ok(prepared)
}

pub(super) fn encode_request(request: &Value) -> Result<Vec<u8>> {
    let request = serde_json::to_vec(request).map_err(|_| Error::new("远程请求编码失败".into()))?;
    let mut framed = format!("{}\n", request.len()).into_bytes();
    framed.extend(request);
    Ok(framed)
}

#[derive(serde::Serialize)]
pub(super) struct RemoteCommand<'a> {
    pub(super) argv: Vec<&'a str>,
    pub(super) environment: BTreeMap<&'a str, Option<&'a str>>,
    pub(super) cwd: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    claude_wakeup_policy: Option<Value>,
}

impl<'a> RemoteCommand<'a> {
    pub(super) fn new(
        command: &'a Command,
        settings: &'a RuntimeEnvironmentSettings,
    ) -> Result<Self> {
        let argv = std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(utf8)
            .collect::<Result<Vec<_>>>()?;
        let mut environment = command
            .get_envs()
            .map(|(name, value)| Ok((utf8(name)?, value.map(utf8).transpose()?)))
            .collect::<Result<BTreeMap<_, _>>>()?;
        for (key, value) in settings.variables(command)? {
            environment.insert(key, Some(utf8(value)?));
        }
        let cwd = command
            .get_current_dir()
            .map(|path| {
                validate_posix_path(path)?;
                utf8(path.as_os_str())
            })
            .transpose()?;
        let claude_wakeup_policy = (environment.get("CLAUDE_CODE_SDK_READS_SESSION_STATE")
            == Some(&Some("1")))
        .then(|| {
            serde_json::from_str(include_str!(
                "../../resources/remote_bootstrap/claude_wakeup_policy.json"
            ))
            .expect("valid Claude wakeup policy")
        });
        Ok(Self {
            argv,
            environment,
            cwd,
            claude_wakeup_policy,
        })
    }
}

fn utf8(value: &OsStr) -> Result<&str> {
    value
        .to_str()
        .ok_or_else(|| Error::new("远程运行时参数必须为 UTF-8".into()))
}

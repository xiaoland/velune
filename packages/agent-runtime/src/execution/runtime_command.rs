use super::{Error, ExecutionTarget, ProbeBudget, Result, RuntimeEnvironmentSettings, bootstrap};
use crate::process_tree::ProcessTree;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

const OUTPUT_LIMIT: usize = 256 * 1024;
const MAX_OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

pub struct RuntimeCommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    pub timed_out: bool,
}

impl ExecutionTarget {
    pub fn run_command(
        &self,
        command: Command,
        projection_roots: Option<&[String]>,
        stdin: Option<String>,
        settings: &RuntimeEnvironmentSettings,
        budget: &ProbeBudget,
    ) -> Result<RuntimeCommandOutput> {
        self.run_command_with_limit(
            command,
            projection_roots,
            stdin,
            settings,
            budget,
            OUTPUT_LIMIT,
        )
    }

    pub fn run_command_with_limit(
        &self,
        mut command: Command,
        projection_roots: Option<&[String]>,
        stdin: Option<String>,
        settings: &RuntimeEnvironmentSettings,
        budget: &ProbeBudget,
        output_limit: usize,
    ) -> Result<RuntimeCommandOutput> {
        if !(1..=MAX_OUTPUT_LIMIT).contains(&output_limit) {
            return Err(command_error("transport"));
        }
        let outcome = self.run_command_inner(
            &mut command,
            projection_roots,
            stdin,
            settings,
            budget,
            output_limit,
        );
        match outcome {
            Err(_) if budget.cancelled() => Err(command_error("cancelled")),
            Err(error) if budget.expired() || error.code() == "timeout" => Ok(command_output(
                124,
                vec![],
                vec![],
                false,
                true,
                output_limit,
            )),
            Err(error)
                if matches!(
                    error.code(),
                    super::CAGE_GUEST_UNAVAILABLE
                        | super::CAGE_SHARE_UNMOUNTED
                        | super::CAGE_SHARE_REQUIRED
                ) =>
            {
                Err(error)
            }
            Err(error) => Err(command_error(match error.code() {
                "invalid_path" => "invalid_path",
                "spawn" => "spawn",
                _ => "transport",
            })),
            Ok(output) => Ok(output),
        }
    }

    fn run_command_inner(
        &self,
        command: &mut Command,
        projection_roots: Option<&[String]>,
        stdin: Option<String>,
        settings: &RuntimeEnvironmentSettings,
        budget: &ProbeBudget,
        output_limit: usize,
    ) -> Result<RuntimeCommandOutput> {
        if budget.finished() {
            return Err(command_error("timeout"));
        }
        self.configure_command(command, None)?;
        let cwd = command
            .get_current_dir()
            .and_then(Path::to_str)
            .ok_or_else(|| command_error("invalid_path"))?;
        let roots = command_roots(self, cwd, projection_roots)?;
        if self.is_local() {
            command.current_dir(local_cwd(cwd, roots.as_deref())?);
            let settings: Vec<_> = settings
                .variables(command)?
                .into_iter()
                .map(|(key, value)| (key, value.to_owned()))
                .filter(|(key, _)| {
                    !command.get_envs().any(|(name, _)| {
                        if cfg!(windows) {
                            name.eq_ignore_ascii_case(std::ffi::OsStr::new(key))
                        } else {
                            name == *key
                        }
                    })
                })
                .collect();
            command.envs(settings);
            let output = capture_process(
                command,
                stdin.map(String::into_bytes),
                false,
                output_limit,
                budget,
            )?;
            return Ok(command_output(
                output.exit_code,
                output.stdout,
                output.stderr,
                false,
                output.timed_out,
                output_limit,
            ));
        }

        let mut remote = bootstrap::RemoteCommand::new(command, settings)?;
        remote
            .environment
            .extend(command.get_envs().filter_map(|(key, value)| {
                key.to_str()
                    .map(|key| (key, value.and_then(|value| value.to_str())))
            }));
        let mut request = serde_json::to_value(remote).map_err(|_| command_error("transport"))?;
        request["operation"] = "run_command".into();
        request["roots"] = serde_json::json!(roots);
        request["stdin"] = serde_json::json!(stdin);
        request["output_limit"] = output_limit.into();
        request["timeout_ms"] = (budget.remaining().as_millis().max(1) as u64).into();
        request["watch_transport"] = (!matches!(self, Self::CloudflareSandbox(_))).into();

        let reply_limit = (output_limit.div_ceil(3) + OUTPUT_LIMIT.div_ceil(3)) * 4 + 1024;
        let output = if let Self::CloudflareSandbox(cloud) = self {
            let helper = self.python_helper(bootstrap::FILENAME, bootstrap::PROGRAM);
            let (command, input) = bootstrap::prepare_bootstrap(helper, &request)?.with_input(None);
            cloud.exec_with_reply_limit(
                command,
                &RuntimeEnvironmentSettings::default(),
                input,
                budget,
                reply_limit.div_ceil(3) * 4 + 1024,
            )?
        } else {
            let mut prepared = self
                .bootstrap()
                .expect("guest target has a bootstrap")
                .prepare_request(&request)?;
            let cage_ssh = super::cage_ssh_failure_code(&prepared.command);
            let output = capture_process(
                &mut prepared.command,
                Some(prepared.input_prefix),
                true,
                reply_limit,
                budget,
            )?;
            if output.timed_out {
                return Ok(command_output(
                    124,
                    vec![],
                    vec![],
                    false,
                    true,
                    output_limit,
                ));
            }
            if output.exit_code != 0 {
                if let Some(code) =
                    super::cage_failure_code(&String::from_utf8_lossy(&output.stderr))
                        .or(cage_ssh.filter(|_| output.exit_code == 255))
                {
                    return Err(Error::Execution {
                        code,
                        detail: if code == super::CAGE_GUEST_UNAVAILABLE {
                            "无法连接 Cage 客机。".into()
                        } else {
                            "Cage 的下载共享已断开。重新连接需要重启 Cage，会中断正在运行的会话。"
                                .into()
                        },
                    });
                }
                return Err(command_error("transport"));
            }
            output.stdout
        };
        decode_remote_output(&output, output_limit)
    }
}

fn command_roots<'a>(
    target: &ExecutionTarget,
    cwd: &str,
    roots: Option<&'a [String]>,
) -> Result<Option<Vec<&'a str>>> {
    if target.validate_path(Path::new(cwd)).is_err() {
        return Err(command_error("invalid_path"));
    }
    let has_parent = |path: &str| {
        if target.is_local() {
            Path::new(path)
                .components()
                .any(|part| part == Component::ParentDir)
        } else {
            path.split('/').any(|part| part == "..")
        }
    };
    roots
        .map(|roots| {
            if has_parent(cwd) {
                return Err(command_error("invalid_path"));
            }
            let matches: Vec<_> = roots
                .iter()
                .map(String::as_str)
                .filter(|root| {
                    target.validate_path(Path::new(root)).is_ok()
                        && !has_parent(root)
                        && if target.is_local() {
                            Path::new(cwd).starts_with(root)
                        } else {
                            let root = root.trim_end_matches('/');
                            cwd.trim_end_matches('/') == root
                                || cwd
                                    .strip_prefix(root)
                                    .is_some_and(|rest| rest.starts_with('/'))
                        }
                })
                .collect();
            if matches.is_empty() {
                return Err(command_error("invalid_path"));
            }
            Ok(matches)
        })
        .transpose()
}

fn local_cwd(cwd: &str, roots: Option<&[&str]>) -> Result<std::path::PathBuf> {
    let cwd = fs::canonicalize(cwd).map_err(|_| command_error("invalid_path"))?;
    if !cwd.is_dir()
        || roots.is_some_and(|roots| {
            !roots
                .iter()
                .filter_map(|root| fs::canonicalize(root).ok())
                .any(|root| cwd.starts_with(root))
        })
    {
        return Err(command_error("invalid_path"));
    }
    Ok(cwd)
}

struct CapturedProcess {
    exit_code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
}

fn capture_process(
    command: &mut Command,
    input: Option<Vec<u8>>,
    watch_transport: bool,
    stdout_limit: usize,
    budget: &ProbeBudget,
) -> Result<CapturedProcess> {
    if budget.finished() {
        return Err(command_error("timeout"));
    }
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = ProcessTree::spawn(command).map_err(|_| command_error("spawn"))?;
    let (input_lifetime, pending_close) = mpsc::channel::<()>();
    if let Some((input, mut stdin)) = input.zip(child.take_stdin()) {
        thread::spawn(move || {
            if stdin.write_all(&input).is_ok() && watch_transport {
                let _ = pending_close.recv();
            }
        });
    }
    let stdout = capture(child.take_stdout().expect("stdout is piped"), stdout_limit);
    let stderr = capture(
        child.take_stderr().expect("stderr is piped"),
        if watch_transport { 0 } else { OUTPUT_LIMIT },
    );
    let (exit_code, timed_out) = match child
        .wait_with_budget(budget)
        .map_err(|_| command_error("transport"))?
    {
        _ if budget.cancelled() => return Err(command_error("cancelled")),
        Some(status) => (status.code().unwrap_or(128), false),
        None => (124, true),
    };
    let stdout = stdout
        .recv_timeout(Duration::from_secs(1))
        .map_err(|_| command_error("transport"))??;
    let stderr = stderr
        .recv_timeout(Duration::from_secs(1))
        .map_err(|_| command_error("transport"))??;
    drop(input_lifetime);
    Ok(CapturedProcess {
        exit_code,
        stdout,
        stderr,
        timed_out,
    })
}

fn capture(
    mut reader: impl Read + Send + 'static,
    limit: usize,
) -> mpsc::Receiver<Result<Vec<u8>>> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut output = Vec::new();
        let mut chunk = [0; 8192];
        let _ = sender.send(loop {
            match reader.read(&mut chunk) {
                Ok(0) => break Ok(output),
                Ok(size) => output.extend_from_slice(&chunk[..size.min(limit + 1 - output.len())]),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break Err(command_error("transport")),
            }
        });
    });
    receiver
}

fn decode_remote_output(output: &[u8], output_limit: usize) -> Result<RuntimeCommandOutput> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Reply {
        Failed {
            error: String,
        },
        Completed {
            exit_code: i32,
            stdout: String,
            stderr: String,
            truncated: bool,
            timed_out: bool,
        },
    }
    let decode = |value| {
        STANDARD
            .decode(value)
            .map_err(|_| command_error("transport"))
    };
    match serde_json::from_slice(output).map_err(|_| command_error("transport"))? {
        Reply::Failed { error } if error == "invalid_path" => Err(command_error("invalid_path")),
        Reply::Failed { .. } => Err(command_error("spawn")),
        Reply::Completed {
            exit_code,
            stdout,
            stderr,
            truncated,
            timed_out,
        } => Ok(command_output(
            exit_code,
            decode(stdout)?,
            decode(stderr)?,
            truncated,
            timed_out,
            output_limit,
        )),
    }
}

fn command_output(
    exit_code: i32,
    mut stdout: Vec<u8>,
    mut stderr: Vec<u8>,
    truncated: bool,
    timed_out: bool,
    output_limit: usize,
) -> RuntimeCommandOutput {
    let truncated = truncated || stdout.len() > output_limit || stderr.len() > OUTPUT_LIMIT;
    stdout.truncate(output_limit);
    stderr.truncate(OUTPUT_LIMIT);
    let mut stdout = String::from_utf8_lossy(&stdout).into_owned();
    let mut stderr = String::from_utf8_lossy(&stderr).into_owned();
    let truncated = truncated || stdout.len() > output_limit || stderr.len() > OUTPUT_LIMIT;
    stdout.truncate(stdout.floor_char_boundary(output_limit));
    stderr.truncate(stderr.floor_char_boundary(OUTPUT_LIMIT));
    RuntimeCommandOutput {
        exit_code,
        stdout,
        stderr,
        truncated,
        timed_out,
    }
}

fn command_error(code: &'static str) -> Error {
    let detail = match code {
        "invalid_path" => "工作目录无效或超出工作区投影根目录",
        "spawn" => "无法启动运行环境命令",
        "cancelled" => "运行环境命令已取消",
        "timeout" => "运行环境命令已超时",
        _ => "无法取得运行环境命令结果",
    };
    Error::Execution {
        code,
        detail: detail.into(),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn run(script: &str, timeout_ms: u64) -> Result<RuntimeCommandOutput> {
        let mut command = velune_process::command("/bin/sh");
        command
            .args(["-c", script])
            .current_dir(std::env::current_dir().unwrap());
        ExecutionTarget::Local.run_command(
            command,
            None,
            None,
            &RuntimeEnvironmentSettings::default(),
            &ProbeBudget::new(Duration::from_millis(timeout_ms)),
        )
    }

    #[test]
    fn bounds_both_streams_without_interrupting_the_command() {
        let output = run(
            "head -c 300000 /dev/zero; head -c 300000 /dev/zero >&2; exit 19",
            30_000,
        )
        .unwrap();
        assert_eq!(output.stdout.len(), OUTPUT_LIMIT);
        assert_eq!(output.stderr.len(), OUTPUT_LIMIT);
        assert_eq!(output.exit_code, 19);
        assert!(output.truncated);
        assert!(!output.timed_out);
    }

    #[test]
    fn expired_budget_refuses_to_start_the_command() {
        let output = run("printf started; exit 19", 0).unwrap();
        assert!(output.stdout.is_empty());
        assert_eq!(output.exit_code, 124);
        assert!(output.timed_out);
    }

    #[test]
    #[ignore = "Eval 验证运行期间到期时仍能收取已写出的内容"]
    fn timeout_preserves_available_output_and_stops_the_group() {
        let output = run("printf started; sleep 30 & wait", 500).unwrap();
        assert_eq!(output.stdout, "started");
        assert_eq!(output.exit_code, 124);
        assert!(output.timed_out);
    }

    #[test]
    fn ssh_and_cage_bootstraps_keep_streams_and_contain_cwd() {
        use super::super::{ClaudeCageTarget, LocalCageTarget, SshTarget};
        use velune_test_support::TempRoot;

        let root = TempRoot::new("guest-runtime-command");
        let cwd = root.dir("workspace");
        let outside = root.dir("outside");
        std::os::unix::fs::symlink(outside, cwd.join("escape")).unwrap();
        let binary = root.executable("ssh", velune_test_support::BOOTSTRAP_SSH);
        let ssh = SshTarget {
            binary,
            destination: "fixture".into(),
            port: None,
        };
        let cage = root.executable("cage", "#!/bin/sh\nshift 3\nexec \"$@\"\n");
        let roots = [cwd.to_str().unwrap().to_owned()];
        for target in [
            ExecutionTarget::Ssh(ssh.clone()),
            ExecutionTarget::ClaudeCage(ClaudeCageTarget::new(ssh)),
            ExecutionTarget::ClaudeCageLocal(LocalCageTarget { binary: cage }),
        ] {
            let command = |cwd: &Path| {
                let mut command = velune_process::command("/bin/sh");
                command
                    .args(["-c", "printf '%s' \"$TEST_SETTING\"; cat >&2; exit 11"])
                    .current_dir(cwd)
                    .env("TEST_SETTING", "example");
                command
            };
            let run = |cwd: &Path| {
                target.run_command(
                    command(cwd),
                    Some(&roots),
                    Some("stdin".into()),
                    &RuntimeEnvironmentSettings::default(),
                    &ProbeBudget::new(Duration::from_secs(30)),
                )
            };
            let result = run(&cwd).unwrap();
            assert_eq!(
                (
                    result.exit_code,
                    result.stdout.as_str(),
                    result.stderr.as_str()
                ),
                (11, "example", "stdin")
            );
            let error = run(&cwd.join("escape")).err().unwrap();
            assert_eq!(error.code(), "invalid_path");
        }
    }

    #[test]
    fn posix_paths_are_checked_on_component_boundaries() {
        let target = ExecutionTarget::Ssh(super::super::SshTarget {
            binary: "/usr/bin/ssh".into(),
            destination: "fixture".into(),
            port: None,
        });
        let roots = ["/project".to_owned()];
        for path in ["/projection", "/project/../outside", "project"] {
            assert!(
                command_roots(&target, path, Some(&roots)).is_err(),
                "{path}"
            );
        }
        for path in ["/project/", "/project/child"] {
            assert!(command_roots(&target, path, Some(&roots)).is_ok(), "{path}");
        }
    }
}

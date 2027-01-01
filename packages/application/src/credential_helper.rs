use std::{
    io,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
};
use velune_agent_runtime::execution::PreparedCommand;
use velune_process::Group;

const OUTPUT_LIMIT: u64 = 64 * 1024;
const RESOLVE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug)]
pub(super) enum CredentialError {
    Unavailable,
    Exit { code: Option<i32> },
    Timeout,
    InvalidOutput,
}

pub(super) async fn execute(command: Command) -> Result<String, CredentialError> {
    execute_timeout(command, RESOLVE_TIMEOUT).await
}

pub(super) async fn execute_timeout(
    command: Command,
    timeout: Duration,
) -> Result<String, CredentialError> {
    execute_with_prefix(command, Vec::new(), timeout).await
}

pub(super) async fn execute_prepared_timeout(
    prepared: PreparedCommand,
    timeout: Duration,
) -> Result<String, CredentialError> {
    execute_with_prefix(prepared.command.into(), prepared.input_prefix, timeout).await
}

pub(super) async fn execute_with_prefix(
    mut command: Command,
    input_prefix: Vec<u8>,
    timeout: Duration,
) -> Result<String, CredentialError> {
    prepare(&mut command);
    let mut child = command
        .stdin(if input_prefix.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| CredentialError::Unavailable)?;
    let mut group = match Group::containing(&child) {
        Ok(group) => group,
        Err(_) => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            return Err(CredentialError::Unavailable);
        }
    };
    let mut stdout = child
        .stdout
        .take()
        .ok_or(CredentialError::Unavailable)?
        .take(OUTPUT_LIMIT + 1);
    let mut stdin = child.stdin.take();
    let operation = async {
        let send = async {
            if let Some(mut stdin) = stdin.take() {
                stdin
                    .write_all(&input_prefix)
                    .await
                    .map_err(|_| CredentialError::Unavailable)?;
                stdin
                    .shutdown()
                    .await
                    .map_err(|_| CredentialError::Unavailable)?;
            }
            Ok(())
        };
        let read = async {
            let mut bytes = Vec::new();
            stdout
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| CredentialError::InvalidOutput)?;
            if bytes.len() as u64 > OUTPUT_LIMIT {
                return Err(CredentialError::InvalidOutput);
            }
            Ok(bytes)
        };
        let ((), bytes) = tokio::try_join!(send, read)?;
        let status = wait(&mut group, &mut child)
            .await
            .map_err(|_| CredentialError::Unavailable)?;
        if !status.success() {
            return Err(CredentialError::Exit {
                code: status.code(),
            });
        }
        String::from_utf8(bytes).map_err(|_| CredentialError::InvalidOutput)
    };
    let result = match tokio::time::timeout(timeout, operation).await {
        Ok(result) => result,
        Err(_) => Err(CredentialError::Timeout),
    };
    if result.is_err() {
        group.kill();
        let _ = child.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
    result
}

fn prepare(command: &mut Command) {
    velune_process::prepare_group(command.as_std_mut());
    #[cfg(windows)]
    for key in ["SystemRoot", "windir"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
}

async fn wait(group: &mut Group, child: &mut Child) -> io::Result<ExitStatus> {
    #[cfg(unix)]
    while !group.leader_exited()? {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    #[cfg(not(unix))]
    let status = child.wait().await;
    group.kill();
    #[cfg(unix)]
    let status = child.wait().await;
    status
}

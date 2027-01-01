use super::*;
use crossbeam_channel::{Receiver, bounded};

pub(crate) fn bounded_process(
    command: Command,
    input: Option<Vec<u8>>,
    stderr_limit: usize,
) -> Result<Vec<u8>> {
    bounded_process_with_budget(
        command,
        input,
        stderr_limit,
        &crate::probe::ProbeBudget::new(CONTROL_TIMEOUT),
    )
}

pub(crate) fn bounded_process_with_budget(
    command: Command,
    input: Option<Vec<u8>>,
    stderr_limit: usize,
    budget: &crate::probe::ProbeBudget,
) -> Result<Vec<u8>> {
    process_with_output_limits(command, input, None, stderr_limit, budget)
}

pub(crate) fn process_with_output_limits(
    command: Command,
    input: Option<Vec<u8>>,
    stdout_limit: Option<usize>,
    stderr_limit: usize,
    budget: &crate::probe::ProbeBudget,
) -> Result<Vec<u8>> {
    let cage_ssh = crate::execution::cage_ssh_failure_code(&command);
    let std::process::Output {
        status,
        stdout: bytes,
        stderr,
    } = process_output_status(command, input, stdout_limit, stderr_limit, budget)?;
    if !status.success() {
        let mut detail = String::from_utf8_lossy(&stderr[..stderr.len().min(stderr_limit)])
            .trim()
            .to_owned();
        let code = crate::execution::cage_failure_code(&detail)
            .or(cage_ssh.filter(|_| status.code() == Some(255)))
            .unwrap_or("process_exit");
        if stderr.len() > stderr_limit {
            detail.push_str("\n[stderr 已截断：诊断缓存达到上限]");
        }
        return Err(Error::with_code(
            format!("运行时辅助进程失败（{status}）：{detail}"),
            code,
        ));
    }
    Ok(bytes)
}

pub(crate) fn process_output_status(
    command: Command,
    input: Option<Vec<u8>>,
    stdout_limit: Option<usize>,
    stderr_limit: usize,
    budget: &crate::probe::ProbeBudget,
) -> Result<std::process::Output> {
    process_output(command, input, stdout_limit, stderr_limit, budget, false)
}

pub(crate) fn process_output_status_tail(
    command: Command,
    input: Option<Vec<u8>>,
    limit: usize,
    budget: &crate::probe::ProbeBudget,
) -> Result<std::process::Output> {
    process_output(command, input, Some(limit), limit, budget, true)
}

fn read_process_output(
    mut reader: impl Read,
    limit: usize,
    tail: bool,
) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    loop {
        let size = reader.read(&mut chunk)?;
        if size == 0 {
            return Ok(bytes);
        }
        bytes.extend_from_slice(&chunk[..size]);
        let overflow = bytes.len().saturating_sub(limit.saturating_add(1));
        if tail {
            bytes.drain(..overflow);
        } else {
            bytes.truncate(bytes.len() - overflow);
        }
    }
}

fn process_output(
    mut command: Command,
    input: Option<Vec<u8>>,
    stdout_limit: Option<usize>,
    stderr_limit: usize,
    budget: &crate::probe::ProbeBudget,
    tail: bool,
) -> Result<std::process::Output> {
    if budget.finished() {
        return Err(probe_budget_error(budget));
    }
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = ProcessTree::spawn(&mut command)
        .map_err(|error| Error::with_code(format!("运行时辅助进程无法启动：{error}"), "spawn"))?;
    if let Some(bytes) = input {
        let mut stdin = child
            .take_stdin()
            .ok_or_else(|| Error::with_code("辅助进程输入不可用", "transport"))?;
        thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
        });
    }
    let mut stdout = child
        .take_stdout()
        .ok_or_else(|| Error::with_code("运行时输出不可用", "transport"))?;
    let stderr = child
        .take_stderr()
        .ok_or_else(|| Error::with_code("运行时错误输出不可用", "transport"))?;
    let (tx, rx) = bounded(1);
    let (stderr_tx, stderr_rx) = bounded(1);
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let read = match stdout_limit {
            Some(limit) if tail => {
                let _ = tx.send(read_process_output(stdout, limit, true));
                return;
            }
            Some(limit) => stdout
                .take((limit as u64).saturating_add(1))
                .read_to_end(&mut bytes),
            None => stdout.read_to_end(&mut bytes),
        };
        let _ = tx.send(read.map(|_| bytes));
    });
    thread::spawn(move || {
        let _ = stderr_tx.send(read_process_output(stderr, stderr_limit, tail));
    });
    let status = child.wait_with_budget(budget).map_err(|error| {
        Error::with_code(format!("运行时辅助进程状态不可用：{error}"), "transport")
    })?;
    let Some(status) = status else {
        if budget.cancelled() {
            return Err(probe_budget_error(budget));
        }
        let captured = if tail {
            stderr_rx.recv_timeout(Duration::from_millis(40)).ok()
        } else {
            stderr_rx.try_recv().ok()
        };
        let detail = captured
            .and_then(|result| result.ok())
            .map(|bytes| {
                let end = if tail {
                    bytes.len()
                } else {
                    bytes.len().min(stderr_limit)
                };
                let mut text = String::from_utf8_lossy(&bytes[..end]).trim().to_owned();
                if bytes.len() > stderr_limit {
                    text.push_str("\n[stderr 已截断：诊断缓存达到上限]");
                }
                text
            })
            .unwrap_or_default();
        return Err(Error::with_code(
            if detail.is_empty() {
                "运行时辅助进程超时".into()
            } else {
                format!("运行时辅助进程超时：{detail}")
            },
            "timeout",
        ));
    };
    child.stop();
    let bytes =
        receive_probe_output(&rx, budget, "运行时辅助进程输出未关闭")?.map_err(|error| {
            Error::with_code(format!("运行时辅助进程读取失败：{error}"), "transport")
        })?;
    if !tail && stdout_limit.is_some_and(|limit| bytes.len() > limit) {
        return Err(Error::with_code(
            "运行时辅助进程输出超过上限",
            "output_limit",
        ));
    }
    let stderr = receive_probe_output(&stderr_rx, budget, "运行时辅助进程错误输出未关闭")?
        .map_err(|error| {
            Error::with_code(
                format!("运行时辅助进程错误输出读取失败：{error}"),
                "transport",
            )
        })?;
    Ok(std::process::Output {
        status,
        stdout: bytes,
        stderr,
    })
}

pub(super) fn receive_probe_output<T>(
    receiver: &Receiver<T>,
    budget: &crate::probe::ProbeBudget,
    phase: &str,
) -> Result<T> {
    let drain_deadline = (Instant::now() + Duration::from_secs(1)).min(budget.deadline());
    let alarm = crossbeam_channel::at(drain_deadline);
    crossbeam_channel::select_biased! {
        recv(budget.cancellation().receiver()) -> _ => Err(probe_budget_error(budget)),
        recv(receiver) -> value => value.map_err(|error| {
            Error::with_code(format!("{phase}：{error}"), "transport")
        }),
        recv(alarm) -> _ => {
            if budget.expired() {
                Err(probe_budget_error(budget))
            } else {
                Err(Error::with_code(format!("{phase}：等待输出超时"), "transport"))
            }
        },
    }
}

fn probe_budget_error(budget: &crate::probe::ProbeBudget) -> Error {
    if budget.cancelled() {
        Error::with_code("运行时辅助进程已取消", "cancelled")
    } else {
        Error::with_code("运行时辅助进程超时", "timeout")
    }
}

use super::{Error, PreparedCommand, ProbeBudget, Result, absolute, bootstrap};
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

mod guest;
pub(super) use guest::note_unmounted;
pub(crate) use guest::ssh_failure_code as cage_ssh_failure_code;
pub use guest::{CAGE_GUEST_UNAVAILABLE, CAGE_SHARE_UNMOUNTED};

pub const CAGE_SHARE_REQUIRED: &str = "cage_share_required";

pub(crate) fn cage_failure_code(stderr: &str) -> Option<&'static str> {
    stderr.lines().find_map(|line| {
        let line = line.trim_end();
        if line == "Cage: share.required" {
            Some(CAGE_SHARE_REQUIRED)
        } else if line.ends_with("（代码 share.unmounted）")
            || line.ends_with("(code share.unmounted)")
        {
            Some(CAGE_SHARE_UNMOUNTED)
        } else {
            None
        }
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct LocalCageTarget {
    pub binary: PathBuf,
}

impl bootstrap::BootstrapDriver for LocalCageTarget {
    fn bootstrap_command(&self) -> Result<PreparedCommand> {
        self.python_helper(bootstrap::FILENAME, bootstrap::PROGRAM, &[])
    }
}

impl LocalCageTarget {
    pub(super) fn python_helper(
        &self,
        filename: &str,
        source: &str,
        interpreter_args: &[&str],
    ) -> Result<PreparedCommand> {
        absolute(&self.binary)?;
        if let Some(guest) = guest::access(&self.binary)? {
            return Ok(guest.python_helper(filename, source, interpreter_args));
        }
        Ok(PreparedCommand::python(filename, source, |loader| {
            let mut command = velune_process::command(&self.binary);
            command
                .args(["run", "--workdir", "/", "python3"])
                .args(interpreter_args)
                .args(["-c", loader]);
            command
        }))
    }

    pub(super) fn probe(
        &self,
        request: &serde_json::Value,
        budget: &ProbeBudget,
    ) -> Result<Vec<u8>> {
        bootstrap::BootstrapTransport::new(self)
            .prepare_request(request)?
            .output(None, budget)
    }

    pub fn start(&self, completion: Option<std::task::Waker>) -> Result<CageStartup> {
        absolute(&self.binary)?;
        let binary = self.binary.clone();
        let budget = ProbeBudget::new(Duration::from_secs(180));
        let worker_budget = budget.clone();
        let (send, result) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("velune-cage-start".into())
            .spawn(move || {
                let mut command = velune_process::command(&binary);
                command.arg("start");
                let outcome = crate::native::rpc::process_with_output_limits(
                    command,
                    None,
                    Some(32 * 1024),
                    32 * 1024,
                    &worker_budget,
                )
                .map(|_| ())
                .map_err(|error| {
                    let code = error.code();
                    let detail = if code == "timeout" {
                        "Cage 启动等待超时，请检测当前状态。"
                    } else if code == "process_exit"
                        && super::health::cage_account_needs_attention(&binary, &worker_budget)
                    {
                        "Cage 需要解锁或完成首次配置。请在 Cage 处理后重新启动。"
                    } else {
                        "Cage 无法完成启动，请检查安装版本与 Cage 的运行状态。"
                    };
                    Error::Execution {
                        code,
                        detail: detail.into(),
                    }
                });
                let _ = send.send(outcome);
                if let Some(waker) = completion {
                    waker.wake();
                }
            })?;
        Ok(CageStartup {
            result,
            ready: None,
            budget,
        })
    }
}

pub struct CageStartup {
    result: Receiver<Result<()>>,
    ready: Option<Result<()>>,
    budget: ProbeBudget,
}

impl CageStartup {
    pub fn pending(&mut self) -> bool {
        if self.ready.is_none() {
            self.ready = self.receive();
        }
        self.ready.is_none()
    }

    pub fn poll(&mut self) -> Option<Result<()>> {
        self.ready.take().or_else(|| self.receive())
    }

    fn receive(&self) -> Option<Result<()>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(Error::Execution {
                code: "transport",
                detail: "Cage 启动结果不可用，请检测当前状态。".into(),
            })),
        }
    }
}

impl Drop for CageStartup {
    fn drop(&mut self) {
        self.budget.cancel();
    }
}

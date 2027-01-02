use std::{
    io,
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus},
    time::{Duration, Instant},
};
use velune_process::Group;

#[cfg(feature = "receive-budget-test-support")]
type ReapGate = (Box<dyn FnOnce() + Send>, std::sync::mpsc::Sender<()>);

#[cfg(feature = "receive-budget-test-support")]
static REAP_GATES: std::sync::Mutex<std::collections::BTreeMap<u32, ReapGate>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(feature = "receive-budget-test-support")]
pub fn hold_process_reap_for_test(
    pid: u32,
    delay: std::time::Duration,
) -> std::sync::mpsc::Receiver<()> {
    register_reap_gate(pid, move || std::thread::sleep(delay))
}

#[cfg(feature = "receive-budget-test-support")]
pub fn gate_process_reap_for_test(
    pid: u32,
) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let (release, released) = std::sync::mpsc::channel();
    let entered = register_reap_gate(pid, move || {
        let _ = released.recv();
    });
    (entered, release)
}

#[cfg(feature = "receive-budget-test-support")]
fn register_reap_gate(
    pid: u32,
    wait: impl FnOnce() + Send + 'static,
) -> std::sync::mpsc::Receiver<()> {
    let (entered, receive) = std::sync::mpsc::channel();
    REAP_GATES
        .lock()
        .unwrap()
        .insert(pid, (Box::new(wait), entered));
    receive
}

/// How long a stopping runtime may finish its own cleanup (hooks, its tool
/// processes, transcript flush) after SIGTERM before the group is killed.
const STOP_GRACE: Duration = Duration::from_secs(3);

#[derive(Default)]
pub(crate) struct ProcessTree {
    child: Option<Child>,
    group: Option<Group>,
    status: Option<ExitStatus>,
    /// Also end descendants that left the process group (their own session).
    sweep_escaped: bool,
}

impl ProcessTree {
    pub(crate) fn spawn(command: &mut Command) -> io::Result<Self> {
        velune_process::prepare_group(command);
        let mut child = command.spawn()?;
        match Group::containing(&child) {
            Ok(group) => Ok(Self {
                child: Some(child),
                group: Some(group),
                status: None,
                sweep_escaped: false,
            }),
            Err(error) => {
                crate::reaping::defer(move || {
                    let _ = child.kill();
                    let _ = child.wait();
                });
                Err(error)
            }
        }
    }

    pub(crate) fn sweep_escaped_on_stop(&mut self) {
        self.sweep_escaped = true;
    }

    pub(crate) fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.as_mut()?.stdin.take()
    }
    pub(crate) fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.as_mut()?.stdout.take()
    }
    pub(crate) fn take_stderr(&mut self) -> Option<ChildStderr> {
        self.child.as_mut()?.stderr.take()
    }

    pub(crate) fn status(&self) -> Option<ExitStatus> {
        self.status
    }

    pub(crate) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let Some(child) = &mut self.child else {
            return Ok(self.status);
        };
        let Some(group) = &mut self.group else {
            return child.try_wait();
        };
        #[cfg(unix)]
        {
            if !group.leader_exited()? {
                return Ok(None);
            }
            if crate::reaping::collecting() {
                // The leader is still waitable here. End its group before reaping
                // the leader so its pid cannot be reused during group termination.
                group.kill();
                self.group = None;
                let status = child.try_wait()?;
                self.status = status;
                Ok(status)
            } else {
                self.stop();
                Ok(self.status)
            }
        }
        #[cfg(not(unix))]
        {
            let _ = group;
            let status = child.try_wait()?;
            if status.is_some() {
                self.stop();
            }
            Ok(status)
        }
    }

    pub(crate) fn wait_for_exit(&mut self, grace: Duration) -> io::Result<Option<ExitStatus>> {
        self.wait_until(Instant::now() + grace, None)
    }

    pub(crate) fn wait_with_budget(
        &mut self,
        budget: &crate::probe::ProbeBudget,
    ) -> io::Result<Option<ExitStatus>> {
        self.wait_until(budget.deadline(), Some(budget.cancellation()))
    }

    fn wait_until(
        &mut self,
        deadline: Instant,
        cancellation: Option<&crate::probe::ProbeCancellation>,
    ) -> io::Result<Option<ExitStatus>> {
        if let Some(status) = self.try_wait()? {
            return Ok(Some(status));
        }
        let (Some(child), Some(group)) = (&self.child, &self.group) else {
            return Ok(None);
        };

        let never = crossbeam_channel::never();
        let cancelled = cancellation.map_or(&never, crate::probe::ProbeCancellation::receiver);
        let alarm = crossbeam_channel::at(deadline);
        let (exited, ready) = crossbeam_channel::bounded(1);
        let exit = std::thread::scope(|scope| {
            std::thread::Builder::new().spawn_scoped(scope, move || {
                let _ = exited.send(group.wait_for_leader(child));
            })?;
            crossbeam_channel::select_biased! {
                recv(ready) -> result => return result
                    .map_err(io::Error::other)?
                    .map(|()| true),
                recv(cancelled) -> _ => {},
                recv(alarm) -> _ => {},
            };
            // The scoped wait must leave before anyone can reap this PID.
            group.terminate_waiting_leader();
            Ok(false)
        })?;
        if exit {
            self.try_wait()
        } else {
            self.stop();
            Ok(None)
        }
    }

    pub(crate) fn stop(&mut self) {
        if let Some(mut child) = self.child.take()
            && let Some(mut group) = self.group.take()
        {
            let sweep = self.sweep_escaped;
            let mut stop = move || {
                #[cfg(feature = "receive-budget-test-support")]
                {
                    let gate = REAP_GATES.lock().unwrap().remove(&child.id());
                    if let Some((wait, entered)) = gate {
                        let _ = entered.send(());
                        wait();
                    }
                }
                group.terminate(STOP_GRACE, sweep);
                let _ = child.kill();
                child.wait().ok()
            };
            if crate::reaping::collecting() {
                crate::reaping::defer(move || {
                    stop();
                });
            } else {
                self.status = stop();
            }
        }
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        self.stop();
    }
}

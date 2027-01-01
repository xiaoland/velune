#![deny(unsafe_code)]
use std::{io, process::Command};

pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(
        clippy::disallowed_methods,
        reason = "The shared process entry applies the platform console policy before returning"
    )]
    let mut command = Command::new(program);
    hide_console(&mut command);
    command
}

pub fn prepare_group(command: &mut Command) {
    hide_console(command);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
}

fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

pub trait Spawned {
    fn pid(&self) -> Option<u32>;
    #[cfg(windows)]
    fn handle(&self) -> Option<std::os::windows::io::RawHandle>;
}

impl Spawned for std::process::Child {
    fn pid(&self) -> Option<u32> {
        Some(self.id())
    }
    #[cfg(windows)]
    fn handle(&self) -> Option<std::os::windows::io::RawHandle> {
        Some(std::os::windows::io::AsRawHandle::as_raw_handle(self))
    }
}

#[cfg(feature = "tokio")]
impl Spawned for tokio::process::Child {
    fn pid(&self) -> Option<u32> {
        self.id()
    }
    #[cfg(windows)]
    fn handle(&self) -> Option<std::os::windows::io::RawHandle> {
        self.raw_handle()
    }
}

pub struct Group(Option<platform::Leader>);

impl Group {
    pub fn containing(child: &impl Spawned) -> io::Result<Self> {
        platform::Leader::containing(child).map(|leader| Self(Some(leader)))
    }

    #[cfg(unix)]
    pub fn leader_exited(&self) -> io::Result<bool> {
        self.0
            .as_ref()
            .ok_or_else(|| io::Error::other("the process group was already stopped"))?
            .exited()
    }

    /// Wait for the leader without reaping it so the caller can end the group
    /// before the leader's process ID can be reused.
    pub fn wait_for_leader(&self, child: &std::process::Child) -> io::Result<()> {
        self.0
            .as_ref()
            .ok_or_else(|| io::Error::other("the process group was already stopped"))?
            .wait(child)
    }

    /// Wake a leader wait while retaining the group and the unreaped child.
    pub fn terminate_waiting_leader(&self) {
        if let Some(leader) = &self.0 {
            leader.terminate();
        }
    }

    pub fn kill(&mut self) {
        if let Some(leader) = self.0.take() {
            leader.kill();
        }
    }

    /// End the group in stages: SIGTERM to the group and to descendants that
    /// escaped it (their own session, only when `sweep_escaped`), wait up to `grace` for the leader to
    /// exit, then SIGKILL whatever is left. Descendants are matched by pid plus
    /// start time so a reused pid is never signalled. Windows ends the job at once.
    pub fn terminate(&mut self, grace: std::time::Duration, sweep_escaped: bool) {
        if let Some(leader) = self.0.take() {
            leader.terminate_gracefully(grace, sweep_escaped);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Keeps a Tokio child and its descendants under one lifetime. Dropping the
/// owner stops the whole group, including workers that inherited its pipes.
#[cfg(feature = "tokio")]
pub struct GroupedChild {
    group: Group,
    child: tokio::process::Child,
}

#[cfg(feature = "tokio")]
impl GroupedChild {
    pub fn spawn(command: &mut tokio::process::Command) -> io::Result<Self> {
        prepare_group(command.as_std_mut());
        let child = command.kill_on_drop(true).spawn()?;
        let group = Group::containing(&child)?;
        Ok(Self { group, child })
    }

    pub fn take_stdin(&mut self) -> Option<tokio::process::ChildStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<tokio::process::ChildStdout> {
        self.child.stdout.take()
    }

    pub fn stop(&mut self) {
        self.group.kill();
        let _ = self.child.start_kill();
    }
}

#[cfg(unix)]
mod platform {
    use super::Spawned;
    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};
    use std::io;

    pub(super) struct Leader(Pid);

    impl Leader {
        pub(super) fn containing(child: &impl Spawned) -> io::Result<Self> {
            child
                .pid()
                .and_then(|pid| i32::try_from(pid).ok())
                .and_then(Pid::from_raw)
                .map(Self)
                .ok_or_else(|| io::Error::other("the child was already reaped"))
        }

        pub(super) fn exited(&self) -> io::Result<bool> {
            self.waitid(WaitIdOptions::NOHANG)
        }

        pub(super) fn wait(&self, _child: &std::process::Child) -> io::Result<()> {
            self.waitid(WaitIdOptions::empty()).map(|_| ())
        }

        fn waitid(&self, options: WaitIdOptions) -> io::Result<bool> {
            loop {
                match rustix::process::waitid(
                    WaitId::Pid(self.0),
                    WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | options,
                ) {
                    Ok(status) => return Ok(status.is_some()),
                    Err(rustix::io::Errno::INTR) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }

        pub(super) fn terminate(&self) {
            let _ = rustix::process::kill_process_group(self.0, Signal::KILL);
            let _ = rustix::process::kill_process(self.0, Signal::KILL);
        }

        pub(super) fn kill(self) {
            let _ = rustix::process::kill_process_group(self.0, Signal::KILL);
        }

        pub(super) fn terminate_gracefully(self, grace: std::time::Duration, sweep_escaped: bool) {
            if self.exited().unwrap_or(true) {
                // Nothing left to ask politely, and a pipe holder must not outlive us.
                return self.kill();
            }
            let root = u32::try_from(self.0.as_raw_nonzero().get()).unwrap_or_default();
            let escaped = if sweep_escaped {
                table::descendants(root)
            } else {
                Vec::new()
            };
            table::signal(&escaped, Signal::TERM);
            let _ = rustix::process::kill_process_group(self.0, Signal::TERM);
            let deadline = std::time::Instant::now() + grace;
            while std::time::Instant::now() < deadline && !self.exited().unwrap_or(true) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            // Re-read the table: the leader may have started more helpers while stopping.
            let mut members = escaped;
            if sweep_escaped {
                members.extend(table::descendants(root));
            }
            let _ = rustix::process::kill_process_group(self.0, Signal::KILL);
            table::signal(&members, Signal::KILL);
        }
    }

    #[cfg(target_os = "macos")]
    #[path = "macos.rs"]
    mod table;

    /// Process-table snapshots keyed by pid and start time.
    #[cfg(not(target_os = "macos"))]
    mod table {
        use rustix::process::{Pid, Signal};
        use std::collections::{HashMap, HashSet};

        #[derive(Clone, PartialEq, Eq, Hash, Debug)]
        pub(super) struct Member {
            pid: u32,
            started: String,
        }

        fn read() -> Vec<(Member, u32)> {
            let mut command = crate::command("ps");
            command
                .args(["-axo", "pid=,ppid=,lstart="])
                .env("LC_ALL", "C");
            let Ok(output) = command.output() else {
                return Vec::new();
            };
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(|line| {
                    let mut fields = line.split_whitespace();
                    let pid = fields.next()?.parse().ok()?;
                    let parent = fields.next()?.parse().ok()?;
                    let started = fields.collect::<Vec<_>>().join(" ");
                    (!started.is_empty()).then_some((Member { pid, started }, parent))
                })
                .collect()
        }

        pub(super) fn descendants(root: u32) -> Vec<Member> {
            let table = read();
            let mut children: HashMap<u32, Vec<&Member>> = HashMap::new();
            for (member, parent) in &table {
                children.entry(*parent).or_default().push(member);
            }
            let mut seen = HashSet::from([root]);
            let mut queue = vec![root];
            let mut found = Vec::new();
            while let Some(parent) = queue.pop() {
                for member in children.get(&parent).into_iter().flatten() {
                    if seen.insert(member.pid) {
                        found.push((*member).clone());
                        queue.push(member.pid);
                    }
                }
            }
            found
        }

        pub(super) fn signal(members: &[Member], signal: Signal) {
            if members.is_empty() {
                return;
            }
            let alive: HashSet<Member> = read().into_iter().map(|(member, _)| member).collect();
            for member in members.iter().filter(|member| alive.contains(*member)) {
                if let Some(pid) = i32::try_from(member.pid).ok().and_then(Pid::from_raw) {
                    let _ = rustix::process::kill_process(pid, signal);
                }
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    #![allow(
        unsafe_code,
        reason = "The Windows job is managed through the Win32 ABI"
    )]
    use super::Spawned;
    use std::{io, os::windows::io::AsRawHandle, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject,
        },
        System::Threading::{INFINITE, WaitForSingleObject},
    };

    pub(super) struct Leader(HANDLE);

    // SAFETY: a job handle may be used and closed from any thread.
    unsafe impl Send for Leader {}
    unsafe impl Sync for Leader {}

    impl Leader {
        pub(super) fn containing(child: &impl Spawned) -> io::Result<Self> {
            let process = child
                .handle()
                .ok_or_else(|| io::Error::other("the child was already reaped"))?;
            // SAFETY: both pointers may be null: no name, default security.
            let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = Self(handle);
            // SAFETY: an all-zero value is valid for this plain C struct.
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: the pointer and size describe `limits`, which outlives the call.
            let configured = unsafe {
                SetInformationJobObject(
                    job.0,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if configured == 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the child handle stays open while `child` is borrowed.
            if unsafe { AssignProcessToJobObject(job.0, process.cast()) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(job)
        }

        pub(super) fn wait(&self, child: &std::process::Child) -> io::Result<()> {
            // SAFETY: the child owns the process handle throughout the wait.
            if unsafe { WaitForSingleObject(child.as_raw_handle().cast(), INFINITE) }
                == WAIT_OBJECT_0
            {
                Ok(())
            } else {
                Err(io::Error::last_os_error())
            }
        }

        pub(super) fn kill(self) {
            self.terminate();
        }

        pub(super) fn terminate_gracefully(self, _grace: std::time::Duration, _sweep: bool) {
            self.terminate();
        }

        pub(super) fn terminate(&self) {
            // SAFETY: the handle is open until this owner drops.
            unsafe {
                TerminateJobObject(self.0, 1);
            }
        }
    }

    impl Drop for Leader {
        fn drop(&mut self) {
            // SAFETY: the handle is open and closed exactly once here. Closing
            // the last handle kills any remaining members.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Group, command, prepare_group};
    use std::{
        io::{BufRead, BufReader, Read},
        process::Stdio,
        sync::mpsc,
        time::Duration,
    };

    fn shell_with_worker() -> std::process::Command {
        #[cfg(unix)]
        let mut command = {
            let mut command = command("/bin/sh");
            command.args(["-c", "/bin/sleep 30 & printf 'started\\n'; wait"]);
            command
        };
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let mut command = command("cmd");
            command
                .arg("/C")
                .raw_arg("echo started& start /b ping -n 30 127.0.0.1 & ping -n 30 127.0.0.1");
            command
        };
        command.stdout(Stdio::piped());
        command
    }

    #[test]
    fn killing_the_group_closes_the_worker_stdout() {
        let mut command = shell_with_worker();
        prepare_group(&mut command);
        let mut child = command.spawn().unwrap();
        let mut group = Group::containing(&child).unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut ready = String::new();
        stdout.read_line(&mut ready).unwrap();
        assert_eq!(ready.trim_end(), "started");

        group.kill();
        let (closed, eof) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = closed.send(stdout.read_to_end(&mut Vec::new()).is_ok());
        });
        assert_eq!(
            eof.recv_timeout(Duration::from_secs(2)),
            Ok(true),
            "worker survived its group"
        );
        child.wait().unwrap();
        group.kill();
    }

    #[cfg(unix)]
    #[test]
    fn leader_exit_is_observed_without_reaping() {
        let mut command = command("/usr/bin/true");
        prepare_group(&mut command);
        let mut child = command.spawn().unwrap();
        let group = Group::containing(&child).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !group.leader_exited().unwrap() {
            assert!(std::time::Instant::now() < deadline, "leader never exited");
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(group);
        assert!(child.try_wait().unwrap().unwrap().success());
    }

    #[cfg(feature = "tokio")]
    #[tokio::test]
    async fn tokio_children_join_a_group() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt};
        let mut command = tokio::process::Command::from(shell_with_worker());
        let mut child = super::GroupedChild::spawn(&mut command).unwrap();
        let mut stdout = tokio::io::BufReader::new(child.take_stdout().unwrap());
        let mut ready = String::new();
        stdout.read_line(&mut ready).await.unwrap();
        assert_eq!(ready.trim_end(), "started");

        drop(child);
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), stdout.read_to_end(&mut rest))
            .await
            .expect("worker survived its group")
            .unwrap();
    }
}

use super::{
    CloudflareSandboxTarget, Error, PreparedCommand, RuntimeEnvironmentSettings,
    cloudflare_stream::{self, StreamProcess},
};
use crate::{probe::ProbeBudget, process_tree::ProcessTree, transport::PipeWriter};
use std::{
    io::{self, Read},
    process::{ChildStderr, Command, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};

pub(crate) enum InteractiveCommand<'a> {
    Process(PreparedCommand),
    Cloudflare {
        target: &'a CloudflareSandboxTarget,
        command: Command,
        input_prefix: Vec<u8>,
        settings: &'a RuntimeEnvironmentSettings,
    },
}

#[derive(Debug)]
pub(crate) enum InteractiveSpawnError {
    Cloudflare(Error),
    Process {
        detail: &'static str,
        source: io::Error,
    },
}

impl InteractiveCommand<'_> {
    pub(crate) fn spawn(
        self,
        timeout: Duration,
    ) -> Result<InteractiveStream, InteractiveSpawnError> {
        let PreparedCommand {
            mut command,
            input_prefix,
        } = match self {
            Self::Process(prepared) => prepared,
            Self::Cloudflare {
                target,
                command,
                input_prefix,
                settings,
            } => {
                let stream = cloudflare_stream::spawn_direct(
                    target,
                    &command,
                    settings,
                    &ProbeBudget::new(timeout),
                )
                .map_err(InteractiveSpawnError::Cloudflare)?;
                let input = PipeWriter::new(stream.input)
                    .map_err(|error| InteractiveSpawnError::Cloudflare(error.into()))?;
                if !input_prefix.is_empty() {
                    input
                        .write(input_prefix, std::time::Instant::now() + timeout)
                        .map_err(|error| InteractiveSpawnError::Cloudflare(error.into()))?;
                }
                return Ok(InteractiveStream {
                    child: stream.process.into(),
                    input,
                    stdout: Box::new(stream.stdout),
                    stderr: StreamStderr::Captured(stream.stderr),
                });
            }
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let failure = |detail| move |source| InteractiveSpawnError::Process { detail, source };
        let mut child = ProcessTree::spawn(&mut command).map_err(failure("运行时进程无法启动"))?;
        let input = PipeWriter::new(child.take_stdin().expect("stdio is piped"))
            .map_err(failure("运行时写入服务无法启动"))?;
        input
            .write(input_prefix, std::time::Instant::now() + timeout)
            .map_err(failure("运行时启动请求发送失败"))?;
        Ok(InteractiveStream {
            stdout: Box::new(child.take_stdout().expect("stdio is piped")),
            stderr: StreamStderr::Pipe(child.take_stderr().expect("stdio is piped")),
            child: ProcessLifetime::Process(child),
            input,
        })
    }
}

pub(crate) struct InteractiveStream {
    pub(crate) child: ProcessLifetime,
    pub(crate) input: PipeWriter,
    pub(crate) stdout: Box<dyn Read + Send>,
    pub(crate) stderr: StreamStderr,
}

pub(crate) enum StreamStderr {
    Pipe(ChildStderr),
    Captured(Arc<Mutex<Vec<u8>>>),
}

pub(crate) enum ProcessLifetime {
    Process(ProcessTree),
    Cloudflare(StreamProcess),
}

impl From<StreamProcess> for ProcessLifetime {
    fn from(process: StreamProcess) -> Self {
        Self::Cloudflare(process)
    }
}

impl ProcessLifetime {
    pub(crate) fn try_wait(&mut self) -> io::Result<Option<String>> {
        match self {
            Self::Process(process) => Ok(process.try_wait()?.map(|status| status.to_string())),
            Self::Cloudflare(process) => Ok(process.try_wait()),
        }
    }

    pub(crate) fn wait_for_exit(&mut self, grace: Duration) -> io::Result<()> {
        match self {
            Self::Process(process) => {
                process.wait_for_exit(grace)?;
            }
            Self::Cloudflare(process) => process.wait_for_exit(grace),
        }
        Ok(())
    }

    /// A runtime's own helpers may start new sessions; end them with it.
    pub(crate) fn sweep_escaped_on_stop(&mut self) {
        if let Self::Process(process) = self {
            process.sweep_escaped_on_stop();
        }
    }

    pub(crate) fn stop(&mut self) {
        match self {
            Self::Process(process) => process.stop(),
            Self::Cloudflare(process) => process.stop(),
        }
    }
}

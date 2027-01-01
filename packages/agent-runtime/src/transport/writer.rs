use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WriteClass {
    Ordinary,
    ProtocolReplyCancel,
}

pub(crate) const LEGACY_ALLOCATION_LIMIT: usize = 128 * 1024 * 1024;

struct ActualLifetime {
    _owner: Arc<dyn Send + Sync>,
}
impl std::fmt::Debug for ActualLifetime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("controlled IO lifetime")
    }
}
#[derive(Debug)]
pub(crate) struct OwnedFrame {
    pub(crate) bytes: Vec<u8>,
    pub(crate) allocation_limit: usize,
    lifetime: Option<ActualLifetime>,
}
impl OwnedFrame {
    pub(crate) fn new(bytes: Vec<u8>, allocation_limit: usize) -> Self {
        Self {
            bytes,
            allocation_limit,
            lifetime: None,
        }
    }
    pub(crate) fn retain_lifetime(&mut self, owner: Arc<dyn Send + Sync>) {
        if self.lifetime.is_none() {
            self.lifetime = Some(ActualLifetime { _owner: owner });
        }
    }
    pub(crate) fn legacy(bytes: Vec<u8>) -> Self {
        Self::new(bytes, LEGACY_ALLOCATION_LIMIT)
    }
}

struct BoundedEncoder {
    bytes: Vec<u8>,
    limit: usize,
    overflow: io::ErrorKind,
}
impl Write for BoundedEncoder {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let length = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .filter(|length| *length <= self.limit)
            .ok_or_else(|| {
                io::Error::new(
                    self.overflow,
                    "runtime encoded allocation budget exceeded before dispatch",
                )
            })?;
        if length > self.bytes.capacity() {
            let capacity = length
                .max(self.bytes.capacity().saturating_mul(2))
                .max(1024)
                .min(self.limit);
            self.bytes
                .try_reserve_exact(capacity - self.bytes.len())
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::OutOfMemory,
                        "runtime encoded allocation unavailable",
                    )
                })?;
            if self.bytes.capacity() > self.limit {
                return Err(io::Error::new(
                    self.overflow,
                    "runtime encoded capacity exceeds finite budget",
                ));
            }
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl OwnedFrame {
    fn encode_json(
        value: &impl serde::Serialize,
        allocation_limit: usize,
        encoding_limit: usize,
        overflow: io::ErrorKind,
    ) -> io::Result<Self> {
        let mut encoder = BoundedEncoder {
            bytes: Vec::new(),
            limit: encoding_limit,
            overflow,
        };
        serde_json::to_writer(&mut encoder, value).map_err(|error| {
            io::Error::new(
                error.io_error_kind().unwrap_or(io::ErrorKind::InvalidInput),
                "runtime JSON encoding failed before dispatch",
            )
        })?;
        encoder.write_all(b"\n")?;
        Ok(Self::new(encoder.bytes, allocation_limit))
    }
}

#[derive(Debug)]
pub(crate) struct NotAdmitted {
    pub(crate) frame: OwnedFrame,
    pub(crate) class: WriteClass,
    pub(crate) deadline: Instant,
    pub(crate) error: io::Error,
}
impl NotAdmitted {
    pub(crate) fn new(
        frame: OwnedFrame,
        class: WriteClass,
        deadline: Instant,
        error: io::Error,
    ) -> Self {
        Self {
            frame,
            class,
            deadline,
            error,
        }
    }
    pub(crate) fn into_error(self) -> io::Error {
        let Self {
            frame,
            class,
            deadline,
            error,
        } = self;
        drop((frame, class, deadline));
        error
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WriteLimits {
    pub(crate) ordinary_count: usize,
    pub(crate) ordinary_bytes: usize,
    pub(crate) control_count: usize,
    pub(crate) control_bytes: usize,
    pub(crate) total_count: usize,
    pub(crate) oversized_allocation: usize,
}
impl Default for WriteLimits {
    fn default() -> Self {
        Self {
            ordinary_count: 12,
            ordinary_bytes: 8 * 1024 * 1024,
            control_count: 4,
            control_bytes: 1024 * 1024,
            total_count: 16,
            oversized_allocation: LEGACY_ALLOCATION_LIMIT,
        }
    }
}
#[derive(Default, Debug)]
pub(super) struct Usage {
    failed: bool,
    pub(super) ordinary_count: usize,
    pub(super) ordinary_bytes: usize,
    pub(super) control_count: usize,
    pub(super) control_bytes: usize,
}
struct Reservation {
    usage: Arc<Mutex<Usage>>,
    class: WriteClass,
    bytes: usize,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        let mut usage = self.usage.lock().expect("pipe admission reservation");
        match self.class {
            WriteClass::Ordinary => {
                usage.ordinary_count -= 1;
                usage.ordinary_bytes -= self.bytes;
            }
            WriteClass::ProtocolReplyCancel => {
                usage.control_count -= 1;
                usage.control_bytes -= self.bytes;
            }
        }
    }
}
struct WriteJob {
    frame: OwnedFrame,
    deadline: Instant,
    completion: mpsc::SyncSender<WriteOutcome>,
    reservation: Reservation,
    lifetime: Option<ActualLifetime>,
}

impl WriteOutcome {
    fn snapshot(&self) -> Self {
        let copy_error = |error: &io::Error| match error.raw_os_error() {
            Some(code) => io::Error::from_raw_os_error(code),
            None => io::Error::new(error.kind(), error.to_string()),
        };
        match self {
            Self::Written(completion) => Self::Written(*completion),
            Self::NotWritten(error) => Self::NotWritten(copy_error(error)),
            Self::Indeterminate(error) => Self::Indeterminate(copy_error(error)),
            Self::ObservationTimeout {
                deadline,
                observed_at,
            } => Self::ObservationTimeout {
                deadline: *deadline,
                observed_at: *observed_at,
            },
        }
    }

    fn into_result(self) -> io::Result<()> {
        match self {
            Self::Written(completion) if completion.met_deadline() => Ok(()),
            Self::Written(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "runtime write flushed after deadline",
            )),
            Self::ObservationTimeout {
                deadline,
                observed_at,
            } => {
                debug_assert!(observed_at >= deadline);
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "runtime write outcome not yet observed",
                ))
            }
            Self::NotWritten(error) | Self::Indeterminate(error) => Err(error),
        }
    }
}

pub(crate) struct WriteReceipt {
    result: mpsc::Receiver<WriteOutcome>,
    deadline: Instant,
    terminal: Mutex<Option<WriteOutcome>>,
}
impl WriteReceipt {
    pub(crate) fn deadline(&self) -> Instant {
        self.deadline
    }
    #[cfg(test)]
    pub(crate) fn test_pending(deadline: Instant) -> (mpsc::SyncSender<WriteOutcome>, Self) {
        let (sender, result) = mpsc::sync_channel(1);
        (
            sender,
            Self {
                result,
                deadline,
                terminal: Mutex::new(None),
            },
        )
    }
    pub(crate) fn try_outcome(&self) -> Option<WriteOutcome> {
        let mut terminal = self.terminal.lock().expect("pipe receipt outcome");
        if let Some(outcome) = terminal.as_ref() {
            return Some(outcome.snapshot());
        }
        let outcome = match self.result.try_recv() {
            Ok(outcome) => outcome,
            Err(mpsc::TryRecvError::Disconnected) => WriteOutcome::Indeterminate(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "runtime write receipt disconnected",
            )),
            Err(mpsc::TryRecvError::Empty) if Instant::now() >= self.deadline => {
                return Some(WriteOutcome::ObservationTimeout {
                    deadline: self.deadline,
                    observed_at: Instant::now(),
                });
            }
            Err(mpsc::TryRecvError::Empty) => return None,
        };
        let snapshot = outcome.snapshot();
        *terminal = Some(outcome);
        Some(snapshot)
    }
    pub(crate) fn wait_for_progress(&self, deadline: Instant) {
        let mut terminal = self.terminal.lock().expect("pipe receipt outcome");
        if terminal.is_none() {
            *terminal = match self
                .result
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(outcome) => Some(outcome),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    Some(WriteOutcome::Indeterminate(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "runtime write receipt disconnected",
                    )))
                }
            };
        }
    }

    pub(crate) fn wait(self) -> io::Result<()> {
        self.wait_for_outcome().into_result()
    }

    fn wait_for_outcome(self) -> WriteOutcome {
        if let Some(outcome) = self.terminal.into_inner().expect("pipe receipt outcome") {
            return outcome;
        }
        self.result
            .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| match error {
                mpsc::RecvTimeoutError::Timeout => WriteOutcome::ObservationTimeout {
                    deadline: self.deadline,
                    observed_at: Instant::now(),
                },
                mpsc::RecvTimeoutError::Disconnected => {
                    WriteOutcome::Indeterminate(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "runtime write receipt disconnected",
                    ))
                }
            })
    }
}

pub(crate) struct PipeWriter {
    pub(crate) readiness: super::Readiness,
    sender: mpsc::SyncSender<WriteJob>,
    pub(super) usage: Arc<Mutex<Usage>>,
    limits: WriteLimits,
}
impl PipeWriter {
    pub(crate) fn new(pipe: impl Write + Send + 'static) -> io::Result<Self> {
        Self::with_limits(pipe, WriteLimits::default())
    }
    pub(crate) fn with_limits(
        mut pipe: impl Write + Send + 'static,
        limits: WriteLimits,
    ) -> io::Result<Self> {
        if limits
            .ordinary_count
            .checked_add(limits.control_count)
            .is_none_or(|sum| sum > limits.total_count)
            || limits.total_count == 0
            || limits.ordinary_count == 0
            || limits.control_count == 0
            || limits.ordinary_bytes == 0
            || limits.control_bytes == 0
            || limits.oversized_allocation == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime write limits must be finite and positive",
            ));
        }
        let (sender, receiver) = mpsc::sync_channel::<WriteJob>(limits.total_count);
        let readiness = super::Readiness::default();
        let writer_readiness = readiness.clone();
        thread::Builder::new()
            .name("velune-runtime-writer".into())
            .spawn(move || {
                let mut failed = false;
                for job in &receiver {
                    let started_at = Instant::now();
                    let outcome = if failed {
                        WriteOutcome::NotWritten(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "runtime writer failed before dispatch",
                        ))
                    } else if started_at >= job.deadline {
                        WriteOutcome::NotWritten(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "runtime write expired in queue",
                        ))
                    } else {
                        match pipe.write_all(&job.frame.bytes).and_then(|()| pipe.flush()) {
                            Ok(()) => WriteOutcome::Written(WriteCompletion {
                                started_at,
                                completed_at: Instant::now(),
                                deadline: job.deadline,
                            }),
                            Err(error) => {
                                failed = true;
                                job.reservation
                                    .usage
                                    .lock()
                                    .expect("pipe admission reservation")
                                    .failed = true;
                                WriteOutcome::Indeterminate(error)
                            }
                        }
                    };
                    drop(job.frame);
                    drop(job.reservation);
                    let _ = writer_readiness.publish(&job.completion, outcome);
                    if failed {
                        while let Ok(job) = receiver.try_recv() {
                            drop(job.frame);
                            drop(job.reservation);
                            let _ = writer_readiness.publish(
                                &job.completion,
                                WriteOutcome::NotWritten(io::Error::new(
                                    io::ErrorKind::BrokenPipe,
                                    "runtime writer failed before dispatch",
                                )),
                            );
                        }
                        break;
                    }
                }
            })?;
        Ok(Self {
            readiness,
            sender,
            usage: Arc::new(Mutex::new(Usage::default())),
            limits,
        })
    }

    pub(crate) fn write(&self, bytes: Vec<u8>, deadline: Instant) -> io::Result<()> {
        self.enqueue(bytes, deadline)?.wait()
    }
    pub(crate) fn enqueue(&self, bytes: Vec<u8>, deadline: Instant) -> io::Result<WriteReceipt> {
        self.try_enqueue(OwnedFrame::legacy(bytes), WriteClass::Ordinary, deadline)
            .map_err(NotAdmitted::into_error)
    }

    fn encoding_limit(
        &self,
        class: WriteClass,
        allocation_limit: usize,
        deadline: Instant,
    ) -> io::Result<usize> {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "runtime write deadline",
            ));
        }
        if allocation_limit == 0 || allocation_limit > self.limits.oversized_allocation {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "runtime finite allocation policy exceeds writer maximum",
            ));
        }
        let usage = self.usage.lock().expect("pipe admission reservation");
        if usage.failed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "runtime writer failed",
            ));
        }
        let remaining = if usage.ordinary_count + usage.control_count >= self.limits.total_count {
            0
        } else {
            match class {
                WriteClass::Ordinary if usage.ordinary_count >= self.limits.ordinary_count => 0,
                WriteClass::Ordinary if usage.ordinary_count == 0 => self
                    .limits
                    .oversized_allocation
                    .max(self.limits.ordinary_bytes),
                WriteClass::Ordinary => self
                    .limits
                    .ordinary_bytes
                    .saturating_sub(usage.ordinary_bytes),
                WriteClass::ProtocolReplyCancel
                    if usage.control_count >= self.limits.control_count =>
                {
                    0
                }
                WriteClass::ProtocolReplyCancel => self
                    .limits
                    .control_bytes
                    .saturating_sub(usage.control_bytes),
            }
        };
        if remaining == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "runtime write count/byte budget full before encoding",
            ));
        }
        Ok(allocation_limit.min(remaining))
    }

    pub(crate) fn encode_json(
        &self,
        value: &impl serde::Serialize,
        class: WriteClass,
        allocation_limit: usize,
        deadline: Instant,
    ) -> io::Result<OwnedFrame> {
        let limit = self.encoding_limit(class, allocation_limit, deadline)?;
        OwnedFrame::encode_json(
            value,
            allocation_limit,
            limit,
            if limit < allocation_limit {
                io::ErrorKind::WouldBlock
            } else {
                io::ErrorKind::InvalidInput
            },
        )
    }

    #[allow(
        clippy::result_large_err,
        reason = "Admission failure returns ownership of the unqueued frame without allocation"
    )]
    pub(crate) fn try_enqueue(
        &self,
        frame: OwnedFrame,
        class: WriteClass,
        deadline: Instant,
    ) -> Result<WriteReceipt, NotAdmitted> {
        let reject = |frame, kind, message| {
            NotAdmitted::new(frame, class, deadline, io::Error::new(kind, message))
        };
        if Instant::now() >= deadline {
            return Err(reject(
                frame,
                io::ErrorKind::TimedOut,
                "runtime write deadline",
            ));
        }
        let bytes = frame.bytes.capacity();
        if frame.allocation_limit == 0
            || bytes > frame.allocation_limit
            || frame.allocation_limit > self.limits.oversized_allocation
        {
            return Err(reject(
                frame,
                io::ErrorKind::InvalidInput,
                "runtime encoded allocation exceeds finite budget",
            ));
        }
        let mut usage = self.usage.lock().expect("pipe admission reservation");
        if usage.failed {
            return Err(reject(
                frame,
                io::ErrorKind::BrokenPipe,
                "runtime writer failed",
            ));
        }
        let total = usage.ordinary_count.saturating_add(usage.control_count);
        let admitted = total < self.limits.total_count
            && match class {
                WriteClass::Ordinary => {
                    usage.ordinary_count < self.limits.ordinary_count
                        && if bytes > self.limits.ordinary_bytes {
                            usage.ordinary_count == 0
                        } else {
                            usage.ordinary_bytes <= self.limits.ordinary_bytes
                                && bytes
                                    <= self
                                        .limits
                                        .ordinary_bytes
                                        .saturating_sub(usage.ordinary_bytes)
                        }
                }
                WriteClass::ProtocolReplyCancel => {
                    usage.control_count < self.limits.control_count
                        && bytes
                            <= self
                                .limits
                                .control_bytes
                                .saturating_sub(usage.control_bytes)
                }
            };
        if !admitted {
            return Err(reject(
                frame,
                io::ErrorKind::WouldBlock,
                "runtime write count/byte budget full",
            ));
        }
        match class {
            WriteClass::Ordinary => {
                usage.ordinary_count += 1;
                usage.ordinary_bytes += bytes;
            }
            WriteClass::ProtocolReplyCancel => {
                usage.control_count += 1;
                usage.control_bytes += bytes;
            }
        }
        let (completion, receipt) = mpsc::sync_channel(1);
        let mut frame = frame;
        let lifetime = frame.lifetime.take();
        let job = WriteJob {
            frame,
            deadline,
            completion,
            reservation: Reservation {
                usage: self.usage.clone(),
                class,
                bytes,
            },
            lifetime,
        };
        let sent = self.sender.try_send(job);
        drop(usage);
        if let Err(error) = sent {
            let (mut job, kind) = match error {
                mpsc::TrySendError::Full(job) => (job, io::ErrorKind::WouldBlock),
                mpsc::TrySendError::Disconnected(job) => (job, io::ErrorKind::BrokenPipe),
            };
            drop(job.reservation);
            job.frame.lifetime = job.lifetime.take();
            return Err(reject(job.frame, kind, "runtime writer unavailable"));
        }
        Ok(WriteReceipt {
            result: receipt,
            deadline,
            terminal: Mutex::new(None),
        })
    }
}

#[cfg(test)]
mod codec_tests;

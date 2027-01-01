use super::*;
use std::cell::Cell;
use std::sync::OnceLock;

type StageResult<T> = Result<T, StageFailure>;

#[derive(Clone)]
struct StageFailure {
    reason: ExecutableFailure,
    timing: Option<ProbeTiming>,
}

impl From<ExecutableFailure> for StageFailure {
    fn from(reason: ExecutableFailure) -> Self {
        Self {
            reason,
            timing: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ProbeTiming {
    pub phase: &'static str,
    pub execution_ms: u64,
    pub budget_ms: u64,
    pub shared_wait_ms: u64,
}

impl ProbeTiming {
    pub(super) fn diagnostic(self, kind: RuntimeKind, queued: Duration, timeout: bool) -> String {
        let Self {
            phase,
            execution_ms,
            budget_ms,
            shared_wait_ms,
        } = self;
        let queue_ms = queued.as_millis() as u64;
        let code = if timeout {
            "probe_timeout"
        } else {
            "version_probe_failed"
        };
        tracing::warn!(
            runtime_family = version::variant(kind).family_id,
            code,
            phase,
            queue_ms,
            shared_wait_ms,
            execution_ms,
            budget_ms,
            "executable health probe failed"
        );
        let title = if timeout {
            "探测程序超时"
        } else {
            "运行环境检查失败"
        };
        let shared = if shared_wait_ms > 0 {
            format!("，等共用探测 {shared_wait_ms} ms")
        } else {
            String::new()
        };
        format!(
            "{title}（{phase}，排队 {queue_ms} ms{shared}，执行 {execution_ms} ms，预算 {budget_ms} ms）"
        )
    }
}

fn stage<T>(
    phase: &'static str,
    work: impl FnOnce(&ProbeBudget) -> Result<T, ExecutableFailure>,
) -> StageResult<T> {
    let started = Instant::now();
    let budget = ProbeBudget::new(EXECUTABLE_PROBE_TIMEOUT);
    work(&budget).map_err(|reason| stage_failure(reason, phase, started))
}

fn stage_failure(reason: ExecutableFailure, phase: &'static str, started: Instant) -> StageFailure {
    let timing = matches!(&reason, ProbeTimeout { .. }).then(|| ProbeTiming {
        phase,
        execution_ms: started.elapsed().as_millis() as u64,
        budget_ms: EXECUTABLE_PROBE_TIMEOUT.as_millis() as u64,
        shared_wait_ms: 0,
    });
    StageFailure { reason, timing }
}

type SharedNodeOutput = Arc<OnceLock<StageResult<String>>>;

#[derive(Default)]
pub(crate) struct BackgroundProbeBatch {
    nodes: Mutex<Vec<(Location, ExecutableFile, SharedNodeOutput)>>,
}

impl BackgroundProbeBatch {
    fn node_output(&self, location: &Location, path: &Path) -> StageResult<String> {
        let probe = || {
            stage("node_version", |budget| {
                location.node_version_output(path, budget)
            })
        };
        let Some(file) = location
            .target
            .is_local()
            .then(|| ExecutableFile::local(path.to_owned()))
            .flatten()
        else {
            return probe();
        };
        let output = {
            let mut nodes = self.nodes.lock().unwrap();
            match nodes
                .iter()
                .find(|(other, stamp, _)| other == location && *stamp == file)
            {
                Some((_, _, output)) => output.clone(),
                None => {
                    let output = SharedNodeOutput::default();
                    nodes.push((location.clone(), file, output.clone()));
                    output
                }
            }
        };
        let waiting = Instant::now();
        let mut executed_here = false;
        let result = output.get_or_init(|| {
            executed_here = true;
            probe()
        });
        result.clone().map_err(|mut failure| {
            if !executed_here && let Some(timing) = &mut failure.timing {
                timing.shared_wait_ms = waiting.elapsed().as_millis() as u64;
            }
            failure
        })
    }
}

impl ExecutableProbe {
    pub(crate) fn runs_on_host(&self) -> bool {
        self.location
            .as_ref()
            .is_ok_and(|location| location.target.is_local())
    }

    pub(crate) fn background_check(
        self,
        batch: &BackgroundProbeBatch,
        enqueued: Instant,
    ) -> ExecutableObservation {
        let started = Instant::now();
        let queued = started.duration_since(enqueued);
        if self.location.as_ref().is_ok_and(|location| {
            location.target.uses_ssh()
                || matches!(location.target, ExecutionTarget::ClaudeCageLocal(_))
        }) {
            return self.check_bootstrap(queued);
        }

        let result = self
            .location
            .as_ref()
            .map_err(|detail| {
                StageFailure::from(Unknown {
                    detail: detail.clone(),
                })
            })
            .and_then(|location| self.resolve(location, batch));
        let (resolved, files, failure, diagnostic) = match result {
            Ok((resolved, files)) => (resolved, files, None, None),
            Err(StageFailure { mut reason, timing }) => {
                if let ProbeTimeout { path, .. } = &mut reason {
                    *path = None;
                }
                let diagnostic =
                    timing.map(|timing| timing.diagnostic(self.runtime.type_id, queued, true));
                (Vec::new(), BTreeMap::new(), Some(reason), diagnostic)
            }
        };
        ExecutableObservation {
            runtime: self.runtime,
            generation: self.generation,
            diagnostic,
            location: self.location,
            started,
            resolved,
            failure,
            files,
        }
    }

    fn resolve(
        &self,
        location: &Location,
        batch: &BackgroundProbeBatch,
    ) -> StageResult<(Vec<ResolvedExecutable>, BTreeMap<String, ExecutableFile>)> {
        let kind = self.runtime.type_id;
        let fields: Vec<_> = searches(&self.runtime).collect();
        let (mut preparation, binary, node) = stage("executable_resolution", |budget| {
            let preparation =
                location.prepare_files(&self.runtime, &fields, None, None, false, budget)?;
            let entry = |field| {
                if fields.contains(&field) {
                    let file = searched_file(&preparation, &self.runtime, field)?;
                    Ok((file.path.clone(), ExecutableSource::Search))
                } else {
                    location.entry(&self.runtime, field, budget)
                }
            };
            let binary = (kind != RuntimeKind::Cohub)
                .then(|| entry(Binary))
                .transpose()?;
            let node = expects_node(&self.runtime)
                .then(|| entry(NodeBinary))
                .transpose()?;
            Ok((preparation, binary, node))
        })?;
        let node_version = node
            .as_ref()
            .map(|(path, _)| {
                let output = match preparation.node_version.as_deref() {
                    Some(output) => Cow::Borrowed(output),
                    None => Cow::Owned(batch.node_output(location, path)?),
                };
                Ok::<_, StageFailure>(location::node_version(kind, path, &output)?)
            })
            .transpose()?;
        let installation = binary
            .as_ref()
            .map(|(path, _)| {
                let current_stage = Cell::new(("binary_version", Instant::now()));
                location
                    .binary_version_by_stage(
                        kind,
                        path,
                        node.as_ref().map(|entry| entry.0.as_path()),
                        |stage| {
                            let phase = match stage {
                                version::VersionProbeStage::PiInstallation => "pi_installation",
                                version::VersionProbeStage::BinaryVersion => "binary_version",
                            };
                            current_stage.set((phase, Instant::now()));
                            ProbeBudget::new(EXECUTABLE_PROBE_TIMEOUT)
                        },
                    )
                    .map_err(|reason| {
                        let (phase, started) = current_stage.get();
                        stage_failure(reason, phase, started)
                    })
            })
            .transpose()?
            .flatten();
        if fields.contains(&Binary)
            && let Some((_, Some(file))) = &installation
        {
            preparation.files.insert("pi-entry".into(), file.clone());
        }
        let binary_version = installation.map(|(version, _)| version);
        let resolved = [
            (Binary, binary, binary_version),
            (NodeBinary, node, node_version),
        ]
        .into_iter()
        .filter_map(|(field, entry, version)| {
            let (path, source) = entry?;
            Some(ResolvedExecutable {
                field,
                path: path.to_string_lossy().into_owned(),
                source,
                version,
            })
        })
        .collect();
        Ok((resolved, preparation.files))
    }
}

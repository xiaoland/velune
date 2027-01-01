use super::*;

impl Location {
    pub(super) fn entry(
        &self,
        runtime: &RuntimeInstance,
        field: ExecutableField,
        budget: &ProbeBudget,
    ) -> Result<(PathBuf, ExecutableSource), ExecutableFailure> {
        let value = runtime
            .settings
            .get(field.key())
            .map(String::as_str)
            .unwrap_or_default();
        let missing = |value: &str| {
            if field == NodeBinary {
                NodeMissing {
                    field,
                    path: (!value.is_empty()).then(|| value.into()),
                }
            } else {
                PinnedPathMissing {
                    field,
                    path: value.into(),
                }
            }
        };
        if budget.finished() {
            return Err(ProbeTimeout { field, path: None });
        }
        if value == FOLLOW_SEARCH {
            let command = field
                .command(runtime.type_id)
                .ok_or_else(|| missing(value))?;
            let paths = executable_candidates(
                &self.target,
                &self.environment,
                self.home.as_deref(),
                command,
                version::variant(runtime.type_id).family_id,
                true,
                budget,
            )
            .map_err(|error| map_probe_error(field, None, error.code(), error.to_string()))?;
            return paths
                .into_iter()
                .next()
                .map(|path| (path, ExecutableSource::Search))
                .ok_or_else(|| {
                    if field == NodeBinary {
                        missing("")
                    } else {
                        SearchNotFound {
                            field,
                            command: command.into(),
                        }
                    }
                });
        }
        if value.is_empty() {
            return Err(missing(value));
        }
        let path = PathBuf::from(value);
        let script =
            field == Binary && matches!(runtime.type_id, RuntimeKind::Pi | RuntimeKind::DeepSeek);
        let metadata = if self.target.is_local() {
            local_executable_metadata(&path, script).map_err(|error| Unknown {
                detail: error.to_string(),
            })?
        } else {
            let mut command = self
                .target
                .python_helper("executable_metadata.py", EXECUTABLE_METADATA);
            command
                .command
                .arg(&path)
                .arg(if script { "script" } else { "native" });
            let output = self
                .target
                .probe_output_with_settings(
                    command,
                    None,
                    self.home.as_deref(),
                    &self.environment,
                    budget,
                )
                .map_err(|error| {
                    map_probe_error(field, Some(&path), error.code(), error.to_string())
                })?;
            match std::str::from_utf8(&output).ok().map(str::trim) {
                Some("file") => "file",
                Some("missing") => "missing",
                _ => "invalid",
            }
        };
        match metadata {
            "file" => Ok((path, ExecutableSource::Pinned)),
            "missing" => Err(missing(value)),
            _ => Err(NotExecutable {
                field,
                path: value.into(),
            }),
        }
    }

    pub(super) fn node_version(
        &self,
        kind: RuntimeKind,
        path: &Path,
        budget: &ProbeBudget,
    ) -> Result<String, ExecutableFailure> {
        let output = self.node_version_output(path, budget)?;
        node_version(kind, path, &output)
    }

    pub(super) fn node_version_output(
        &self,
        path: &Path,
        budget: &ProbeBudget,
    ) -> Result<String, ExecutableFailure> {
        let mut command = velune_process::command(path);
        command.arg("--version");
        self.target
            .probe_output_with_settings(
                command,
                None,
                self.home.as_deref(),
                &self.environment,
                budget,
            )
            .map(|output| String::from_utf8_lossy(&output).into_owned())
            .map_err(|err| map_probe_error(NodeBinary, Some(path), err.code(), err.to_string()))
    }
}

pub(super) fn node_version(
    kind: RuntimeKind,
    path: &Path,
    text: &str,
) -> Result<String, ExecutableFailure> {
    let field = NodeBinary;
    let detected = text.trim().trim_start_matches('v');
    let required = if kind == RuntimeKind::Cohub {
        (24, 0, 0)
    } else {
        (22, 19, 0)
    };
    let mut versions = detected.split('.').map(|v| v.parse::<u64>());
    match (versions.next(), versions.next(), versions.next()) {
        (Some(Ok(major)), Some(Ok(minor)), Some(Ok(patch)))
            if (major, minor, patch) >= required =>
        {
            Ok(detected.into())
        }
        (Some(Ok(_)), Some(Ok(_)), Some(Ok(_))) => Err(NodeVersionUnsupported {
            field,
            path: path.to_string_lossy().into_owned(),
            detected: detected.into(),
            required: format!("≥{}.{}.{}", required.0, required.1, required.2),
        }),
        _ => Err(VersionProbeFailed {
            field,
            path: path.to_string_lossy().into_owned(),
            detail: text.to_owned(),
        }),
    }
}

impl Location {
    pub(super) fn binary_version(
        &self,
        kind: RuntimeKind,
        path: &Path,
        node: Option<&Path>,
        budget: &ProbeBudget,
    ) -> Result<Option<(String, Option<ExecutableFile>)>, ExecutableFailure> {
        self.binary_version_by_stage(kind, path, node, |_| budget.clone())
    }

    pub(super) fn binary_version_by_stage(
        &self,
        kind: RuntimeKind,
        path: &Path,
        node: Option<&Path>,
        budget_for: impl Fn(version::VersionProbeStage) -> ProbeBudget,
    ) -> Result<Option<(String, Option<ExecutableFile>)>, ExecutableFailure> {
        if kind.uses_acp_client() {
            return Ok(None);
        }
        let adapter = version::variant(kind);
        let installation = version::probe_installation_by_stage(
            adapter.family_id,
            path,
            node,
            &self.target,
            self.home.as_deref(),
            &self.environment,
            budget_for,
        );
        let version = installation
            .version
            .map_err(|err| map_probe_error(Binary, Some(path), err.code(), err.to_string()))?;
        let version = adapter
            .validate_version(path, version)
            .map_err(|version| crate::error::executable_version_failure(&version))?;
        Ok(Some((version, installation.file)))
    }
}

pub(super) fn expects_node(runtime: &RuntimeInstance) -> bool {
    runtime.type_id.runs_on_node()
        || runtime
            .settings
            .get(NodeBinary.key())
            .is_some_and(|value| !value.is_empty())
}

pub(super) fn searched_file<'a>(
    prepared: &'a ExecutablePreparation,
    runtime: &RuntimeInstance,
    field: ExecutableField,
) -> Result<&'a ExecutableFile, ExecutableFailure> {
    let command = field.command(runtime.type_id).unwrap_or_default();
    prepared.files.get(command).ok_or_else(|| {
        if field == NodeBinary {
            NodeMissing { field, path: None }
        } else {
            SearchNotFound {
                field,
                command: command.into(),
            }
        }
    })
}

pub(super) fn checked_node_version(
    location: &Location,
    kind: RuntimeKind,
    path: &Path,
    output: Option<&str>,
    budget: &ProbeBudget,
) -> Result<String, ExecutableFailure> {
    match output {
        Some(text) => node_version(kind, path, text),
        None => location.node_version(kind, path, budget),
    }
}

impl Location {
    pub(super) fn prepare_files(
        &self,
        runtime: &RuntimeInstance,
        fields: &[ExecutableField],
        cwd: Option<&Path>,
        previous: Option<&ExecutableObservation>,
        observe_default_resources: bool,
        budget: &ProbeBudget,
    ) -> Result<ExecutablePreparation, ExecutableFailure> {
        let mut prepared = ExecutablePreparation {
            directory_available: true,
            files: BTreeMap::new(),
            node_version: None,
            default_resources: None,
        };
        if fields.is_empty() && !observe_default_resources {
            return Ok(prepared);
        }
        let mut references = BTreeMap::new();
        let command_kind = version::variant(runtime.type_id).family_id;
        if fields.contains(&Binary)
            && runtime.type_id.runs_on_node()
            && !fields.contains(&NodeBinary)
            && let Some(path) = runtime.settings.get(NodeBinary.key()).map(Path::new)
            && self.target.validate_path(path).is_ok()
        {
            references.insert("pinned-node", path);
        }
        if let Some(file) = previous.and_then(|previous| previous.files.get("pi-entry")) {
            references.insert("pi-entry", file.path.as_path());
        }
        let commands = fields
            .iter()
            .map(|&field| {
                field
                    .command(runtime.type_id)
                    .ok_or_else(|| PinnedPathMissing {
                        field,
                        path: String::new(),
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if !self.target.is_local() {
            use velune_agent_runtime::execution::{NodeVersionCheck, RemoteExecutableProbe};
            let node = if fields.contains(&NodeBinary) {
                NodeVersionCheck::Confirm {
                    previous: previous.and_then(|value| value.files.get("node")),
                }
            } else {
                NodeVersionCheck::Skip
            };
            let prepared = self
                .target
                .prepare_remote_executables(
                    RemoteExecutableProbe {
                        commands: &commands,
                        references: &references,
                        cwd,
                        os_home: self.home.as_deref(),
                        settings: &self.environment,
                        node,
                        observe_default_resources,
                    },
                    budget,
                )
                .map_err(|error| {
                    map_probe_error(
                        fields.first().copied().unwrap_or(Binary),
                        None,
                        error.code(),
                        error.to_string(),
                    )
                })?;
            if prepared
                .files
                .values()
                .any(|file| self.target.validate_path(&file.path).is_err())
            {
                return Err(Unknown {
                    detail: "运行环境返回了无效的可执行文件路径".into(),
                });
            }
            return Ok(prepared);
        }
        if let Some(first_field) = fields.first() {
            use crate::runtime_discovery::{local_executable_directories, local_executables_in};
            let directories =
                local_executable_directories(self.home.as_deref(), &self.environment, budget)
                    .map_err(|error| {
                        map_probe_error(*first_field, None, error.code(), error.to_string())
                    })?;
            for command in commands {
                if let Some(file) = local_executables_in(&directories, command, command_kind)
                    .next()
                    .and_then(ExecutableFile::local)
                {
                    prepared.files.insert(command.into(), file);
                }
            }
        }
        for (name, path) in references {
            if let Some(file) = ExecutableFile::local(path.to_owned()) {
                prepared.files.insert(name.into(), file);
            }
        }
        Ok(prepared)
    }
}

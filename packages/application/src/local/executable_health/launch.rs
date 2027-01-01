use super::*;

pub(in crate::local) struct LaunchLocation<'a> {
    pub(in crate::local) target: &'a ExecutionTarget,
    pub(in crate::local) home: Option<&'a Path>,
    pub(in crate::local) environment: &'a RuntimeEnvironmentSettings,
}

pub(in crate::local) fn resolve_launch<'a>(
    health: &LaunchHealth,
    runtime: &'a RuntimeInstance,
    location: LaunchLocation<'_>,
    cwd: Option<&Path>,
    observe_default_resources: bool,
    budget: &ProbeBudget,
) -> Result<LaunchRuntime<'a>, RuntimeError> {
    let LaunchLocation {
        target,
        home,
        environment,
    } = location;
    let executable_error =
        |reason| RuntimeError::executable(HarnessExecutableHealth::unavailable(reason));
    let workdir_error = || RuntimeError::invalid("会话工作目录必须是执行机器上的已有目录");
    let fields = searches(runtime).collect::<Vec<_>>();
    if let Some(cwd) = cwd {
        target.validate_path(cwd).map_err(|_| workdir_error())?;
        if !observe_default_resources
            && (fields.is_empty() || target.is_local())
            && !target
                .is_directory_with_budget(cwd, budget)
                .map_err(|error| {
                    super::super::runtime_execution::environment_operation_error(
                        "会话工作目录检查",
                        error.code(),
                        &error,
                    )
                })?
        {
            return Err(workdir_error());
        }
    }
    if fields.is_empty() && !observe_default_resources {
        return Ok(LaunchRuntime {
            runtime: Cow::Borrowed(runtime),
            binary_version: None,
            resources: None,
        });
    }

    let started = Instant::now();
    let location = Location {
        target: target.clone(),
        home: home.map(Path::to_owned),
        environment: environment.clone(),
    };
    let generation = health
        .generations
        .get(&runtime.id)
        .copied()
        .unwrap_or_default();
    let previous = health
        .observations
        .lock()
        .unwrap()
        .get(&runtime.id)
        .filter(|value| {
            value.generation == generation
                && value.runtime == *runtime
                && value.location.as_ref().ok() == Some(&location)
        })
        .cloned();
    let mut prepared = location
        .prepare_files(
            runtime,
            &fields,
            cwd,
            previous.as_ref(),
            observe_default_resources,
            budget,
        )
        .map_err(executable_error)?;
    if !prepared.directory_available {
        return Err(workdir_error());
    }
    let resources = if observe_default_resources {
        let path = prepared
            .default_resources
            .take()
            .filter(|reply| reply.writable)
            .and_then(|reply| reply.path)
            .filter(|path| target.validate_path(path).is_ok())
            .ok_or_else(super::super::runtime_execution::default_resources_unavailable)?;
        Some(path)
    } else {
        None
    };
    if fields.is_empty() {
        return Ok(LaunchRuntime {
            runtime: Cow::Borrowed(runtime),
            binary_version: None,
            resources,
        });
    }

    let same_file = |name: &str, current: &ExecutablePreparation| {
        current.files.get(name).is_some_and(|file| {
            previous.as_ref().and_then(|value| value.files.get(name)) == Some(file)
        })
    };
    let mut resolved = runtime.clone();
    let mut entries = Vec::with_capacity(fields.len());
    let kind = runtime.type_id;
    for &field in &fields {
        let file = searched_file(&prepared, runtime, field).map_err(executable_error)?;
        resolved
            .settings
            .insert(field.key().into(), file.path.to_string_lossy().into_owned());
        entries.push(ResolvedExecutable {
            field,
            path: file.path.to_string_lossy().into_owned(),
            source: ExecutableSource::Search,
            version: None,
        });
    }
    let mut binary_version = None;
    // Node is validated before any harness version command can use it.
    for field in [NodeBinary, Binary] {
        let Some(entry) = entries.iter_mut().find(|entry| entry.field == field) else {
            continue;
        };
        let command = field.command(kind).expect("prepared search command");
        let path = Path::new(&entry.path);
        let dependencies_match = field == NodeBinary
            || ((!kind.runs_on_node()
                || same_file(
                    if fields.contains(&NodeBinary) {
                        "node"
                    } else {
                        "pinned-node"
                    },
                    &prepared,
                ))
                && (kind != RuntimeKind::Pi || same_file("pi-entry", &prepared)));
        let observed_version = previous
            .as_ref()
            .filter(|_| same_file(command, &prepared) && dependencies_match)
            .and_then(|previous| previous.version(field));
        entry.version = match (observed_version, field) {
            (Some(version), _) => Some(version),
            (None, NodeBinary) => Some(
                checked_node_version(
                    &location,
                    kind,
                    path,
                    prepared.node_version.as_deref(),
                    budget,
                )
                .map_err(executable_error)?,
            ),
            (None, Binary) => {
                let node = setting_path_optional(&resolved, NodeBinary.key());
                let installation = location
                    .binary_version(kind, path, node.as_deref(), budget)
                    .map_err(executable_error)?;
                if kind == RuntimeKind::Pi {
                    prepared.files.remove("pi-entry");
                    if let Some((_, Some(file))) = &installation {
                        prepared.files.insert("pi-entry".into(), file.clone());
                    }
                }
                installation.map(|(version, _)| version)
            }
        };
        if field == Binary {
            binary_version = entry.version.clone();
        }
    }

    let (previous_entries, previous_failure) = previous
        .map(|value| (value.resolved, value.failure))
        .unwrap_or_default();
    entries.extend(
        previous_entries
            .into_iter()
            .filter(|entry| !fields.contains(&entry.field)),
    );
    entries.sort_by_key(|entry| entry.field == NodeBinary);
    let expected_fields =
        usize::from(kind != RuntimeKind::Cohub) + usize::from(expects_node(runtime));
    // Successful search checks cannot clear a failed or unobserved pinned entry.
    let failure = (entries.len() < expected_fields).then(|| {
        previous_failure
            .filter(|failure| failed_field(failure).is_some_and(|field| !fields.contains(&field)))
            .unwrap_or_else(|| Unknown {
                detail: "固定的程序路径尚未完成健康检查".into(),
            })
    });
    health.publish(ExecutableObservation {
        runtime: runtime.clone(),
        generation,
        diagnostic: None,
        location: Ok(location),
        started,
        files: prepared.files,
        resolved: entries,
        failure,
    });
    Ok(LaunchRuntime {
        runtime: Cow::Owned(resolved),
        binary_version,
        resources,
    })
}

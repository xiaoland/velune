use super::background::ProbeTiming;
use super::location::node_version;
use super::*;
use velune_agent_runtime::execution::{
    ExecutableProbeEntry, ExecutableStageBudgets, ExecutableStageFailure,
};

// Includes OpenSSH's 10-second ConnectTimeout or Cage startup and the bootstrap
// handoff. The guest enforces separate deadlines for resolution and versions.
const TRANSPORT_ALLOWANCE_MS: u64 = 11_000;
const STAGES: ExecutableStageBudgets = ExecutableStageBudgets {
    resolution_ms: 2_000,
    version_ms: 4_000,
};

impl ExecutableProbe {
    pub(super) fn check_bootstrap(self, queued: Duration) -> ExecutableObservation {
        let started = Instant::now();
        let mut observation = ExecutableObservation {
            runtime: self.runtime,
            location: self.location,
            generation: self.generation,
            started,
            resolved: Vec::new(),
            files: BTreeMap::new(),
            failure: None,
            diagnostic: None,
        };
        let location = observation
            .location
            .as_ref()
            .expect("validated bootstrap location");
        let transport_phase = if location.target.uses_ssh() {
            "ssh_transport"
        } else {
            "cage_transport"
        };
        let runtime = &observation.runtime;
        let kind = runtime.type_id;
        let adapter = version::variant(kind);
        let family = adapter.family_id;
        let has_node = expects_node(runtime);
        let mut entries = BTreeMap::new();
        let fields = [
            (kind != RuntimeKind::Cohub).then_some(("binary", Binary)),
            has_node.then_some(("node", NodeBinary)),
        ];
        for (name, field) in fields.into_iter().flatten() {
            let value = runtime
                .settings
                .get(field.key())
                .map(String::as_str)
                .unwrap_or_default();
            let (path, command) = if value == FOLLOW_SEARCH {
                (None, field.command(kind))
            } else if value.is_empty() {
                (None, None)
            } else {
                (Some(Path::new(value)), None)
            };
            if path.is_some_and(|path| location.target.validate_path(path).is_err()) {
                observation.failure = Some(missing(field, path, command));
                return observation;
            }
            entries.insert(
                name,
                ExecutableProbeEntry {
                    path,
                    command,
                    script: field == Binary
                        && matches!(kind, RuntimeKind::Pi | RuntimeKind::DeepSeek),
                },
            );
        }

        let primary_field = if kind == RuntimeKind::Cohub {
            NodeBinary
        } else {
            Binary
        };
        let version_stages = u64::from(has_node)
            + u64::from(!matches!(
                kind,
                RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::Cohub
            ))
            + u64::from(kind == RuntimeKind::Pi);
        let budget_ms =
            TRANSPORT_ALLOWANCE_MS + STAGES.resolution_ms + version_stages * STAGES.version_ms;
        let bootstrap_started = Instant::now();
        let budget = ProbeBudget::new(Duration::from_millis(budget_ms));
        let prepared = location
            .target
            .probe_bootstrap_executables(
                &entries,
                family,
                location.home.as_deref(),
                &location.environment,
                STAGES,
                &budget,
            )
            .map_err(|error| ExecutableStageFailure {
                phase: if error.code() == "timeout" {
                    if location.target.uses_ssh() {
                        "ssh_bootstrap"
                    } else {
                        "cage_bootstrap"
                    }
                } else {
                    transport_phase
                }
                .into(),
                code: if error.code() == "timeout" {
                    "timeout"
                } else {
                    "probe_failed"
                }
                .into(),
                elapsed_ms: bootstrap_started.elapsed().as_millis() as u64,
                budget_ms,
            })
            .and_then(|prepared| match prepared.failed {
                Some(error) => Err(error),
                None => Ok(prepared),
            });
        let mut prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                let phase = match error.phase.as_str() {
                    "node_version" => "node_version",
                    "binary_version" => "binary_version",
                    "pi_installation" => "pi_installation",
                    "executable_resolution" => "executable_resolution",
                    "cage_bootstrap" => "cage_bootstrap",
                    "ssh_bootstrap" => "ssh_bootstrap",
                    _ => transport_phase,
                };
                let field = if phase == "node_version" {
                    NodeBinary
                } else {
                    primary_field
                };
                let timeout = error.code == "timeout";
                let timing = ProbeTiming {
                    phase,
                    execution_ms: error.elapsed_ms,
                    budget_ms: error.budget_ms,
                    shared_wait_ms: 0,
                };
                observation.diagnostic = Some(timing.diagnostic(kind, queued, timeout));
                observation.failure = Some(if timeout {
                    ProbeTimeout { field, path: None }
                } else {
                    VersionProbeFailed {
                        field,
                        path: String::new(),
                        detail: String::new(),
                    }
                });
                return observation;
            }
        };
        for (name, field) in fields.into_iter().flatten() {
            let entry = &entries[name];
            let file = prepared.files.remove(name);
            let Some(file) = file.filter(|file| location.target.validate_path(&file.path).is_ok())
            else {
                observation.failure = Some(
                    if prepared.missing.get(name).map(String::as_str) == Some("not_executable") {
                        NotExecutable {
                            field,
                            path: entry
                                .path
                                .map(|path| path.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        }
                    } else {
                        missing(field, entry.path, entry.command)
                    },
                );
                return observation;
            };
            let source = if entry.command.is_some() {
                ExecutableSource::Search
            } else {
                ExecutableSource::Pinned
            };
            let path = file.path.to_string_lossy().into_owned();
            observation
                .files
                .insert(field.command(kind).unwrap_or(name).into(), file);
            observation.resolved.push(ResolvedExecutable {
                field,
                path,
                source,
                version: None,
            });
        }
        for resolved in observation.resolved.iter_mut().rev() {
            let path = Path::new(&resolved.path);
            let result =
                match resolved.field {
                    NodeBinary => node_version(
                        kind,
                        path,
                        prepared.node_version.as_deref().unwrap_or_default(),
                    )
                    .map(Some),
                    Binary if kind.uses_acp_client() => Ok(None),
                    Binary => {
                        let mut result = Ok(());
                        if let Some(installation) = &prepared.pi_installation {
                            result = version::parse_pi_installation(
                                path,
                                &location.target,
                                installation,
                            )
                            .map(|(_, file)| {
                                if let Some(file) = file {
                                    observation.files.insert("pi-entry".into(), file);
                                }
                            })
                            .map_err(|error| {
                                map_probe_error(Binary, Some(path), error.code(), error.to_string())
                            });
                        }
                        result.and_then(|()| {
                            let detected = version::parse_cli_version(
                                prepared
                                    .binary_version
                                    .as_deref()
                                    .unwrap_or_default()
                                    .as_bytes(),
                            )
                            .map_err(|error| VersionProbeFailed {
                                field: Binary,
                                path: resolved.path.clone(),
                                detail: error.to_string(),
                            })?;
                            if adapter.versions.contains(&detected) {
                                Ok(Some(detected))
                            } else {
                                Err(VersionOutOfRange {
                                    field: Binary,
                                    path: resolved.path.clone(),
                                    detected,
                                    supported: adapter.versions.describe(),
                                })
                            }
                        })
                    }
                };
            match result {
                Ok(value) => resolved.version = value,
                Err(failure) => {
                    observation.failure = Some(failure);
                    break;
                }
            }
        }
        observation
    }
}

fn missing(
    field: ExecutableField,
    path: Option<&Path>,
    command: Option<&str>,
) -> ExecutableFailure {
    let path = path.map(|path| path.to_string_lossy().into_owned());
    match (field, command) {
        (NodeBinary, _) => NodeMissing { field, path },
        (_, Some(command)) => SearchNotFound {
            field,
            command: command.into(),
        },
        _ => PinnedPathMissing {
            field,
            path: path.unwrap_or_default(),
        },
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use velune_agent_runtime::execution::LocalCageTarget;
    use velune_test_support::TempRoot;

    #[test]
    fn local_cage_checks_entry_and_versions_in_one_guest_start() {
        let root = TempRoot::new("cage-executable-probe");
        let cage = root.executable(
            "cage",
            r#"#!/bin/sh
[ "$#" -ge 4 ] && [ "$1 $2 $3" = 'run --workdir /' ] || exit 64
printf '.\n' >> "$0.calls"
/bin/ln -s "$0-claude" "$0.claude" || exit 1
trap '/bin/rm "$0.claude"' EXIT
shift 3
"$@"
"#,
        );
        root.executable(
            "cage-claude",
            "#!/bin/sh\nprintf '2.1.327 (Claude Code)\n'\n",
        );
        let binary = root.join("cage.claude");
        assert!(!binary.exists());
        let node = root.executable("node", "#!/bin/sh\nprintf 'v24.22.1\\n'\n");
        let observation = ExecutableProbe {
            runtime: RuntimeInstance {
                enabled: true,
                id: "fixture-claude".into(),
                name: "Claude fixture".into(),
                type_id: RuntimeKind::ClaudeCode,
                gateway_id: String::new(),
                settings: BTreeMap::from([
                    ("binary".into(), binary.to_string_lossy().into()),
                    ("nodeBinary".into(), node.to_string_lossy().into()),
                ]),
            },
            generation: 0,
            location: Ok(Location {
                target: ExecutionTarget::ClaudeCageLocal(LocalCageTarget { binary: cage }),
                home: None,
                environment: RuntimeEnvironmentSettings::default(),
            }),
        }
        .background_check(&Default::default(), Instant::now());
        assert!(matches!(
            observation.health(),
            HarnessExecutableHealth::Available { resolved }
                if resolved.len() == 2 && resolved.iter().all(|entry| entry.version.is_some())
        ));
        assert_eq!(root.read("cage.calls"), ".\n");
    }
}

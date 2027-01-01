use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::PathBuf};
use velune_application_api::{
    AgentHarness, AgentRuntime, Failure, FailureClass, HarnessHomePolicy, HarnessRuntimeBinding,
    LOCAL_RUNTIME_ID, RuntimeEnvironmentSpec, RuntimeExecution, RuntimeHome, RuntimeInstance,
    RuntimeTransport,
};

const EXECUTION_SETTING: &str = "execution";

pub(crate) fn local_runtime() -> AgentRuntime {
    AgentRuntime {
        id: LOCAL_RUNTIME_ID.into(),
        name: "本机".into(),
        spec: RuntimeEnvironmentSpec::Local,
        environment_settings: Default::default(),
        built_in: true,
        enabled: true,
    }
}

pub(crate) fn migrate_runtime_instances(
    instances: Vec<RuntimeInstance>,
) -> Result<(Vec<AgentRuntime>, Vec<AgentHarness>), Failure> {
    let mut runtimes = Vec::new();
    let harnesses = instances
        .into_iter()
        .map(|instance| convert_instance(&mut runtimes, instance, Conversion::Migration))
        .collect::<Result<Vec<_>, _>>()?;
    validate_runtime_catalog(&runtimes, &harnesses)?;
    Ok((runtimes, harnesses))
}

pub(crate) fn bind_legacy(
    runtimes: &mut Vec<AgentRuntime>,
    instance: RuntimeInstance,
) -> Result<AgentHarness, Failure> {
    convert_instance(runtimes, instance, Conversion::LegacyEdit)
}

#[derive(Clone, Copy)]
enum Conversion {
    Migration,
    LegacyEdit,
}

fn convert_instance(
    runtimes: &mut Vec<AgentRuntime>,
    mut instance: RuntimeInstance,
    conversion: Conversion,
) -> Result<AgentHarness, Failure> {
    let execution = match conversion {
        Conversion::Migration => instance.execution_settings(),
        Conversion::LegacyEdit => Ok(validate_legacy_binding_edit(&instance)?),
    };
    let raw = instance.settings.remove(EXECUTION_SETTING);
    let (runtime_binding, legacy_execution_raw) = match (execution, raw) {
        (Ok(execution), raw) => {
            let runtime = match &execution.transport {
                RuntimeTransport::Local => LOCAL_RUNTIME_ID.into(),
                RuntimeTransport::Ssh {
                    binary,
                    destination,
                    port,
                } => {
                    let managed_home_root = match &execution.home {
                        RuntimeHome::Managed { remote_root } => remote_root.clone(),
                        _ => None,
                    };
                    let resources = &execution.remote_resources_directory;
                    let encoded = serde_json::to_vec(&(
                        binary,
                        destination,
                        port,
                        &managed_home_root,
                        resources,
                    ))?;
                    let spec = RuntimeEnvironmentSpec::Ssh {
                        binary: binary.clone(),
                        destination: destination.clone(),
                        port: *port,
                        managed_home_root,
                        remote_resources_directory: resources.clone(),
                    };
                    let digest_id = format!("ssh-{:x}", Sha256::digest(encoded));
                    intern_environment(runtimes, digest_id, destination, spec, conversion)?
                }
            };
            let legacy_raw = raw.filter(|raw| has_unmapped_fields(raw, &execution));
            let home = match execution.home {
                RuntimeHome::Inherit => HarnessHomePolicy::Inherit,
                RuntimeHome::Existing { path } => HarnessHomePolicy::Existing { path },
                RuntimeHome::Managed { .. } => HarnessHomePolicy::Managed,
            };
            (
                HarnessRuntimeBinding::Bound {
                    runtime_id: runtime,
                    home,
                },
                legacy_raw,
            )
        }
        (Err(_), Some(raw_execution)) => (
            HarnessRuntimeBinding::LegacyUnresolved { raw_execution },
            None,
        ),
        (Err(error), None) => return Err(error),
    };
    Ok(AgentHarness {
        id: instance.id,
        name: instance.name,
        enabled: instance.enabled,
        type_id: instance.type_id,
        gateway_id: instance.gateway_id,
        runtime_binding,
        legacy_execution_raw,
        settings: instance.settings,
    })
}

fn intern_environment(
    runtimes: &mut Vec<AgentRuntime>,
    digest_id: String,
    name: &str,
    spec: RuntimeEnvironmentSpec,
    conversion: Conversion,
) -> Result<String, Failure> {
    let id = match conversion {
        Conversion::Migration => {
            if let Some(runtime) = runtimes.iter().find(|runtime| runtime.id == digest_id) {
                if runtime.spec != spec {
                    return Err(Failure::invalid("SSH 运行环境标识与现有配置冲突"));
                }
                return Ok(digest_id);
            }
            digest_id
        }
        Conversion::LegacyEdit => {
            if let Some(runtime) = runtimes
                .iter()
                .find(|runtime| runtime.spec == spec && runtime.environment_settings.is_empty())
            {
                return Ok(runtime.id.clone());
            }
            let mut id = digest_id.clone();
            let mut suffix = 1;
            while runtimes.iter().any(|runtime| runtime.id == id) {
                id = format!("{digest_id}-{suffix}");
                suffix += 1;
            }
            id
        }
    };
    runtimes.push(AgentRuntime {
        id: id.clone(),
        name: name.into(),
        spec,
        environment_settings: Default::default(),
        built_in: false,
        enabled: true,
    });
    Ok(id)
}

pub(crate) fn validate_legacy_binding_edit(
    runtime: &RuntimeInstance,
) -> Result<RuntimeExecution, Failure> {
    let execution = runtime.execution_settings()?;
    if runtime
        .settings
        .get(EXECUTION_SETTING)
        .is_some_and(|raw| has_unmapped_fields(raw, &execution))
    {
        return Err(Failure::new(
            FailureClass::Unsupported,
            "此执行配置无法通过旧版表单完整保存，请升级客户端",
        ));
    }
    Ok(execution)
}

fn has_unmapped_fields(raw: &str, execution: &RuntimeExecution) -> bool {
    use serde_json::Value;

    fn matches_mapped(original: &Value, mapped: &Value) -> bool {
        match (original, mapped) {
            (Value::Object(original), Value::Object(mapped)) => {
                original.iter().all(|(key, value)| {
                    mapped
                        .get(key)
                        .is_some_and(|mapped| matches_mapped(value, mapped))
                })
            }
            _ => original == mapped,
        }
    }

    if matches!(execution.transport, RuntimeTransport::Local)
        && execution.remote_resources_directory.is_some()
    {
        return true;
    }
    match (serde_json::from_str(raw), serde_json::to_value(execution)) {
        (Ok(original), Ok(mapped)) => !matches_mapped(&original, &mapped),
        _ => true,
    }
}

pub(crate) fn environment_target(
    spec: RuntimeEnvironmentSpec,
) -> (
    velune_agent_runtime::execution::ExecutionTarget,
    Option<String>,
) {
    use velune_agent_runtime::execution::{
        ClaudeCageTarget, CloudflareSandboxTarget, ExecutionTarget, LocalCageTarget, SshTarget,
    };
    match spec {
        RuntimeEnvironmentSpec::CloudflareSandbox {
            endpoint_url,
            sandbox_id,
            remote_resources_directory,
            ..
        } => (
            ExecutionTarget::CloudflareSandbox(CloudflareSandboxTarget::new(
                endpoint_url,
                sandbox_id,
            )),
            remote_resources_directory,
        ),
        RuntimeEnvironmentSpec::Local => (ExecutionTarget::Local, None),
        RuntimeEnvironmentSpec::CohubRuntime { .. } => (ExecutionTarget::Local, None),
        RuntimeEnvironmentSpec::Ssh {
            binary,
            destination,
            port,
            remote_resources_directory,
            ..
        } => (
            ExecutionTarget::Ssh(SshTarget {
                binary: binary.into(),
                destination,
                port,
            }),
            remote_resources_directory,
        ),
        RuntimeEnvironmentSpec::ClaudeCageLocal {
            cage_binary,
            remote_resources_directory,
            ..
        } => (
            ExecutionTarget::ClaudeCageLocal(LocalCageTarget {
                binary: cage_binary.into(),
            }),
            remote_resources_directory,
        ),
        RuntimeEnvironmentSpec::ClaudeCage {
            binary,
            destination,
            port,
            remote_resources_directory,
            cage_binary,
            profile_or_instance,
            allow_host_loopback_tunnel,
            ..
        } => (
            ExecutionTarget::ClaudeCage(ClaudeCageTarget {
                ssh: SshTarget {
                    binary: binary.into(),
                    destination,
                    port,
                },
                cage_binary: cage_binary.map(PathBuf::from),
                profile_or_instance,
                allow_host_loopback_tunnel,
            }),
            remote_resources_directory,
        ),
    }
}

fn managed_home_root(spec: &RuntimeEnvironmentSpec) -> Option<&String> {
    match spec {
        RuntimeEnvironmentSpec::Local | RuntimeEnvironmentSpec::CohubRuntime { .. } => None,
        RuntimeEnvironmentSpec::Ssh {
            managed_home_root, ..
        }
        | RuntimeEnvironmentSpec::ClaudeCage {
            managed_home_root, ..
        }
        | RuntimeEnvironmentSpec::ClaudeCageLocal {
            managed_home_root, ..
        }
        | RuntimeEnvironmentSpec::CloudflareSandbox {
            managed_home_root, ..
        } => managed_home_root.as_ref(),
    }
}

fn configured_home(
    spec: &RuntimeEnvironmentSpec,
    policy: &HarnessHomePolicy,
) -> Result<RuntimeHome, Failure> {
    let root = managed_home_root(spec);
    let target = environment_target(spec.clone()).0;
    let validate = |path: &String| {
        target
            .validate_path(path.as_ref())
            .map_err(|e| Failure::new(FailureClass::Defect, e.to_string()))
    };
    match policy {
        HarnessHomePolicy::Inherit => Ok(RuntimeHome::Inherit),
        HarnessHomePolicy::Existing { path } => {
            validate(path)?;
            Ok(RuntimeHome::Existing { path: path.clone() })
        }
        HarnessHomePolicy::Managed => {
            if !target.is_local() {
                validate(root.ok_or_else(|| {
                    Failure::invalid("远端 managed HOME 必须指定远端绝对根目录")
                })?)?;
            }
            Ok(RuntimeHome::Managed {
                remote_root: root.cloned(),
            })
        }
    }
}

fn validate_environment(runtime: &AgentRuntime) -> Result<(), Failure> {
    let spec = &runtime.spec;
    let (target, resources) = environment_target(spec.clone());
    target
        .validate()
        .map_err(|e| Failure::new(FailureClass::Defect, e.to_string()))?;
    for path in managed_home_root(spec)
        .into_iter()
        .chain(resources.as_ref())
    {
        target
            .validate_path(path.as_ref())
            .map_err(|e| Failure::new(FailureClass::Defect, e.to_string()))?;
    }
    driver_environment_settings(&runtime.environment_settings)
        .validate()
        .map_err(|error| Failure::new(FailureClass::Defect, error.to_string()))?;
    if runtime.environment_settings.compute_profile.is_some()
        && !target.capabilities().resize_compute
    {
        return Err(Failure::new(
            FailureClass::Unsupported,
            "此环境不支持调整计算规格",
        ));
    }
    Ok(())
}

fn binding_environment<'a>(
    runtimes: &'a [AgentRuntime],
    runtime_id: &str,
) -> Result<&'a RuntimeEnvironmentSpec, Failure> {
    if runtime_id == LOCAL_RUNTIME_ID {
        return Ok(&RuntimeEnvironmentSpec::Local);
    }
    runtimes
        .iter()
        .find(|runtime| runtime.id == runtime_id)
        .map(|runtime| &runtime.spec)
        .ok_or_else(|| Failure::not_found("代理绑定的运行环境", runtime_id))
}

fn binding_execution(
    spec: &RuntimeEnvironmentSpec,
    home: &HarnessHomePolicy,
) -> Result<RuntimeExecution, Failure> {
    let (transport, remote_resources_directory) = match spec {
        RuntimeEnvironmentSpec::Local => (RuntimeTransport::Local, None),
        RuntimeEnvironmentSpec::Ssh {
            binary,
            destination,
            port,
            remote_resources_directory,
            ..
        } => (
            RuntimeTransport::Ssh {
                binary: binary.clone(),
                destination: destination.clone(),
                port: *port,
            },
            remote_resources_directory.clone(),
        ),
        _ => {
            return Err(unsupported_legacy_binding());
        }
    };
    Ok(RuntimeExecution {
        transport,
        home: configured_home(spec, home)?,
        remote_resources_directory,
    })
}

pub(crate) fn validate_runtime_catalog(
    runtimes: &[AgentRuntime],
    harnesses: &[AgentHarness],
) -> Result<(), Failure> {
    let mut ids = BTreeSet::new();
    for runtime in runtimes {
        if runtime.built_in && !runtime.enabled {
            return Err(Failure::invalid("内建本机运行环境不能停用"));
        }
        if runtime.id.is_empty()
            || runtime.name.trim().is_empty()
            || runtime.built_in != (runtime.id == LOCAL_RUNTIME_ID)
            || matches!(runtime.spec, RuntimeEnvironmentSpec::Local) != runtime.built_in
            || matches!(runtime.spec, RuntimeEnvironmentSpec::CohubRuntime { .. })
            || !ids.insert(runtime.id.as_str())
        {
            return Err(Failure::invalid("运行环境目录的 ID、名称或类型无效"));
        }
        validate_environment(runtime)?;
    }
    ids.clear();
    for harness in harnesses {
        if !ids.insert(harness.id.as_str()) || harness.settings.contains_key(EXECUTION_SETTING) {
            return Err(Failure::invalid("代理列表含有重复实例或旧执行设置"));
        }
        if let HarnessRuntimeBinding::Bound { runtime_id, home } = &harness.runtime_binding {
            configured_home(binding_environment(runtimes, runtime_id)?, home)?;
        }
    }
    Ok(())
}

pub(crate) fn resolved_binding<'a>(
    runtimes: &'a [AgentRuntime],
    harness: &'a AgentHarness,
) -> Result<(&'a RuntimeEnvironmentSpec, &'a HarnessHomePolicy), Failure> {
    let HarnessRuntimeBinding::Bound { runtime_id, home } = &harness.runtime_binding else {
        return Err(Failure::invalid(
            "旧执行配置无效，请修复代理的运行环境和 HOME 设置",
        ));
    };
    Ok((binding_environment(runtimes, runtime_id)?, home))
}

pub(crate) fn resolve_binding(
    runtimes: &[AgentRuntime],
    harness: &AgentHarness,
) -> Result<(RuntimeEnvironmentSpec, RuntimeHome), Failure> {
    let (spec, home) = resolved_binding(runtimes, harness)?;
    Ok((spec.clone(), configured_home(spec, home)?))
}

pub(crate) fn project_instance(
    runtimes: &[AgentRuntime],
    harness: &AgentHarness,
) -> Result<RuntimeInstance, Failure> {
    let mut instance = harness.legacy_settings_view();
    let raw = match &harness.runtime_binding {
        HarnessRuntimeBinding::LegacyUnresolved { .. } => {
            r#"{"transport":"legacyUnresolved"}"#.into()
        }
        HarnessRuntimeBinding::Bound { runtime_id, home } => {
            let spec = binding_environment(runtimes, runtime_id)?;
            match spec {
                RuntimeEnvironmentSpec::Local if matches!(home, HarnessHomePolicy::Inherit) => {
                    return Ok(instance);
                }
                RuntimeEnvironmentSpec::CloudflareSandbox { .. } => {
                    r#"{"transport":"cloudflareSandbox"}"#.into()
                }
                RuntimeEnvironmentSpec::ClaudeCage { .. }
                | RuntimeEnvironmentSpec::ClaudeCageLocal { .. } => {
                    r#"{"transport":"claudeCage"}"#.into()
                }
                _ => serde_json::to_string(&binding_execution(spec, home)?)?,
            }
        }
    };
    instance.settings.insert(EXECUTION_SETTING.into(), raw);
    Ok(instance)
}

pub(crate) fn unsupported_legacy_binding() -> Failure {
    Failure::new(FailureClass::Unsupported, "请升级客户端以编辑此运行环境")
}

pub(crate) fn legacy_binding_execution(
    runtimes: &[AgentRuntime],
    harness: &AgentHarness,
) -> Result<RuntimeExecution, Failure> {
    if matches!(
        harness.runtime_binding,
        HarnessRuntimeBinding::LegacyUnresolved { .. }
    ) {
        return Err(unsupported_legacy_binding());
    }
    let (spec, home) = resolved_binding(runtimes, harness)?;
    binding_execution(spec, home)
}

pub(crate) fn legacy_execution(
    runtimes: &[AgentRuntime],
    harness: &AgentHarness,
) -> Result<RuntimeExecution, Failure> {
    let execution = legacy_binding_execution(runtimes, harness)?;
    if !harness.type_id.uses_acp_client()
        && matches!(execution.transport, RuntimeTransport::Ssh { .. })
        && execution.remote_resources_directory.is_none()
    {
        return Err(Failure::invalid("请为代理的运行环境指定远端辅助资源目录"));
    }
    Ok(execution)
}

pub(crate) fn driver_environment_settings(
    settings: &velune_application_api::runtime_catalog::RuntimeEnvironmentSettings,
) -> velune_agent_runtime::execution::RuntimeEnvironmentSettings {
    use velune_agent_runtime::execution::{
        RuntimeComputeProfile, RuntimeEnvironmentSettings, RuntimeProxySettings,
    };

    RuntimeEnvironmentSettings {
        proxy: settings.proxy.as_ref().map(|proxy| RuntimeProxySettings {
            http_proxy: proxy.http_proxy.clone(),
            https_proxy: proxy.https_proxy.clone(),
            all_proxy: proxy.all_proxy.clone(),
            no_proxy: proxy.no_proxy.clone(),
        }),
        timezone: settings.timezone.clone(),
        locale: settings.locale.clone(),
        compute_profile: settings
            .compute_profile
            .as_ref()
            .map(|profile| RuntimeComputeProfile {
                instance_type: profile.instance_type.clone(),
                cpu_cores: profile.cpu_cores,
                memory_mib: profile.memory_mib,
                disk_gib: profile.disk_gib,
            }),
    }
}

#[cfg(test)]
mod tests;

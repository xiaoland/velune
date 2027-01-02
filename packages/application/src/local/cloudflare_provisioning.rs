use super::{
    CoreRuntime, Path, PathBuf, RuntimeError,
    runtime_environment_auth::validate_bearer,
    runtime_execution::{project_compute_profile, project_health, project_lifecycle_state},
};
use std::{env, ffi::OsString, time::Duration};
use velune_agent_runtime::{execution as driver, probe::ProbeBudget};
use velune_application_api::{
    self as api, AgentRuntime, AgentRuntimeCredential, Failure, FailureClass, Response,
    RuntimeEnvironmentSpec,
};

const TEMPLATE_ENV: &str = "VELUNE_CLOUDFLARE_SANDBOX_TEMPLATE_DIR";
const WORKSPACE_TEMPLATE: &str = "services/cloudflare-sandbox";
const TEMPLATE_MANIFEST: &str = "wrangler.jsonc";
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const INSPECTION_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) type DeployCloudflare = fn(
    &driver::CloudflareDeployRequest,
    &ProbeBudget,
) -> driver::Result<driver::CloudflareDeployOutcome>;

pub(crate) enum CloudflareWork {
    Probe {
        runtime_id: String,
        target: driver::ExecutionTarget,
        resources: Option<String>,
    },
    Inspect,
    List {
        endpoint_url: String,
        bearer: Option<String>,
    },
    Deploy {
        request: driver::CloudflareDeployRequest,
        runtime_name: String,
        runtime_id: Option<String>,
    },
}

pub(crate) enum CloudflareOutcome {
    Read(Box<Response>),
    Deployed {
        outcome: driver::CloudflareDeployOutcome,
        runtime_name: String,
        runtime_id: Option<String>,
    },
}

impl CloudflareWork {
    pub(crate) fn run(
        self,
        budget: &ProbeBudget,
        deploy: DeployCloudflare,
    ) -> Result<CloudflareOutcome, Failure> {
        let response = match self {
            Self::Probe {
                runtime_id,
                target,
                resources,
            } => {
                let health = target.probe_environment(resources.as_deref().map(Path::new), budget);
                Response::ProbeAgentRuntimeDraft(api::RuntimeProbeReport {
                    runtime_id,
                    health: project_health(health),
                    has_auth_token: target.has_auth_token(),
                })
            }
            Self::Inspect => {
                let environment =
                    driver::inspect_cloudflare_deploy_environment(&template_directory(), budget);
                Response::CloudflareDeployEnvironment(api::CloudflareDeployEnvironment {
                    wrangler_available: environment.wrangler_available,
                    wrangler_version: environment.wrangler_version,
                    authenticated: environment.authenticated,
                    account_name: environment.account_name,
                    account_id: environment.account_id,
                    docker_available: environment.docker_available,
                    docker_version: environment.docker_version,
                    template_available: environment.template_available,
                    detail: environment.detail,
                })
            }
            Self::List {
                endpoint_url,
                bearer,
            } => {
                let items = driver::CloudflareSandboxTarget::list_sandboxes(
                    &endpoint_url,
                    bearer.as_deref(),
                    budget,
                )
                .map_err(driver_failure)?;
                Response::CloudflareSandboxes(
                    items
                        .into_iter()
                        .map(|item| api::CloudflareSandboxListItem {
                            id: item.id,
                            state: project_lifecycle_state(item.state),
                            updated_at_unix_ms: item.updated_at_unix_ms,
                            compute_profile: item.compute_profile.map(project_compute_profile),
                            backend: item.backend,
                        })
                        .collect(),
                )
            }
            Self::Deploy {
                mut request,
                runtime_name,
                runtime_id,
            } => {
                request.template_dir = template_directory();
                if !request.template_dir.join(TEMPLATE_MANIFEST).is_file() {
                    return Err(failure(
                        FailureClass::Unavailable,
                        "template",
                        "找不到 Cloudflare Worker 模板",
                    ));
                }
                let outcome = deploy(&request, budget).map_err(driver_failure)?;
                return Ok(CloudflareOutcome::Deployed {
                    outcome,
                    runtime_name,
                    runtime_id,
                });
            }
        };
        Ok(CloudflareOutcome::Read(Box::new(response)))
    }
}

impl CoreRuntime {
    pub(crate) fn prepare_cloudflare_probe(
        &self,
        runtime: AgentRuntime,
        auth_token: Option<&AgentRuntimeCredential>,
    ) -> Result<CloudflareWork, RuntimeError> {
        self.validate_runtime_draft(&runtime)?;
        let (target, resources) = super::runtime_execution::environment_target(runtime.spec);
        let transient = transient_bearer(auth_token)?;
        let target = match target {
            driver::ExecutionTarget::CloudflareSandbox(target) => {
                let bearer = match transient {
                    Some(bearer) => Some(bearer.to_owned()),
                    None => {
                        let endpoint = collection_url(&target.endpoint_url)?;
                        self.saved_cloudflare_bearer(
                            &runtime.id,
                            &endpoint,
                            Some(&target.sandbox_id),
                        )?
                    }
                };
                driver::ExecutionTarget::CloudflareSandbox(target.with_auth_token(bearer))
            }
            _ if transient.is_some() => {
                return Err(RuntimeError::invalid("此运行环境不使用 Bearer 凭据"));
            }
            target => target,
        };
        Ok(CloudflareWork::Probe {
            runtime_id: runtime.id,
            target,
            resources,
        })
    }

    pub(crate) fn prepare_cloudflare_list(
        &self,
        endpoint_url: String,
        auth_token: Option<&AgentRuntimeCredential>,
        runtime_id: Option<&str>,
    ) -> Result<CloudflareWork, RuntimeError> {
        let endpoint = collection_url(&endpoint_url)?;
        let bearer = match (transient_bearer(auth_token)?, runtime_id) {
            (Some(bearer), _) => Some(bearer.to_owned()),
            (None, Some(id)) => self.saved_cloudflare_bearer(id, &endpoint, None)?,
            (None, None) => None,
        };
        Ok(CloudflareWork::List {
            endpoint_url,
            bearer,
        })
    }

    fn saved_cloudflare_bearer(
        &self,
        id: &str,
        endpoint: &url::Url,
        sandbox: Option<&str>,
    ) -> Result<Option<String>, RuntimeError> {
        let Some(saved) = self.agent_runtimes.iter().find(|runtime| runtime.id == id) else {
            return Ok(None);
        };
        let RuntimeEnvironmentSpec::CloudflareSandbox {
            endpoint_url,
            sandbox_id,
            ..
        } = &saved.spec
        else {
            return Ok(None);
        };
        if sandbox.is_some_and(|requested| requested != sandbox_id)
            || collection_url(endpoint_url).as_ref().ok() != Some(endpoint)
        {
            return Ok(None);
        }
        self.load_environment_bearer(saved)
    }

    pub(crate) fn prepare_cloudflare_deploy(
        &self,
        request: api::CloudflareDeployRequest,
    ) -> Result<CloudflareWork, RuntimeError> {
        if let Some(id) = &request.runtime_id {
            if id.is_empty()
                || id.len() > 128
                || id.chars().any(|ch| ch.is_whitespace() || ch.is_control())
            {
                return Err(RuntimeError::invalid("运行环境 ID 无效"));
            }
            self.check_cloudflare_runtime_id(id)?;
        }
        let runtime_name = request
            .runtime_name
            .unwrap_or_else(|| request.worker_name.clone());
        if runtime_name.trim().is_empty() || runtime_name.chars().any(char::is_control) {
            return Err(RuntimeError::invalid("运行环境名称无效"));
        }
        let driver_request = driver::CloudflareDeployRequest {
            worker_name: request.worker_name,
            sandbox_id: request.sandbox_id,
            instance_type: request.instance_type,
            template_dir: PathBuf::new(),
            staging_root: self
                .options
                .home_directory
                .join("cloudflare-deploy-staging"),
            wrangler_binary: None,
            npm_binary: None,
        };
        driver_request.validate().map_err(driver_failure)?;
        Ok(CloudflareWork::Deploy {
            request: driver_request,
            runtime_name,
            runtime_id: request.runtime_id,
        })
    }

    pub(crate) fn save_cloudflare_deployment(
        &mut self,
        outcome: driver::CloudflareDeployOutcome,
        runtime_name: String,
        runtime_id: Option<String>,
    ) -> Result<api::CloudflareDeployResult, Failure> {
        let id = match runtime_id {
            Some(id) => {
                self.check_cloudflare_runtime_id(&id).map_err(|_| {
                    failure(
                        FailureClass::Stale,
                        "cloudflare_runtime_id_taken",
                        format!(
                            "Worker 已部署至 {}，但运行环境 ID 已被占用",
                            outcome.endpoint_url
                        ),
                    )
                })?;
                id
            }
            None => {
                let base = format!("cloudflare-{}", outcome.worker_name);
                std::iter::once(base.clone())
                    .chain((2..).map(|suffix| format!("{base}-{suffix}")))
                    .find(|id| self.check_cloudflare_runtime_id(id).is_ok())
                    .expect("a finite catalog cannot exhaust generated IDs")
            }
        };
        let runtime = AgentRuntime {
            id,
            name: runtime_name,
            built_in: false,
            spec: RuntimeEnvironmentSpec::CloudflareSandbox {
                endpoint_url: outcome.endpoint_url.clone(),
                sandbox_id: outcome.sandbox_id.clone(),
                managed_home_root: Some("/workspace/.velune/homes".into()),
                remote_resources_directory: Some("/workspace/.velune/resources".into()),
            },
            environment_settings: api::RuntimeEnvironmentSettings {
                compute_profile: Some(api::RuntimeComputeProfile {
                    instance_type: Some(outcome.instance_type.clone()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            enabled: true,
        };
        self.save_agent_runtime(runtime.clone(), Some(&outcome.bearer_token))
            .map_err(|_| {
                failure(
                    FailureClass::Unavailable,
                    "cloudflare_deploy_catalog",
                    format!(
                        "Worker 已部署至 {}，但未能保存运行环境和凭据",
                        outcome.endpoint_url
                    ),
                )
            })?;
        Ok(api::CloudflareDeployResult {
            runtime,
            endpoint_url: outcome.endpoint_url,
            worker_name: outcome.worker_name,
            sandbox_id: outcome.sandbox_id,
            instance_type: outcome.instance_type,
            token_saved: true,
        })
    }

    fn check_cloudflare_runtime_id(&self, id: &str) -> Result<(), RuntimeError> {
        if id == crate::config::LOCAL_RUNTIME_ID
            || self.agent_runtimes.iter().any(|runtime| runtime.id == id)
        {
            return Err(failure(
                FailureClass::Stale,
                "cloudflare_runtime_id_taken",
                "运行环境 ID 已被占用",
            )
            .into());
        }
        if super::cohub_agents::is_derived_record_id(id) {
            return Err(super::cohub_agents::derived_record_error());
        }
        Ok(())
    }
}

fn transient_bearer(
    auth_token: Option<&AgentRuntimeCredential>,
) -> Result<Option<&str>, RuntimeError> {
    let bearer = auth_token
        .map(AgentRuntimeCredential::bearer)
        .filter(|bearer| !bearer.is_empty());
    if let Some(bearer) = bearer {
        validate_bearer(bearer)?;
    }
    Ok(bearer)
}

fn collection_url(endpoint: &str) -> Result<url::Url, Failure> {
    driver::CloudflareSandboxTarget::sandbox_collection_url(endpoint).map_err(driver_failure)
}

fn driver_failure(error: driver::Error) -> Failure {
    let class = match error.code() {
        "http_status" => FailureClass::Unavailable,
        _ => RuntimeError::execution_class(&error),
    };
    failure(class, error.code(), error.to_string())
}

pub(crate) fn failure(class: FailureClass, code: &str, message: impl Into<String>) -> Failure {
    let mut failure = Failure::new(class, message.into());
    failure.code = code.into();
    failure
}

fn template_directory() -> PathBuf {
    resolve_template_directory(
        env::var_os(TEMPLATE_ENV),
        env::current_exe().ok().as_deref(),
        env::current_dir().ok().as_deref(),
        if option_env!("VELUNE_REMOTE_APPLE_BUILD").is_some() {
            None
        } else {
            option_env!("CARGO_MANIFEST_DIR").map(Path::new)
        },
    )
}

fn resolve_template_directory(
    override_dir: Option<OsString>,
    executable: Option<&Path>,
    cwd: Option<&Path>,
    manifest: Option<&Path>,
) -> PathBuf {
    if let Some(path) = override_dir.filter(|path| !path.is_empty()) {
        return path.into();
    }
    if let Some(contents) = executable.and_then(Path::parent).and_then(Path::parent) {
        let resource = contents.join("Resources/cloudflare-sandbox");
        if resource.join(TEMPLATE_MANIFEST).is_file() {
            return resource;
        }
    }
    [executable.and_then(Path::parent), cwd, manifest]
        .into_iter()
        .flatten()
        .flat_map(Path::ancestors)
        .map(|dir| dir.join(WORKSPACE_TEMPLATE))
        .find(|dir| dir.join(TEMPLATE_MANIFEST).is_file())
        .unwrap_or_else(|| PathBuf::from(WORKSPACE_TEMPLATE))
}

#[cfg(test)]
#[test]
fn cloudflare_template_prefers_bundle_then_workspace_ancestors() {
    let root = velune_test_support::TempRoot::new("cloudflare-template-resolution");
    let executable = root.join("checkout/tmp/VeluneDev.app/Contents/MacOS/VeluneDev");
    let bundle = root.join("checkout/tmp/VeluneDev.app/Contents/Resources/cloudflare-sandbox");
    let workspace = root.join("checkout").join(WORKSPACE_TEMPLATE);
    let cwd = root.dir("other/launch");
    let fallback = root.join("fallback").join(WORKSPACE_TEMPLATE);
    let manifest = root.dir("fallback/packages/application");
    root.touch(fallback.join(TEMPLATE_MANIFEST));

    let resolve =
        || resolve_template_directory(None, Some(&executable), Some(&cwd), Some(&manifest));
    assert_eq!(resolve(), fallback);
    root.touch(workspace.join(TEMPLATE_MANIFEST));
    assert_eq!(resolve(), workspace);
    root.touch(bundle.join(TEMPLATE_MANIFEST));
    assert_eq!(resolve(), bundle);
    assert_eq!(
        resolve_template_directory(Some(OsString::new()), Some(&executable), None, None),
        bundle
    );
}

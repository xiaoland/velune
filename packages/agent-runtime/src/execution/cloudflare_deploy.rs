use super::{
    CloudflareSandboxTarget, Error, Result,
    cloudflare::{check_budget, valid_sandbox_id},
};
use crate::{native::rpc::process_output_status_tail, probe::ProbeBudget};
use reqwest::Url;
use serde_json::{Value, json};
use std::{
    fmt,
    fs::{self, DirBuilder, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

const CLI_OUTPUT_LIMIT: usize = 256 * 1024;
const DIAGNOSTIC_LIMIT: usize = 4 * 1024;
const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
const PREFLIGHT_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const WRANGLER: &str = if cfg!(windows) {
    "wrangler.cmd"
} else {
    "wrangler"
};
const NPM: &str = if cfg!(windows) { "npm.cmd" } else { "npm" };

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudflareDeployEnvironment {
    pub wrangler_available: bool,
    pub wrangler_version: Option<String>,
    pub authenticated: bool,
    pub account_name: Option<String>,
    pub account_id: Option<String>,
    pub docker_available: bool,
    pub docker_version: Option<String>,
    pub template_available: bool,
    pub detail: Option<String>,
}

pub fn inspect_cloudflare_deploy_environment(
    template_dir: &Path,
    budget: &ProbeBudget,
) -> CloudflareDeployEnvironment {
    inspect(
        template_dir,
        Path::new(WRANGLER),
        Path::new("docker"),
        budget,
    )
}

fn inspect(
    template_dir: &Path,
    wrangler: &Path,
    docker: &Path,
    budget: &ProbeBudget,
) -> CloudflareDeployEnvironment {
    let wrangler_output = preflight(wrangler, &["--version"], budget);
    let docker_output = preflight(docker, &["info", "--format", "{{.ServerVersion}}"], budget);
    let mut result = CloudflareDeployEnvironment {
        wrangler_available: wrangler_output.is_some(),
        wrangler_version: wrangler_output.as_deref().and_then(version_number),
        docker_available: docker_output.is_some(),
        docker_version: docker_output.as_deref().and_then(version_number),
        template_available: template_available(template_dir),
        ..Default::default()
    };
    if result.wrangler_available
        && let Some(identity) = preflight(wrangler, &["whoami"], budget)
    {
        let accounts: Vec<_> = identity.lines().filter_map(account_row).collect();
        result.authenticated = !accounts.is_empty()
            || identity
                .lines()
                .any(|line| line.contains("You are logged in with "));
        if let [(name, id)] = accounts.as_slice() {
            result.account_name = Some((*name).to_owned());
            result.account_id = Some((*id).to_owned());
        }
    }
    let mut detail = Vec::new();
    if budget.finished() {
        detail.push("Wrangler 部署检查已取消或超时");
    }
    if !result.wrangler_available {
        detail.push("无法运行 Wrangler");
    } else if !result.authenticated {
        detail.push("无法确认 Wrangler 登录状态");
    }
    if !result.docker_available {
        detail.push("Docker 服务不可用");
    }
    if !result.template_available {
        detail.push("Cloudflare Worker 模板不完整");
    }
    result.detail = (!detail.is_empty()).then(|| detail.join("；"));
    result
}

fn preflight(program: &Path, args: &[&str], budget: &ProbeBudget) -> Option<String> {
    run(
        program,
        args,
        None,
        None,
        &budget.limited_to(PREFLIGHT_COMMAND_TIMEOUT),
        "预检",
        None,
    )
    .ok()
}

fn version_number(output: &str) -> Option<String> {
    output.split_whitespace().find_map(|word| {
        semver::Version::parse(word.trim_start_matches('v'))
            .ok()
            .map(|version| version.to_string())
    })
}

fn account_row(line: &str) -> Option<(&str, &str)> {
    let line = line.trim().trim_matches(['│', '|']);
    let (name, id) = line.split_once(['│', '|'])?;
    let (name, id) = (name.trim(), id.trim());
    (!name.is_empty() && id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some((name, id))
}

#[derive(Debug, Clone)]
pub struct CloudflareDeployRequest {
    pub worker_name: String,
    pub sandbox_id: String,
    pub instance_type: String,
    pub template_dir: PathBuf,
    pub staging_root: PathBuf,
    pub wrangler_binary: Option<PathBuf>,
    pub npm_binary: Option<PathBuf>,
}

#[derive(Clone)]
pub struct CloudflareDeployOutcome {
    pub endpoint_url: String,
    pub worker_name: String,
    pub sandbox_id: String,
    pub instance_type: String,
    pub bearer_token: String,
}

impl fmt::Debug for CloudflareDeployOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudflareDeployOutcome")
            .field("endpoint_url", &self.endpoint_url)
            .field("worker_name", &self.worker_name)
            .field("sandbox_id", &self.sandbox_id)
            .field("instance_type", &self.instance_type)
            .finish_non_exhaustive()
    }
}

pub fn deploy_cloudflare_sandbox(
    request: &CloudflareDeployRequest,
    budget: &ProbeBudget,
) -> Result<CloudflareDeployOutcome> {
    deploy(request, budget, |url| url)
}

fn deploy(
    request: &CloudflareDeployRequest,
    budget: &ProbeBudget,
    verification_endpoint: impl FnOnce(Url) -> Url,
) -> Result<CloudflareDeployOutcome> {
    request.validate()?;
    check_budget(budget)?;
    let staging = stage(request, budget)?;
    let project = staging.0.join("project");
    update_configuration(&project.join("wrangler.jsonc"), request)?;
    let wrangler = request
        .wrangler_binary
        .as_deref()
        .unwrap_or(Path::new(WRANGLER));
    let npm = request.npm_binary.as_deref().unwrap_or(Path::new(NPM));
    run(
        npm,
        &["ci", "--no-audit", "--no-fund"],
        Some(&project),
        None,
        budget,
        "npm ci",
        Some((request, None)),
    )?;

    let mut secret = [0; 32];
    getrandom::fill(&mut secret)
        .map_err(|_| failure("random", "无法生成 Cloudflare Sandbox 凭据"))?;
    let token = super::hex(&secret);
    let output = deploy_version(wrangler, &project, &token, budget, request)?;
    let endpoint = deployed_endpoint(&output, &request.worker_name)?;
    let endpoint_url = endpoint.to_string();
    CloudflareSandboxTarget::new(
        verification_endpoint(endpoint).into(),
        request.sandbox_id.clone(),
    )
    .with_auth_token(Some(token.clone()))
    .status(budget)
    .map_err(|error| {
        failure(
            error.code(),
            format!(
                "Worker {} 已部署，但状态验证失败：{}",
                request.worker_name,
                clean_diagnostic(&error.to_string(), Some(&token))
            ),
        )
    })?;
    Ok(CloudflareDeployOutcome {
        endpoint_url,
        worker_name: request.worker_name.clone(),
        sandbox_id: request.sandbox_id.clone(),
        instance_type: request.instance_type.clone(),
        bearer_token: token,
    })
}

#[cfg(unix)]
fn deploy_version(
    wrangler: &Path,
    project: &Path,
    token: &str,
    budget: &ProbeBudget,
    request: &CloudflareDeployRequest,
) -> Result<String> {
    run(
        wrangler,
        &["deploy", "--secrets-file", "/dev/stdin"],
        Some(project),
        Some(
            json!({"VELUNE_SANDBOX_TOKEN": token})
                .to_string()
                .into_bytes(),
        ),
        budget,
        "wrangler deploy",
        Some((request, Some(token))),
    )
}

#[cfg(windows)]
fn deploy_version(
    wrangler: &Path,
    project: &Path,
    token: &str,
    budget: &ProbeBudget,
    request: &CloudflareDeployRequest,
) -> Result<String> {
    const SECRET_PATH: &str = "../worker-secrets.json";
    let path = project.join(SECRET_PATH);
    let error = || failure("staging", "无法准备 Worker 部署密钥");
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(|_| error())?;
    velune_telemetry::protect_private_path(&path, false).map_err(|_| error())?;
    serde_json::to_writer(file, &json!({"VELUNE_SANDBOX_TOKEN": token})).map_err(|_| error())?;
    let output = run(
        wrangler,
        &["deploy", "--secrets-file", SECRET_PATH],
        Some(project),
        None,
        budget,
        "wrangler deploy",
        Some((request, Some(token))),
    )?;
    fs::remove_file(path).map_err(|_| failure("staging", "无法清理部署密钥文件"))?;
    Ok(output)
}

impl CloudflareDeployRequest {
    pub fn validate(&self) -> Result<()> {
        let worker = self.worker_name.as_bytes();
        let label_byte = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
        if worker.is_empty()
            || worker.len() > 63
            || !label_byte(worker[0])
            || !worker.iter().all(|&byte| label_byte(byte) || byte == b'-')
        {
            return Err(failure("invalid_input", "Cloudflare Worker 名称无效"));
        }
        if !valid_sandbox_id(&self.sandbox_id) {
            return Err(failure("invalid_input", "Cloudflare Sandbox 实例标识无效"));
        }
        if !matches!(self.instance_type.as_str(), "lite" | "basic" | "standard-1") {
            return Err(failure("invalid_input", "Cloudflare 容器实例规格无效"));
        }
        Ok(())
    }
}

struct StagingDirectory(PathBuf);

impl Drop for StagingDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn template_available(path: &Path) -> bool {
    path.join("wrangler.jsonc").is_file() && path.join("src/index.ts").is_file()
}

fn stage(request: &CloudflareDeployRequest, budget: &ProbeBudget) -> Result<StagingDirectory> {
    let error = || failure("staging", "无法准备 Cloudflare Worker 部署目录");
    if !template_available(&request.template_dir) {
        return Err(failure("template", "Cloudflare Worker 模板不完整"));
    }
    let template = request.template_dir.canonicalize().map_err(|_| error())?;
    fs::create_dir_all(&request.staging_root).map_err(|_| error())?;
    let root = request.staging_root.canonicalize().map_err(|_| error())?;
    if root.starts_with(&template) {
        return Err(error());
    }
    let staged = root.join(&request.worker_name);
    let mut directory = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    directory.create(&staged).map_err(|_| error())?;
    let staging = StagingDirectory(staged);
    let project = staging.0.join("project");
    fs::create_dir(&project).map_err(|_| error())?;
    copy_template(&template, &project, budget)?;
    Ok(staging)
}

fn copy_template(source: &Path, dest: &Path, budget: &ProbeBudget) -> Result<()> {
    let error = |_| failure("staging", "无法复制 Cloudflare Worker 模板");
    for entry in fs::read_dir(source).map_err(error)? {
        check_budget(budget)?;
        let entry = entry.map_err(error)?;
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        if matches!(
            name_text.as_ref(),
            ".wrangler" | "node_modules" | ".git" | "worker-configuration.d.ts"
        ) || name_text.starts_with(".dev.vars")
            || name_text.starts_with(".env")
        {
            continue;
        }
        let target = dest.join(&name);
        let ty = entry.file_type().map_err(error)?;
        if ty.is_dir() {
            fs::create_dir(&target).map_err(error)?;
            copy_template(&entry.path(), &target, budget)?;
        } else if ty.is_file() {
            let mut file = File::open(entry.path()).map_err(error)?;
            let mut copy = File::create(&target).map_err(error)?;
            let mut buffer = [0u8; 64 * 1024];
            loop {
                check_budget(budget)?;
                let read = file.read(&mut buffer).map_err(error)?;
                if read == 0 {
                    break;
                }
                copy.write_all(&buffer[..read]).map_err(error)?;
            }
        } else {
            return Err(failure("template", "Cloudflare Worker 模板包含非普通文件"));
        }
    }
    Ok(())
}

fn update_configuration(config: &Path, request: &CloudflareDeployRequest) -> Result<()> {
    let error = || failure("template", "Wrangler 模板配置无效");
    let mut text = String::new();
    File::open(config)
        .map_err(|_| error())?
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_| error())?;
    if text.len() as u64 > MAX_CONFIG_BYTES {
        return Err(error());
    }
    let mut config_value: Value =
        jsonc_parser::parse_to_serde_value(&text, &Default::default()).map_err(|_| error())?;
    let first_container = config_value
        .pointer_mut("/containers/0")
        .and_then(Value::as_object_mut)
        .ok_or_else(error)?;
    first_container.insert("instance_type".into(), json!(request.instance_type));
    config_value
        .as_object_mut()
        .ok_or_else(error)?
        .insert("name".into(), json!(request.worker_name));
    let mut encoded = serde_json::to_vec_pretty(&config_value).map_err(|_| error())?;
    encoded.push(b'\n');
    fs::write(config, encoded).map_err(|_| failure("staging", "无法写入 Wrangler 部署配置"))
}

fn deployed_endpoint(output: &str, worker_name: &str) -> Result<Url> {
    output
        .lines()
        .find_map(|line| {
            let url = Url::parse(line.trim()).ok()?;
            let host = url.host_str()?;
            let prefix = host.strip_suffix(".workers.dev")?;
            let (worker, account) = prefix.split_once('.')?;
            (url.scheme() == "https"
                && worker == worker_name
                && !account.is_empty()
                && !account.contains('.')
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && url.path() == "/"
                && url.query().is_none()
                && url.fragment().is_none())
            .then_some(url)
        })
        .ok_or_else(|| {
            failure(
                "deploy_endpoint",
                "Wrangler 未返回所请求 Worker 的 workers.dev 地址",
            )
        })
}

fn run(
    program: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    stdin: Option<Vec<u8>>,
    budget: &ProbeBudget,
    step: &str,
    deployment: Option<(&CloudflareDeployRequest, Option<&str>)>,
) -> Result<String> {
    let deploy = args.first() == Some(&"deploy");
    let token = deployment.and_then(|(_, token)| token);
    let invoke = || {
        let mut command = velune_process::command(program);
        command.args(args).env_remove("VELUNE_SANDBOX_TOKEN").envs([
            ("CI", "true"),
            ("NO_COLOR", "1"),
            ("FORCE_COLOR", "0"),
            ("WRANGLER_LOG_SANITIZE", "true"),
            ("WRANGLER_SEND_METRICS", "false"),
        ]);
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        process_output_status_tail(command, stdin.clone(), CLI_OUTPUT_LIMIT, budget).map_err(
            |error| {
                let detail = clean_diagnostic(&error.to_string(), token);
                let context = deployment
                    .map(|(request, _)| {
                        format!(
                            "（Worker：{}，实例规格：{}）",
                            request.worker_name, request.instance_type
                        )
                    })
                    .unwrap_or_default();
                failure(error.code(), format!("{step} 未完成{context}：{detail}"))
            },
        )
    };
    let mut output = invoke()?;
    if deploy && !output.status.success() && registry_manifest_eof(&output.stderr) {
        output = invoke()?;
    }
    if !output.status.success() {
        let Some((request, _)) = deployment else {
            return Err(failure("process_exit", format!("{step} 执行失败")));
        };
        let stderr = clean_diagnostic(&String::from_utf8_lossy(&output.stderr), token);
        let stdout = clean_diagnostic(&String::from_utf8_lossy(&output.stdout), token);
        let stderr_limit = DIAGNOSTIC_LIMIT - stdout.trim().len().min(DIAGNOSTIC_LIMIT / 2);
        let stderr = diagnostic_tail("stderr", &stderr, output.stderr.len(), stderr_limit);
        let stdout = diagnostic_tail(
            "stdout",
            &stdout,
            output.stdout.len(),
            DIAGNOSTIC_LIMIT - stderr.len().min(stderr_limit),
        );
        let excerpt = [stderr, stdout]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let status = output.status;
        tracing::warn!(
            target: "velune_agent_runtime", event = "cloudflare_deploy_step_failed",
            step, worker_name = %request.worker_name, instance_type = %request.instance_type,
            exit_code = status.code(), exit_status = %status, diagnostic = %excerpt,
        );
        let mut detail = format!(
            "{step} 执行失败（Worker：{}，实例规格：{}，{status}）",
            request.worker_name, request.instance_type,
        );
        if !excerpt.is_empty() {
            detail.push('\n');
            detail.push_str(&excerpt);
        }
        return Err(failure("process_exit", detail));
    }
    check_budget(budget)?;
    Ok(clean_diagnostic(
        &String::from_utf8_lossy(&output.stdout),
        token,
    ))
}

fn clean_diagnostic(text: &str, token: Option<&str>) -> String {
    static ANSI: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b[\]PX^_][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[ -/]*[@-Z\\-_]",
        )
        .expect("valid ANSI escape pattern")
    });
    let text: String = ANSI
        .replace_all(text, "")
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    match token {
        Some(token) => text.replace(token, "[REDACTED]"),
        None => text,
    }
}

fn diagnostic_tail(stream: &str, text: &str, captured: usize, limit: usize) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let start = text.ceil_char_boundary(text.len().saturating_sub(limit));
    let header = if start > 0 || captured > CLI_OUTPUT_LIMIT {
        format!("{stream}（尾部）：")
    } else {
        format!("{stream}：")
    };
    format!("{header}\n{}", &text[start..])
}

fn registry_manifest_eof(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr).lines().any(|line| {
        line.trim_start()
            .strip_prefix("Put \"https://registry.cloudflare.com/v2/")
            .and_then(|request| request.split_once("\": "))
            .is_some_and(|(path, error)| path.contains("/manifests/") && error == "EOF")
    })
}

fn failure(code: &'static str, detail: impl Into<String>) -> Error {
    Error::Execution {
        code,
        detail: detail.into(),
    }
}

#[cfg(all(test, unix))]
#[path = "cloudflare_deploy_tests.rs"]
mod tests;

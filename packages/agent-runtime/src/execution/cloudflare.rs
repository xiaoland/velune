use super::bootstrap::{FILENAME, PROGRAM, RemoteCommand, prepare_bootstrap};
use super::detached::{DetachedIdentity, DetachedSessionStatus};
use super::{
    Error, PreparedCommand, Result, RuntimeComputeProfile, RuntimeEnvironmentSettings,
    RuntimeLifecycleAction, RuntimeLifecycleState,
};
use crate::{native::rpc::CONTROL_TIMEOUT, probe::ProbeBudget};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Client, Method, Url,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fmt,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    path::PathBuf,
    process::Command,
    sync::{Arc, LazyLock, mpsc},
    time::Duration,
};

const MAX_EXEC_BODY: usize = 64 * 1024 * 1024;
const MAX_CONTROL_BODY: usize = 64 * 1024;
const CANCEL_POLL: Duration = Duration::from_millis(20);

#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudflareSandboxTarget {
    pub endpoint_url: String,
    pub sandbox_id: String,
    #[serde(skip)]
    bearer_token: Option<String>,
    #[serde(skip)]
    bearer_source: Option<BearerSource>,
}

#[derive(Clone)]
struct BearerSource {
    scope: PathBuf,
    read: Arc<dyn Fn() -> Result<Option<String>> + Send + Sync>,
}

impl PartialEq for BearerSource {
    fn eq(&self, other: &Self) -> bool {
        self.scope == other.scope
    }
}

impl Eq for BearerSource {}

impl std::hash::Hash for BearerSource {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::hash::Hash::hash(&self.scope, state);
    }
}

impl fmt::Debug for CloudflareSandboxTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudflareSandboxTarget")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CloudflareSandboxStatus {
    pub state: RuntimeLifecycleState,
    pub compute_profile: Option<RuntimeComputeProfile>,
    pub bootstrap_ready: Option<bool>,
    pub resources_ready: Option<bool>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub capabilities: Option<CloudflareSandboxRemoteCapabilities>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CloudflareSandboxRemoteCapabilities {
    pub interactive_stdio: bool,
    pub detached_sessions: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CloudflareSandboxListItem {
    pub id: String,
    pub state: RuntimeLifecycleState,
    pub updated_at_unix_ms: Option<u64>,
    pub compute_profile: Option<RuntimeComputeProfile>,
    pub backend: Option<String>,
}

impl CloudflareSandboxTarget {
    pub fn new(endpoint_url: String, sandbox_id: String) -> Self {
        Self {
            endpoint_url,
            sandbox_id,
            bearer_token: None,
            bearer_source: None,
        }
    }

    pub(super) fn has_auth_token(&self) -> bool {
        self.bearer_token.is_some() || self.bearer_source.is_some()
    }

    pub fn with_auth_token(mut self, token: Option<String>) -> Self {
        self.bearer_token = token;
        self.bearer_source = None;
        self
    }

    /// Captures a credential scope without reading it. Target comparisons and
    /// validation are pure. Network requests resolve the current credential.
    pub fn with_bearer_source(
        mut self,
        scope: PathBuf,
        read: impl Fn() -> Result<Option<String>> + Send + Sync + 'static,
    ) -> Self {
        self.bearer_token = None;
        self.bearer_source = Some(BearerSource {
            scope,
            read: Arc::new(read),
        });
        self
    }

    pub(super) fn validate(&self) -> Result<()> {
        self.url("status")?;
        auth_header(self.bearer_token.as_deref())?;
        Ok(())
    }

    pub(super) fn identity_endpoint(&self) -> String {
        match self.url("status") {
            Ok(url) => url.into(),
            Err(_) => self.endpoint_url.clone(),
        }
    }

    pub fn status(&self, budget: &ProbeBudget) -> Result<CloudflareSandboxStatus> {
        let reply = self.send(Method::GET, "status", None, Some(MAX_CONTROL_BODY), budget)?;
        serde_json::from_slice(&reply).map_err(|_| invalid_reply())
    }

    pub fn sandbox_collection_url(endpoint_url: &str) -> Result<Url> {
        endpoint(endpoint_url)
    }

    pub fn list_sandboxes(
        endpoint_url: &str,
        bearer_token: Option<&str>,
        budget: &ProbeBudget,
    ) -> Result<Vec<CloudflareSandboxListItem>> {
        #[derive(Deserialize)]
        struct Reply {
            sandboxes: Vec<CloudflareSandboxListItem>,
        }
        let bytes = send(
            Method::GET,
            Self::sandbox_collection_url(endpoint_url)?,
            auth_header(bearer_token)?,
            None,
            Some(MAX_CONTROL_BODY),
            &budget.limited_to(CONTROL_TIMEOUT),
        )?;
        let reply: Reply = serde_json::from_slice(&bytes).map_err(|_| invalid_reply())?;
        Ok(reply.sandboxes)
    }

    pub(super) fn detached_control(
        &self,
        operation: &str,
        identity: DetachedIdentity<'_>,
        budget: &ProbeBudget,
    ) -> Result<DetachedSessionStatus> {
        let bytes = self.send(
            Method::POST,
            operation,
            Some(json_body(&identity, MAX_CONTROL_BODY)?),
            Some(MAX_CONTROL_BODY),
            budget,
        )?;
        serde_json::from_slice(&bytes).map_err(|_| invalid_reply())
    }

    pub fn configure(
        &self,
        settings: &RuntimeEnvironmentSettings,
        budget: &ProbeBudget,
    ) -> Result<()> {
        settings.validate()?;
        self.send(
            Method::POST,
            "configure",
            Some(json_body(settings, MAX_CONTROL_BODY)?),
            None,
            budget,
        )?;
        Ok(())
    }

    pub fn lifecycle(
        &self,
        action: RuntimeLifecycleAction,
        budget: &ProbeBudget,
    ) -> Result<CloudflareSandboxStatus> {
        let operation = match action {
            RuntimeLifecycleAction::Start => "start",
            RuntimeLifecycleAction::Stop => "stop",
            RuntimeLifecycleAction::Restart => "restart",
        };
        self.send(Method::POST, operation, None, None, budget)?;
        self.refresh_after_mutation(budget)
    }

    fn refresh_after_mutation(&self, budget: &ProbeBudget) -> Result<CloudflareSandboxStatus> {
        self.status(budget).map_err(|_| {
            failure(
                "accepted_status_unavailable",
                "Cloudflare Sandbox 已接受操作，但无法刷新运行状态",
            )
        })
    }

    pub(super) fn request(&self, request: &Value, budget: &ProbeBudget) -> Result<Vec<u8>> {
        self.request_with_input(request, &[], budget)
    }

    pub(super) fn request_with_input(
        &self,
        request: &Value,
        input: &[u8],
        budget: &ProbeBudget,
    ) -> Result<Vec<u8>> {
        let prepared = PreparedCommand::python(FILENAME, PROGRAM, |loader| {
            let mut command = velune_process::command("python3");
            command.args(["-c", loader]);
            command
        });
        let mut prepared = prepare_bootstrap(prepared, request)?;
        prepared.input_prefix.extend_from_slice(input);
        self.output(
            prepared.command,
            &RuntimeEnvironmentSettings::default(),
            Some(prepared.input_prefix),
            budget,
        )
    }

    pub(super) fn output(
        &self,
        command: Command,
        settings: &RuntimeEnvironmentSettings,
        input: Option<Vec<u8>>,
        budget: &ProbeBudget,
    ) -> Result<Vec<u8>> {
        self.exec(
            command,
            settings,
            input,
            &budget.limited_to(CONTROL_TIMEOUT),
        )
    }

    pub(super) fn exec(
        &self,
        command: Command,
        settings: &RuntimeEnvironmentSettings,
        input: Option<Vec<u8>>,
        budget: &ProbeBudget,
    ) -> Result<Vec<u8>> {
        self.exec_with_reply_limit(command, settings, input, budget, MAX_EXEC_BODY)
    }

    pub(super) fn exec_with_reply_limit(
        &self,
        command: Command,
        settings: &RuntimeEnvironmentSettings,
        input: Option<Vec<u8>>,
        budget: &ProbeBudget,
        reply_limit: usize,
    ) -> Result<Vec<u8>> {
        #[derive(Serialize)]
        struct Request<'a> {
            #[serde(flatten)]
            command: RemoteCommand<'a>,
            stdin_base64: Option<String>,
            timeout_ms: u64,
        }
        #[derive(Deserialize)]
        struct Reply {
            exit_code: i32,
            stdout_base64: String,
        }

        check_budget(budget)?;
        let request = Request {
            command: RemoteCommand::new(&command, settings)?,
            stdin_base64: input.map(|bytes| STANDARD.encode(bytes)),
            timeout_ms: budget.remaining().as_millis().max(1) as u64,
        };
        let reply = self.send(
            Method::POST,
            "exec",
            Some(json_body(&request, MAX_EXEC_BODY)?),
            Some(reply_limit),
            budget,
        )?;
        let reply: Reply = serde_json::from_slice(&reply).map_err(|_| invalid_reply())?;
        if reply.exit_code != 0 {
            return Err(failure(
                "process_exit",
                "Cloudflare Sandbox 辅助进程返回非零退出码",
            ));
        }
        STANDARD
            .decode(reply.stdout_base64)
            .map_err(|_| invalid_reply())
    }

    pub(super) fn url(&self, operation: &str) -> Result<Url> {
        if !valid_sandbox_id(&self.sandbox_id) {
            return Err(invalid_target());
        }
        let mut url = endpoint(&self.endpoint_url)?;
        url.path_segments_mut()
            .map_err(|_| invalid_target())?
            .push(&self.sandbox_id)
            .extend(operation.split('/'));
        Ok(url)
    }

    pub(super) fn auth_header(&self) -> Result<Option<HeaderValue>> {
        match &self.bearer_source {
            Some(source) => auth_header((source.read)()?.as_deref()),
            None => auth_header(self.bearer_token.as_deref()),
        }
    }

    fn send(
        &self,
        method: Method,
        operation: &str,
        body: Option<Vec<u8>>,
        limit: Option<usize>,
        budget: &ProbeBudget,
    ) -> Result<Vec<u8>> {
        let control_budget;
        let budget = if operation == "exec" {
            budget
        } else {
            control_budget = budget.limited_to(CONTROL_TIMEOUT);
            &control_budget
        };
        send(
            method,
            self.url(operation)?,
            self.auth_header()?,
            body,
            limit,
            budget,
        )
    }
}

pub(super) fn valid_sandbox_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn endpoint(value: &str) -> Result<Url> {
    let mut url = Url::parse(value).map_err(|_| invalid_target())?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || url.scheme() == "http" && local)
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err(invalid_target());
    }
    url.path_segments_mut()
        .map_err(|_| invalid_target())?
        .pop_if_empty()
        .extend(["v1", "sandboxes"]);
    Ok(url)
}

fn invalid_target() -> Error {
    failure("invalid_target", "Cloudflare Sandbox 地址或实例标识无效")
}

fn auth_header(token: Option<&str>) -> Result<Option<HeaderValue>> {
    let Some(token) = token else { return Ok(None) };
    let mut header = HeaderValue::from_str(&format!("Bearer {token}"))
        .ok()
        .filter(|_| !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic()))
        .ok_or_else(|| failure("invalid_credential", "Cloudflare Sandbox 身份凭据格式无效"))?;
    header.set_sensitive(true);
    Ok(Some(header))
}

fn send(
    method: Method,
    url: Url,
    authorization: Option<HeaderValue>,
    body: Option<Vec<u8>>,
    limit: Option<usize>,
    budget: &ProbeBudget,
) -> Result<Vec<u8>> {
    check_budget(budget)?;
    let transport = transport()?;
    let mut request = transport
        .client
        .request(method, url)
        .timeout(budget.remaining());
    if let Some(header) = authorization {
        request = request.header(AUTHORIZATION, header);
    }
    if let Some(body) = body {
        request = request.header(CONTENT_TYPE, "application/json").body(body);
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    let task = transport.runtime.spawn(async move {
        let _ = sender.send(receive(request, limit).await);
    });
    let result = wait_for_response(&receiver, budget);
    if result.is_err() {
        task.abort();
    } else if limit.is_some() {
        check_budget(budget)?;
    }
    result?
}

pub(super) fn wait_for_response<T>(
    receiver: &mpsc::Receiver<T>,
    budget: &ProbeBudget,
) -> Result<T> {
    loop {
        check_budget(budget)?;
        match receiver.recv_timeout(CANCEL_POLL.min(budget.remaining())) {
            Ok(result) => return Ok(result),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(failure("transport", "Cloudflare Sandbox 请求中断"));
            }
        }
    }
}

fn transport() -> Result<&'static Transport> {
    TRANSPORT
        .as_ref()
        .map_err(|_| failure("transport", "无法启动 Cloudflare Sandbox 客户端"))
}

pub(super) fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    Ok(&transport()?.runtime)
}

struct Transport {
    client: Client,
    runtime: tokio::runtime::Runtime,
}

static TRANSPORT: LazyLock<std::result::Result<Transport, ()>> = LazyLock::new(|| {
    let client = Client::builder()
        .tls_backend_native()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .resolve_to_addrs(
            "localhost",
            &[
                SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
            ],
        )
        .build()
        .map_err(|_| ())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(|_| ())?;
    Ok(Transport { client, runtime })
});

async fn receive(request: reqwest::RequestBuilder, limit: Option<usize>) -> Result<Vec<u8>> {
    let mut response = request.send().await.map_err(http_error)?;
    if !response.status().is_success() {
        return Err(Error::Execution {
            code: "http_status",
            detail: format!(
                "Cloudflare Sandbox HTTP 请求失败（{}）",
                response.status().as_u16()
            ),
        });
    }
    let Some(limit) = limit else {
        return Ok(Vec::new());
    };
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(body_limit());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(http_error)? {
        if chunk.len() > limit - bytes.len() {
            return Err(body_limit());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(super) fn check_budget(budget: &ProbeBudget) -> Result<()> {
    if budget.cancelled() {
        return Err(failure("cancelled", "Cloudflare Sandbox 请求已取消"));
    }
    if budget.expired() {
        return Err(failure("timeout", "Cloudflare Sandbox 请求超时"));
    }
    Ok(())
}

fn json_body(body: &impl Serialize, limit: usize) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(body)
        .map_err(|_| failure("invalid_request", "Cloudflare Sandbox 请求编码失败"))?;
    if bytes.len() > limit {
        return Err(body_limit());
    }
    Ok(bytes)
}

fn http_error(error: reqwest::Error) -> Error {
    if error.is_timeout() {
        failure("timeout", "Cloudflare Sandbox 请求超时")
    } else {
        failure("transport", "Cloudflare Sandbox HTTP 请求失败")
    }
}

fn invalid_reply() -> Error {
    failure("invalid_response", "Cloudflare Sandbox 响应格式无效")
}

fn body_limit() -> Error {
    failure("body_limit", "Cloudflare Sandbox HTTP 数据超过大小上限")
}

fn failure(code: &'static str, detail: &str) -> Error {
    Error::Execution {
        code,
        detail: detail.into(),
    }
}

#[cfg(test)]
#[path = "cloudflare_tests.rs"]
pub(super) mod tests;

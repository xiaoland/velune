use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::{Json, Router, http::StatusCode, middleware, routing::get};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, ListResourceTemplatesResult, ListResourcesResult,
        ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse,
        ServerConfig,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use velune_remote::{
    DiscoveryConfig, EndpointConfig, MAX_FRAME_BYTES, PathPolicy, RelayConfig, RelayCredential,
    SessionShareClient,
};

use velune_mcp::{
    Code as McpCode, Error as McpFailure, FindKind, Request as McpRequest, Result as McpResult,
    server as unified,
};

mod chatgpt_files;
mod events;
mod oauth;
mod telemetry;
#[cfg(test)]
use oauth::Token;
use oauth::{Auth, authenticate};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    listen: SocketAddr,
    resource: String,
    issuer: String,
    introspection_url: String,
    introspection_client_id: String,
    introspection_secret_file: PathBuf,
    allowed_subject: String,
    required_scope: String,
    state_dir: PathBuf,
    telemetry: Option<telemetry::Config>,
    relay_url: String,
    relay_token_file: PathBuf,
    devices: Devices,
    #[serde(default)]
    event_webhooks: BTreeMap<String, events::WebhookConfig>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Devices {
    Table(BTreeMap<String, String>),
    Entries(Vec<DeviceEntry>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceEntry {
    alias: String,
    device_id: String,
}

impl Devices {
    fn validate(self) -> Result<BTreeMap<String, String>> {
        let entries = match self {
            Self::Table(table) => table.into_iter().collect::<Vec<_>>(),
            Self::Entries(entries) => entries
                .into_iter()
                .map(|e| (e.alias, e.device_id))
                .collect(),
        };
        let mut devices = BTreeMap::new();
        for (alias, id) in entries {
            ensure!(
                !alias.is_empty() && alias.trim() == alias && !alias.chars().any(char::is_control),
                "MCP device alias must be nonempty and have no surrounding whitespace or control characters"
            );
            ensure!(
                id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "MCP device_id must contain 64 hexadecimal digits"
            );
            ensure!(
                devices.insert(alias, id.to_ascii_lowercase()).is_none(),
                "duplicate MCP device alias"
            );
        }
        Ok(devices)
    }
}

fn https_url(input: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(input).context("invalid HTTPS endpoint")?;
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "invalid HTTPS endpoint"
    );
    Ok(url)
}

async fn secret(path: &Path) -> Result<String> {
    ensure!(
        tokio::fs::metadata(path)
            .await
            .context("opening MCP credential")?
            .is_file(),
        "MCP credential must be a regular file"
    );
    let contents = tokio::fs::read_to_string(path)
        .await
        .context("reading MCP credential")?;
    ensure!(!contents.trim().is_empty(), "MCP credential is empty");
    Ok(contents.trim().to_owned())
}

async fn read_config(path: &Path) -> Result<Config> {
    let raw = tokio::fs::read_to_string(path)
        .await
        .context("reading MCP configuration")?;
    let config: Config = toml::from_str(&raw).map_err(|error| {
        anyhow::anyhow!(
            "invalid MCP TOML at byte {:?}",
            error.span().map(|span| span.start)
        )
    })?;
    ensure!(
        config.state_dir.is_absolute() && config.state_dir.is_dir(),
        "MCP state_dir must be an existing absolute directory"
    );
    Ok(config)
}

struct ValidatedConfig {
    config: Config,
    public_host: String,
    devices: BTreeMap<String, String>,
    oauth_secret: String,
    relay_token: String,
    webhooks: events::Webhooks,
}

async fn validate(path: &Path) -> Result<ValidatedConfig> {
    let mut config = read_config(path).await?;
    ensure!(
        config.listen.ip().is_loopback(),
        "MCP must listen on loopback"
    );
    let resource = velune_remote::validate_mcp_gateway_url(&config.resource)
        .context("invalid MCP resource URL")?;
    ensure!(
        resource.path() == "/mcp" && config.resource.ends_with("/mcp"),
        "MCP resource must end in /mcp"
    );
    let public_host = resource
        .host_str()
        .expect("validated HTTPS host")
        .to_owned();
    https_url(&config.issuer).context("invalid MCP issuer URL")?;
    https_url(&config.introspection_url).context("invalid MCP introspection_url")?;
    let relay_url = https_url(&config.relay_url).context("invalid MCP relay_url")?;
    ensure!(
        relay_url.path() == "/",
        "MCP relay_url must be an HTTPS origin"
    );
    ensure!(
        [&config.allowed_subject, &config.introspection_client_id]
            .into_iter()
            .all(|value| !value.trim().is_empty() && !value.chars().any(char::is_control)),
        "MCP allowed_subject and introspection_client_id are required"
    );
    ensure!(
        !config.required_scope.is_empty()
            && config
                .required_scope
                .bytes()
                .all(|byte| matches!(byte, 0x21 | 0x23..=0x5b | 0x5d..=0x7e)),
        "MCP required_scope must be a single OAuth scope"
    );
    let devices =
        std::mem::replace(&mut config.devices, Devices::Table(BTreeMap::new())).validate()?;
    let oauth_secret = secret(&config.introspection_secret_file)
        .await
        .context("MCP introspection_secret_file")?;
    let relay_token = secret(&config.relay_token_file)
        .await
        .context("MCP relay_token_file")?;
    ensure!(
        relay_token.len() <= 8192 && relay_token.bytes().all(|byte| byte.is_ascii_graphic()),
        "MCP relay token must contain at most 8192 visible ASCII characters"
    );
    let webhooks = events::load_webhooks(
        std::mem::take(&mut config.event_webhooks),
        &config.state_dir,
    )
    .await?;
    Ok(ValidatedConfig {
        config,
        public_host,
        devices,
        oauth_secret,
        relay_token,
        webhooks,
    })
}

pub(crate) async fn check(path: &Path) -> Result<()> {
    let validated = validate(path).await?;
    telemetry::profile(validated.config.telemetry.as_ref())
        .await
        .map(|_| ())
}

pub(crate) async fn gateway_id(path: &Path) -> Result<String> {
    let config = read_config(path).await?;
    let identity =
        SessionShareClient::load_identity(&config.state_dir.join("gateway-identity.json"))
            .context("loading or initializing MCP gateway identity")?;
    Ok(identity.id())
}

pub(crate) async fn serve(path: &Path, stop: tokio::sync::oneshot::Receiver<()>) -> Result<()> {
    let ValidatedConfig {
        config,
        public_host,
        devices,
        oauth_secret,
        relay_token,
        webhooks,
    } = validate(path).await?;
    let auth = Auth::open(&config, oauth_secret)?;
    let events = events::Router::new(webhooks, &config.state_dir, auth.clone()).await?;
    let listener = tokio::net::TcpListener::bind(config.listen)
        .await
        .context("binding MCP listener")?;
    let profile = telemetry::profile(config.telemetry.as_ref())
        .await
        .unwrap_or_else(|_| {
            tracing::warn!("Invalid MCP telemetry profile, using local telemetry");
            None
        });
    let file_downloads = reqwest::Client::builder()
        .redirect(chatgpt_files::redirects())
        .timeout(Duration::from_secs(30))
        .build()?;
    let client = SessionShareClient::open(
        &config.state_dir.join("gateway-identity.json"),
        EndpointConfig {
            relay: RelayConfig {
                built_in: false,
                urls: vec![config.relay_url.clone()],
            },
            relay_credentials: vec![RelayCredential {
                url: config.relay_url.clone(),
                bearer_token: relay_token,
            }],
            discovery: DiscoveryConfig::None,
            path_policy: PathPolicy::RelayOnly,
            local_discovery: false,
            request_timeout: Duration::from_secs(10),
            ..EndpointConfig::default()
        },
    )
    .await?;
    tracing::info!(gateway_id = %client.gateway_id(), "MCP gateway identity ready");
    let client = Arc::new(client);
    let observations = telemetry::Observations::open(&config.state_dir, profile);
    let handler = Handler {
        recorder: observations.recorder.clone(),
        calls: observations.calls.clone(),
        #[cfg(test)]
        pause: None,
        #[cfg(test)]
        executions: Default::default(),
        #[cfg(test)]
        fixture_download: None,
        events,
        devices,
        client: client.clone(),
        relay_url: config.relay_url,
        file_downloads,
    };
    tracing::info!("MCP listener ready");
    let result = serve_listener(
        listener,
        |config| router(handler, auth, &public_host, config),
        stop,
        observations,
    )
    .await;
    client.close().await;
    result
}

async fn serve_listener(
    listener: tokio::net::TcpListener,
    build: impl FnOnce(StreamableHttpServerConfig) -> Router,
    stop: tokio::sync::oneshot::Receiver<()>,
    observations: telemetry::Observations,
) -> Result<()> {
    let (draining, started) = tokio::sync::oneshot::channel();
    let config = StreamableHttpServerConfig::default();
    let cancel = config.cancellation_token.clone().drop_guard();
    let server = axum::serve(listener, build(config))
        .with_graceful_shutdown(async move {
            let _ = stop.await;
            let _ = draining.send(());
        })
        .into_future();
    tokio::pin!(server);
    let finished = tokio::select! {
        result = &mut server => Some(result),
        _ = started => None,
    };
    // An rmcp task can outlive the HTTP response or a disconnected client.
    // Every admitted call owns a receiver until its observation has finished.
    let calls = &observations.calls;
    calls.send_replace(Phase::Draining);
    let drain = async {
        let result = match finished {
            Some(result) => result,
            None => server.await,
        };
        calls.closed().await;
        result
    };
    let result = match tokio::time::timeout(Duration::from_secs(5), drain).await {
        Ok(result) => result,
        Err(_) => {
            tracing::warn!("MCP request drain timed out");
            calls.send_replace(Phase::Cancel);
            if tokio::time::timeout(Duration::from_secs(1), calls.closed())
                .await
                .is_err()
            {
                tracing::warn!("MCP cancellation deadline exceeded");
            }
            Ok(())
        }
    };
    drop(cancel);
    observations.shutdown().await;
    result.context("serving MCP listener")
}

fn router(
    handler: Handler,
    auth: Arc<Auth>,
    public_host: &str,
    config: StreamableHttpServerConfig,
) -> Router {
    let service = StreamableHttpService::new(
        move || Ok(handler.clone()),
        Arc::new(NeverSessionManager::default()),
        config
            .with_json_response(true)
            .with_legacy_session_mode(false)
            .with_max_request_body_bytes(MAX_FRAME_BYTES)
            .with_allowed_hosts([public_host])
            .with_allowed_origins(["https://chatgpt.com:443"])
            .enforce_origin_validation(),
    );
    let oauth = auth.clone();
    Router::new()
        .nest_service("/mcp", service)
        .route_layer(middleware::from_fn_with_state(auth, authenticate))
        .route(
            "/.well-known/oauth-protected-resource/mcp",
            get(move || async move { Json(oauth.metadata()) }),
        )
        .route("/healthz", get(|| async { StatusCode::NO_CONTENT }))
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Serving,
    Draining,
    Cancel,
}

#[cfg(test)]
type FixtureDownload = fn(&str) -> Result<Vec<u8>, ErrorData>;

#[derive(Clone)]
struct Handler {
    calls: tokio::sync::watch::Sender<Phase>,
    #[cfg(test)]
    pause: Option<Arc<tokio::sync::Notify>>,
    recorder: velune_mcp::recording::Recorder,
    #[cfg(test)]
    executions: Arc<std::sync::atomic::AtomicUsize>,
    #[cfg(test)]
    fixture_download: Option<FixtureDownload>,
    devices: BTreeMap<String, String>,
    events: events::Router,
    client: Arc<SessionShareClient>,
    relay_url: String,
    file_downloads: reqwest::Client,
}

fn caller(context: &RequestContext<RoleServer>) -> McpResult<&events::Caller> {
    context
        .extensions
        .get::<axum::http::request::Parts>()
        .and_then(|parts| parts.extensions.get::<events::Caller>())
        .ok_or_else(|| McpFailure::new(McpCode::Unauthorized, "无法确认调用方身份"))
}

impl unified::Backend for Handler {
    fn entry(&self) -> &'static str {
        "gateway"
    }
    fn router(&self) -> &'static unified::ToolRouter<Self> {
        static ROUTES: std::sync::LazyLock<unified::ToolRouter<Handler>> =
            std::sync::LazyLock::new(|| unified::routes().with_route(unified::gateway_upload()));
        &ROUTES
    }
    fn recorder(&self) -> Option<&velune_mcp::recording::Recorder> {
        Some(&self.recorder)
    }
    fn authorize(&self, context: &RequestContext<RoleServer>) -> McpResult<()> {
        caller(context).map(|_| ())
    }
    async fn extension(
        &self,
        op: unified::Extension,
        call: &unified::ToolCallContext<'_, Self>,
    ) -> unified::Dispatch {
        match op {
            unified::Extension::ChatGpt(upload) => unified::Dispatch::Standard(
                self.attach_chatgpt_file(upload, &call.request_context)
                    .await,
            ),
            _ => unified::Dispatch::Unknown,
        }
    }

    async fn execute(
        &self,
        mut request: McpRequest,
        context: &RequestContext<RoleServer>,
    ) -> McpResult {
        let caller = caller(context)?;
        #[cfg(test)]
        if let Some(pause) = &self.pause {
            pause.notified().await;
        }
        #[cfg(test)]
        self.executions
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let McpRequest::Read(read) = &request
            && read.reference == velune_mcp::INBOX_REF
            && read.device.is_none()
        {
            return self.read_inbox(caller, read).await;
        }
        let explicit_device = match &mut request {
            McpRequest::Find(find) => find.device.as_mut(),
            McpRequest::Read(read) => read.device.as_mut(),
            McpRequest::Discover(discover) => discover.device.as_mut(),
            McpRequest::Attach(upload) | McpRequest::AttachFile { upload, .. } => {
                upload.device.as_mut()
            }
            McpRequest::AttachmentReceipt(receipt) => receipt.device.as_mut(),
            _ => None,
        };
        if let Some(device) = explicit_device
            && let Some(endpoint) = self.devices.get(device)
        {
            *device = endpoint.clone();
        }
        if let McpRequest::Find(find) = &request
            && find.kind == FindKind::Devices
            && find.device.is_none()
            && find.parent.is_none()
        {
            return self.find_mcp_devices(find, caller).await;
        }
        let device = request
            .device()?
            .or_else(|| {
                let mut devices = self.devices.values();
                let first = devices.next()?;
                devices.all(|device| device == first).then(|| first.clone())
            })
            .ok_or_else(|| {
                McpFailure::new(
                    McpCode::DeviceRequired,
                    "请选择设备或提供包含设备 ID 的规范引用",
                )
            })?;
        if !self.devices.values().any(|endpoint| endpoint == &device) {
            return Err(McpFailure::new(McpCode::NotFound, "没有配置该设备"));
        }
        let routing = match &request {
            McpRequest::Submit(submit) if submit.notify => Some(true),
            McpRequest::Watch(watch) => Some(watch.enabled),
            _ => None,
        };
        let mut result = self
            .client
            .call_mcp_as(&device, &self.relay_url, Some(&caller.principal), request)
            .await?;
        let host_cursor = result
            .get("cursor")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if routing == Some(true) {
            let rewind = if host_cursor.is_some() {
                velune_mcp::inbox_sequence(host_cursor.as_deref())?
            } else {
                u64::MAX
            };
            if self.events.activate(
                caller,
                &device,
                self.client.clone(),
                &self.relay_url,
                rewind,
            ) {
                result["delivery"] = json!(velune_mcp::Delivery::Webhook);
            }
        }
        if let Some(cursor) = host_cursor {
            let sequences = BTreeMap::from([(device, velune_mcp::inbox_sequence(Some(&cursor))?)]);
            result["cursor"] = json!(events::encode_cursor(&sequences));
        }
        Ok(result)
    }
}

impl Handler {
    async fn read_inbox(&self, caller: &events::Caller, read: &velune_mcp::Read) -> McpResult {
        let limit = velune_mcp::page_limit(read.limit)?;
        let mut cursors = events::decode_cursor(read.cursor.as_deref())?;
        let devices: std::collections::BTreeSet<_> = self.devices.values().cloned().collect();
        let mut reads = tokio::task::JoinSet::new();
        for device in devices {
            let after = cursors.get(&device).copied().unwrap_or_default();
            let client = self.client.clone();
            let relay_url = self.relay_url.clone();
            let principal = caller.principal.clone();
            let mut read = read.clone();
            read.cursor = Some(after.to_string());
            reads.spawn(async move {
                let result = client
                    .call_mcp_as(
                        &device,
                        &relay_url,
                        Some(&principal),
                        McpRequest::Read(read),
                    )
                    .await;
                (device, result)
            });
        }
        let mut pages = BTreeMap::new();
        let mut denied = None;
        let mut unavailable = Vec::new();
        let mut last_error = None;
        let known_devices: std::collections::BTreeSet<_> = self.devices.values().cloned().collect();
        cursors.retain(|device, _| known_devices.contains(device));
        while let Some(reply) = reads.join_next().await {
            let (device, result) =
                reply.map_err(|_| McpFailure::new(McpCode::Unavailable, "无法读取设备收件箱"))?;
            match result {
                Ok(value) => {
                    let page =
                        serde_json::from_value::<velune_mcp::InboxPage>(value).map_err(|_| {
                            McpFailure::new(McpCode::Unsupported, "设备缺少薄事件收件箱")
                        })?;
                    self.events.activate(
                        caller,
                        &device,
                        self.client.clone(),
                        &self.relay_url,
                        u64::MAX,
                    );
                    pages.insert(device, page);
                }
                Err(error) if error.code == McpCode::Unauthorized => {
                    cursors.remove(&device);
                    denied = Some(error);
                }
                Err(error) => {
                    unavailable.push(json!({
                        "device_id": device,
                        "code": error.code,
                        "message": error.message,
                    }));
                    last_error = Some(error);
                }
            }
        }
        if pages.is_empty()
            && let Some(error) = last_error.or(denied)
        {
            return Err(error);
        }
        let mut merged = json!(events::merge_pages(cursors, pages, limit)?);
        if !unavailable.is_empty() {
            unavailable.sort_by(|left, right| {
                left["device_id"].as_str().cmp(&right["device_id"].as_str())
            });
            merged["unavailable_devices"] = json!(unavailable);
        }
        Ok(merged)
    }

    async fn find_mcp_devices(
        &self,
        find: &velune_mcp::Find,
        caller: &events::Caller,
    ) -> McpResult {
        let limit = velune_mcp::page_limit(find.limit)?;
        let text = find
            .filters
            .as_ref()
            .and_then(|filters| filters.text.as_ref())
            .map(|text| text.to_lowercase());
        let mut probes = tokio::task::JoinSet::new();
        for (alias, endpoint) in &self.devices {
            if find.cursor.as_ref().is_some_and(|cursor| alias <= cursor)
                || text.as_ref().is_some_and(|text| {
                    !alias.to_lowercase().contains(text) && !endpoint.to_lowercase().contains(text)
                })
            {
                continue;
            }
            let (alias, endpoint) = (alias.clone(), endpoint.clone());
            let client = self.client.clone();
            let relay_url = self.relay_url.clone();
            let principal = caller.principal.clone();
            probes.spawn(async move {
                let result = client
                    .call_mcp_as(
                        &endpoint,
                        &relay_url,
                        Some(&principal),
                        McpRequest::Find(velune_mcp::Find {
                            kind: FindKind::Devices,
                            device: Some(endpoint.clone()),
                            parent: None,
                            filters: None,
                            cursor: None,
                            limit: Some(1),
                        }),
                    )
                    .await;
                (alias, endpoint, result)
            });
        }
        let mut devices = BTreeMap::new();
        let mut errors = BTreeMap::new();
        while let Some(Ok((alias, endpoint, result))) = probes.join_next().await {
            match result {
                Ok(_) => {
                    devices.insert(alias, endpoint);
                }
                Err(error) if error.code != McpCode::Unauthorized => {
                    errors.insert(alias, error);
                }
                Err(_) => {}
            }
        }
        if devices.is_empty()
            && let Some((_, error)) = errors.into_iter().next()
        {
            return Err(error);
        }
        let next_cursor = (devices.len() > limit)
            .then(|| devices.keys().nth(limit - 1))
            .flatten()
            .cloned();
        let items: Vec<_> = devices
            .into_iter()
            .take(limit)
            .map(|(alias, id)| json!({"device_id":id, "name":alias}))
            .collect();
        Ok(json!({"items":items, "next_cursor":next_cursor}))
    }
}

impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        unified::config().with_instructions(unified::instructions(
            "使用 velune_find 发现获授权的设备和对象。velune_submit 接纳后立即返回轮次引用与投递方式。使用 velune_read 读取轮次、原生问题和 velune://me/inbox。velune_answer 仅接纳发起方可处理的业务答复，审批由用户处理。velune_stop 需要确切的轮次或后台任务引用。velune:// Resources 同样可按需读取。会话管理、定时任务与设备配置遵循宿主授予的权限，velune_attach 支持文件字节及 ChatGPT 文件参数。反馈保存在网关本地。"
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        unified::read(self, request, &context).await
    }

    async fn list_resources(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(unified::resources())
    }

    async fn list_resource_templates(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(unified::templates())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: unified::Backend::router(self).list_all(),
            ..Default::default()
        })
    }

    fn get_tool(&self, name: &str) -> Option<rmcp::model::Tool> {
        unified::Backend::router(self).get(name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let mut guard = self.calls.subscribe();
        let stopping = || ErrorData::internal_error("MCP gateway shutting down", None);
        if *guard.borrow() != Phase::Serving {
            return Err(stopping());
        }
        tokio::select! {
            result = unified::call(self, request, context) => result,
            _ = guard.wait_for(|phase| *phase == Phase::Cancel) => Err(stopping()),
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
#[path = "mcp/configuration_tests.rs"]
mod configuration_tests;

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod client_tests;

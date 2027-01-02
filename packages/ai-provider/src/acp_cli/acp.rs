use super::{Launch, Process, SessionProfile, mcp, process};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
    sync::{mpsc, watch},
};
use velune_ai::{NativeErrorKind as Error, NativeFailure, Payload};
use velune_conversation::{
    RuntimeFailureKind, classify_upstream_failure_text, sanitize_upstream_explanation,
};

const MAX_LINE: u64 = 8 * 1024 * 1024;

struct Connection {
    profile: SessionProfile,
    input: ChildStdin,
    messages: mpsc::Receiver<Value>,
    reader: tokio::task::AbortHandle,
    ended: watch::Receiver<bool>,
    _child: velune_process::GroupedChild,
    _guard: Option<Box<dyn Send>>,
    next_id: u64,
}

pub(super) struct Run {
    connection: Connection,
    pub ended: watch::Receiver<bool>,
    bridge: Option<mcp::Bridge>,
    can_steer: bool,
    pending_steering: Vec<Value>,
    steering_ids: Vec<u64>,
    original_stop: Option<String>,
    session: String,
    model: String,
}

pub struct Model {
    pub id: String,
    pub name: String,
    pub reasoning_levels: Option<Vec<String>>,
    pub needs_selection: bool,
}

pub async fn probe_models(process: Process) -> Result<Vec<Model>, Error> {
    probe_selection(process, &[]).await
}

/// Read the directory once. Only switch models for an explicit selection, in
/// the disposable probe session, using the same confirmation as inference.
pub async fn probe_selection(process: Process, selected: &[String]) -> Result<Vec<Model>, Error> {
    let cwd = &process.cwd;
    if cwd.is_empty() {
        return Err(Error::InvalidInput);
    }
    let params = json!({"cwd": cwd, "mcpServers": []});
    let mut connection = Connection::open(process).await?;
    let init = connection
        .initialize()
        .await
        .map_err(|failure| failure.kind)?;
    let (id, session) = connection
        .new_session(params)
        .await
        .map_err(|failure| failure.kind)?;
    let mut models = catalog(&session);
    let mut seen = std::collections::HashSet::new();
    models.retain(|m| !m.id.trim().is_empty() && seen.insert(m.id.clone()));
    if !selected.is_empty() {
        let requested: std::collections::HashSet<_> = selected.iter().collect();
        models.retain(|model| requested.contains(&model.id));
        if models.len() != requested.len() {
            return Err(Error::Unsupported);
        }
    }
    if let Some(effort_id) = connection.profile.effort_option
        && model_option(&session).is_some()
    {
        let mut settings = session;
        for model in &mut models {
            if model_option(&settings).is_none_or(|o| o["currentValue"] != model.id) {
                if selected.is_empty() {
                    model.needs_selection = true;
                    continue;
                }
                settings = connection
                    .select_model(&id, &model.id, settings)
                    .await
                    .map_err(|failure| failure.kind)?;
            }
            if let Some(option) = config_option(&settings, effort_id) {
                let mut levels = Vec::new();
                for level in choices(&option["options"]) {
                    let value = level["value"]
                        .as_str()
                        .filter(|v| !v.trim().is_empty())
                        .ok_or(Error::ProviderFailure)?;
                    if !levels.iter().any(|v| v == value) {
                        levels.push(value.to_owned());
                    }
                }
                model.reasoning_levels = Some(levels);
            }
        }
    }
    if init["agentCapabilities"]["sessionCapabilities"]["close"].is_object() {
        let _ = tokio::time::timeout(
            Duration::from_millis(150),
            connection.rpc("session/close", json!({"sessionId": id})),
        )
        .await;
    }
    Ok(models)
}

pub(super) enum Event {
    Content(Value),
    Tool(mcp::Call),
    Stop(String),
}

impl Run {
    pub async fn start(
        launch: &dyn Launch,
        tools: mcp::Tools,
        system: &str,
        model: &str,
        effort: Option<&str>,
        has_images: bool,
    ) -> Result<Self, NativeFailure> {
        // A text-only turn also works on hosts without TCP forwarding.
        let bridge = if tools.is_empty() {
            None
        } else {
            Some(mcp::Bridge::start(tools).await?)
        };
        let local = bridge
            .as_ref()
            .map(|b| b.endpoint.clone())
            .unwrap_or_default();
        let process = launch.prepare(local, system.to_owned()).await?;
        if process.cwd.is_empty()
            || (bridge.is_some()
                && !reqwest::Url::parse(&process.mcp_endpoint).is_ok_and(|url| {
                    url.scheme() == "http"
                        && url.host_str() == Some("127.0.0.1")
                        && url.port().is_some()
                        && url.path() == "/mcp"
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.query().is_none()
                        && url.fragment().is_none()
                }))
        {
            return Err(Error::InvalidInput.into());
        }
        let mut params = json!({"cwd": process.cwd, "mcpServers": []});
        let endpoint = process.mcp_endpoint.clone();
        let mut connection = Connection::open(process).await?;
        let init = connection.initialize().await?;
        if (has_images
            && init["agentCapabilities"]["promptCapabilities"]["image"].as_bool() != Some(true))
            || (bridge.is_some()
                && init["agentCapabilities"]["mcpCapabilities"]["http"].as_bool() == Some(false))
        {
            return Err(Error::Unsupported.into());
        }
        if let Some(bridge) = &bridge {
            params["mcpServers"] = json!([{
                "type": "http",
                "name": "velune",
                "url": endpoint,
                "headers": [{"name": "Authorization", "value": bridge.authorization}]
            }]);
            if let Some(extra) = connection.profile.server.take() {
                params["mcpServers"][0]["_meta"] = extra;
            }
        }
        if let Some(extra) = connection.profile.session.take() {
            params["_meta"] = extra;
        }
        let (session, settings) = connection.new_session(params).await?;
        let can_steer = connection
            .profile
            .supports_mid_turn_prompts
            .is_some_and(|supports| supports(&init["agentCapabilities"]));
        let mut run = Self {
            can_steer,
            pending_steering: Vec::new(),
            steering_ids: Vec::new(),
            original_stop: None,
            ended: connection.ended.clone(),
            connection,
            bridge,
            session,
            model: model.to_owned(),
        };
        let settings = run
            .connection
            .select_model(&run.session, &run.model, settings)
            .await?;
        if let Some(effort) = effort {
            let id = run
                .connection
                .profile
                .effort_option
                .ok_or(Error::Unsupported)?;
            let option = config_option(&settings, id).ok_or(Error::Unsupported)?;
            if !contains_option(&option["options"], effort) {
                return Err(Error::Unsupported.into());
            }
            if option["currentValue"] != effort {
                let result = run
                    .connection
                    .rpc(
                        "session/set_config_option",
                        json!({"sessionId":run.session,"configId":id,"value":effort}),
                    )
                    .await?;
                if config_option(&result, id).is_none_or(|o| o["currentValue"] != effort)
                    || model_option(&result).is_none_or(|o| o["currentValue"] != model)
                {
                    return Err(Error::ProviderFailure.into());
                }
            }
        }
        Ok(run)
    }

    pub async fn prompt(&mut self, content: Vec<Value>) -> Result<u64, Error> {
        self.connection
            .request(
                "session/prompt",
                json!({"sessionId": self.session, "prompt": content}),
            )
            .await
    }

    // Sending a concurrent prompt before the CLI has consumed the MCP
    // result can cancel the tool. Wait for its terminal ACP update.
    pub fn queue_steering(&mut self, content: Vec<Value>) -> Result<(), Error> {
        if !self.can_steer {
            return Err(Error::Unsupported);
        }
        self.pending_steering.extend(content);
        Ok(())
    }

    pub async fn cancel(&mut self) {
        let _ = tokio::time::timeout(
            Duration::from_millis(100),
            self.connection.send(&json!({
                "jsonrpc": "2.0","method": "session/cancel","params": {"sessionId": self.session}
            })),
        )
        .await;
    }

    pub async fn event(&mut self, prompt_id: u64) -> Result<Event, NativeFailure> {
        loop {
            let msg = if let Some(bridge) = &mut self.bridge {
                tokio::select! {
                    biased;
                    msg = self.connection.messages.recv() => msg,
                    call = bridge.calls.recv() => {
                        return call.map(Event::Tool).ok_or_else(|| Error::Transport.into());
                    }
                }
            } else {
                self.connection.messages.recv().await
            }
            .ok_or(Error::Transport)?;
            if msg["method"] == "session/update" && msg["params"]["sessionId"] == self.session {
                let update = &msg["params"]["update"];
                match update["sessionUpdate"].as_str() {
                    Some("agent_message_chunk" | "agent_thought_chunk") => {
                        return Ok(Event::Content(update.clone()));
                    }
                    Some("tool_call_update")
                        if !self.pending_steering.is_empty()
                            && matches!(
                                update["status"].as_str(),
                                Some("completed" | "failed")
                            ) =>
                    {
                        let prompt = std::mem::take(&mut self.pending_steering);
                        let id = self.prompt(prompt).await?;
                        self.steering_ids.push(id);
                    }
                    Some("config_option_update")
                        if model_option(update)
                            .is_some_and(|option| option["currentValue"] != self.model) =>
                    {
                        return Err(Error::ProviderFailure.into());
                    }
                    _ => {}
                }
            } else if msg.get("method").is_some() {
                self.connection.handle_request(&msg).await?;
            } else if let Some(id) = msg["id"].as_u64() {
                // Either RPC can finish first. Preserve the original stop
                // reason and check every correction before ending the turn.
                if id == prompt_id {
                    let result = self.connection.profile.result(msg)?;
                    if !self.pending_steering.is_empty() {
                        return Err(Error::ProviderFailure.into());
                    }
                    self.original_stop = Some(
                        result["stopReason"]
                            .as_str()
                            .ok_or(Error::ProviderFailure)?
                            .to_owned(),
                    );
                } else if let Some(index) = self.steering_ids.iter().position(|other| *other == id)
                {
                    let result = self.connection.profile.result(msg)?;
                    if result["stopReason"] != "end_turn" {
                        return Err(Error::ProviderFailure.into());
                    }
                    self.steering_ids.swap_remove(index);
                }
                if self.steering_ids.is_empty()
                    && let Some(stop) = self.original_stop.take()
                {
                    return Ok(Event::Stop(stop));
                }
            }
        }
    }
}

impl Connection {
    async fn open(process: Process) -> Result<Self, Error> {
        let Process {
            profile,
            command,
            input_prefix,
            guard,
            ..
        } = process;
        let mut child = process::spawn(command)?;
        let input = child.take_stdin().ok_or(Error::Transport)?;
        let stdout = child.take_stdout().ok_or(Error::Transport)?;
        let (sender, messages) = mpsc::channel(64);
        let (closed, ended) = watch::channel(false);
        let reader = tokio::spawn(async move {
            read_lines(stdout, sender).await;
            closed.send_replace(true);
        });
        let mut connection = Self {
            profile,
            input,
            messages,
            reader: reader.abort_handle(),
            ended,
            _child: child,
            _guard: guard,
            next_id: 1,
        };
        if !input_prefix.is_empty() {
            connection.write(&input_prefix).await?;
        }
        Ok(connection)
    }

    async fn initialize(&mut self) -> Result<Value, NativeFailure> {
        let init = self
            .rpc(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientInfo": {"name": "velune", "version": env!("CARGO_PKG_VERSION")},
                    "clientCapabilities": {}
                }),
            )
            .await?;
        if init["protocolVersion"].as_u64() != Some(1) {
            return Err(Error::Unsupported.into());
        }
        Ok(init)
    }

    async fn new_session(&mut self, params: Value) -> Result<(String, Value), NativeFailure> {
        let session = self.rpc("session/new", params).await?;
        let id = session["sessionId"]
            .as_str()
            .filter(|id| !id.is_empty())
            .ok_or(Error::ProviderFailure)?
            .to_owned();
        Ok((id, session))
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, NativeFailure> {
        let id = self.request(method, params).await?;
        loop {
            let msg = self.messages.recv().await.ok_or(Error::Transport)?;
            if msg.get("method").is_some() {
                self.handle_request(&msg).await?;
            } else if msg["id"] == id {
                return self.profile.result(msg);
            }
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<u64, Error> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await?;
        Ok(id)
    }

    async fn handle_request(&mut self, msg: &Value) -> Result<(), Error> {
        let Some(id) = msg.get("id") else {
            return Ok(());
        };
        let response = if msg["method"] == "session/request_permission" {
            json!({"result": {"outcome": {"outcome": "cancelled"}}})
        } else {
            json!({"error": {"code": -32601, "message": "Method not available"}})
        };
        let mut response = response;
        response["jsonrpc"] = json!("2.0");
        response["id"] = id.clone();
        self.send(&response).await
    }

    async fn send(&mut self, message: &Value) -> Result<(), Error> {
        let mut bytes = serde_json::to_vec(message).map_err(|_| Error::InvalidInput)?;
        bytes.push(b'\n');
        self.write(&bytes).await
    }

    async fn write(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.input
            .write_all(bytes)
            .await
            .map_err(|_| Error::Transport)?;
        self.input.flush().await.map_err(|_| Error::Transport)
    }
}

impl Connection {
    async fn select_model(
        &mut self,
        session_id: &str,
        model: &str,
        session: Value,
    ) -> Result<Value, NativeFailure> {
        if let Some(option) = model_option(&session) {
            if !contains_option(&option["options"], model) {
                return Err(Error::Unsupported.into());
            }
            if option["currentValue"] != model {
                let id = option["id"].as_str().ok_or(Error::ProviderFailure)?;
                let result = self
                    .rpc(
                        "session/set_config_option",
                        json!({"sessionId": session_id, "configId": id, "value": model}),
                    )
                    .await?;
                if model_option(&result)
                    .is_none_or(|option| option["id"] != id || option["currentValue"] != model)
                {
                    return Err(Error::ProviderFailure.into());
                }
                return Ok(result);
            }
            return Ok(session);
        }
        let models = &session["models"];
        let available = models["availableModels"]
            .as_array()
            .ok_or(Error::Unsupported)?;
        if !available.iter().any(|entry| entry["modelId"] == model) {
            return Err(Error::Unsupported.into());
        }
        if models["currentModelId"] != model {
            self.rpc(
                "session/set_model",
                json!({"sessionId": session_id, "modelId": model}),
            )
            .await?;
        }
        Ok(session)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

fn config_option<'a>(value: &'a Value, id: &str) -> Option<&'a Value> {
    value["configOptions"]
        .as_array()?
        .iter()
        .find(|option| option["type"] == "select" && option["id"] == id)
}

fn model_option(value: &Value) -> Option<&Value> {
    value["configOptions"].as_array()?.iter().find(|option| {
        option["type"] == "select"
            && (option["category"] == "model"
                || (option["category"].is_null() && option["id"] == "model"))
    })
}

fn choices(options: &Value) -> impl Iterator<Item = &Value> {
    options.as_array().into_iter().flatten().flat_map(|entry| {
        entry["options"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(entry))
    })
}

fn contains_option(options: &Value, model: &str) -> bool {
    choices(options).any(|option| option["value"] == model)
}

fn catalog(session: &Value) -> Vec<Model> {
    if let Some(option) = model_option(session) {
        return choices(&option["options"])
            .filter_map(|entry| catalog_entry(&entry["value"], &entry["name"]))
            .collect();
    }
    session["models"]["availableModels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| catalog_entry(&entry["modelId"], &entry["name"]))
        .collect()
}

fn catalog_entry(id: &Value, name: &Value) -> Option<Model> {
    let id = id.as_str()?;
    Some(Model {
        id: id.to_owned(),
        name: name
            .as_str()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(id)
            .to_owned(),
        reasoning_levels: None,
        needs_selection: false,
    })
}

impl SessionProfile {
    fn result(&self, mut message: Value) -> Result<Value, NativeFailure> {
        if let Some(code) = message["error"]["code"].as_i64() {
            let error = &message["error"];
            let explanation = error["message"]
                .as_str()
                .map(sanitize_upstream_explanation)
                .unwrap_or_default();
            let kind = self
                .classify_error
                .and_then(|classify| classify(error))
                .unwrap_or_else(|| match classify_upstream_failure_text(&explanation) {
                    RuntimeFailureKind::QuotaExceeded => Error::QuotaExhausted,
                    RuntimeFailureKind::RateLimited => Error::RateLimited,
                    RuntimeFailureKind::ServerOverloaded => Error::Overloaded,
                    RuntimeFailureKind::Unauthorized => Error::Authentication,
                    _ => match code {
                        -32000 => Error::Authentication,
                        -32601 => Error::Unsupported,
                        -32602 => Error::InvalidInput,
                        -32800 => Error::Cancelled,
                        _ => Error::ProviderFailure,
                    },
                });
            let mut failure = NativeFailure::unsent(kind);
            failure.body = Some(Payload::new(
                json!({"error": {"code":code,"message":error["message"].as_str()}})
                    .to_string()
                    .into_bytes(),
            ));
            return Err(failure);
        }
        message
            .get_mut("result")
            .map(Value::take)
            .ok_or_else(|| Error::ProviderFailure.into())
    }
}

async fn read_lines(stdout: ChildStdout, sender: mpsc::Sender<Value>) {
    let mut stdout = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut stdout)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(count) if count > 0 && count as u64 <= MAX_LINE && line.ends_with(b"\n") => {}
            _ => return,
        }
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            return;
        };
        if message["jsonrpc"] != "2.0" || sender.send(message).await.is_err() {
            return;
        }
    }
}

use axum::{Json, Router, routing::post};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{mpsc, oneshot};
use velune_ai::NativeErrorKind;

use super::process::{Event, token_id};

pub(super) struct ToolCall {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) input: Value,
    pub(super) reply: oneshot::Sender<Value>,
}

pub(super) fn bridge(
    body: &Value,
    sender: mpsc::Sender<Event>,
    directory: &Path,
    address: SocketAddr,
    token: &str,
) -> Result<(Router, PathBuf), NativeErrorKind> {
    let tools = if body["tool_choice"]["type"] == "none" {
        Vec::new()
    } else {
        body["tools"].as_array().cloned().unwrap_or_default()
    };
    let tools = Arc::new(tools);
    let route = format!("/{token}");
    let app = Router::new().route(
        &route,
        post(move |Json(request): Json<Value>| {
            let tools = tools.clone();
            let sender = sender.clone();
            async move {
                let result = match request["method"].as_str() {
                    Some("initialize") => json!({
                        "protocolVersion": "2024-11-05",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "velune", "version": "1"},
                    }),
                    Some("tools/list") => {
                        let list: Vec<_> = tools.iter().map(|tool| json!({
                            "name": tool["name"],
                            "description": tool.get("description").cloned().unwrap_or(json!("")),
                            "inputSchema": tool["input_schema"],
                        })).collect();
                        json!({"tools": list})
                    }
                    Some("tools/call") => call_tool(&request["params"], &tools, sender).await,
                    _ => json!({}),
                };
                if let Some(id) = request.get("id") {
                    (
                        axum::http::StatusCode::OK,
                        Json(json!({
                            "jsonrpc": "2.0", "id": id, "result": result,
                        })),
                    )
                } else {
                    (axum::http::StatusCode::ACCEPTED, Json(Value::Null))
                }
            }
        }),
    );
    let config_path = directory.join("mcp.json");
    let config = json!({
        "mcpServers": {"velune": {"type": "http", "url": format!("http://{address}/{token}")}},
    });
    std::fs::write(&config_path, serde_json::to_vec(&config).unwrap())
        .map_err(|_| NativeErrorKind::Transport)?;
    Ok((app, config_path))
}

async fn call_tool(params: &Value, tools: &[Value], sender: mpsc::Sender<Event>) -> Value {
    let name = params["name"].as_str().unwrap_or("");
    if !tools.iter().any(|tool| tool["name"].as_str() == Some(name)) {
        return json!({"content": [{"type": "text", "text": "Unknown caller tool"}], "isError": true});
    }
    let (reply, receive) = oneshot::channel();
    let call = ToolCall {
        id: format!("toolu_{}", token_id()),
        name: name.to_owned(),
        input: params["arguments"].clone(),
        reply,
    };
    if sender.send(Event::Tool(call)).await.is_ok()
        && let Ok(result) = receive.await
    {
        return result;
    }
    json!({"content": [{"type": "text", "text": "Session closed"}], "isError": true})
}

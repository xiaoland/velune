use super::*;

pub(super) struct NativeCaller<'a> {
    pub(super) fixture: &'a Fixture,
    pub(super) native_id: &'a str,
    client: reqwest::Client,
    endpoint: String,
    token: String,
}

impl<'a> NativeCaller<'a> {
    pub(super) fn new(fixture: &'a Fixture, native_id: &'a str) -> Self {
        let ingress: serde_json::Value =
            serde_json::from_slice(&fs::read(fixture.0.join(format!("mcp-{native_id}"))).unwrap())
                .unwrap();
        let endpoint = ingress["url"].as_str().unwrap();
        let token = ingress["token"].as_str().unwrap();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();

        Self {
            fixture,
            native_id,
            client,
            endpoint: endpoint.into(),
            token: token.into(),
        }
    }
    pub(super) async fn rpc(&self, method: &str, params: Value) -> Value {
        let version = params["_meta"]["io.modelcontextprotocol/protocolVersion"]
            .as_str()
            .unwrap_or("2025-11-25");
        let body =
            serde_json::json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}).to_string();
        let request = self
            .client
            .post(&self.endpoint)
            .bearer_auth(&self.token)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", version)
            .body(body);
        let request = if let Some(id) = params["taskId"].as_str() {
            request.header("Mcp-Method", method).header("Mcp-Name", id)
        } else {
            request
        };
        let response = request.send().await.unwrap();
        let status = response.status();
        let bytes = response.bytes().await.unwrap();
        assert!(
            status.is_success(),
            "{status}: {}",
            String::from_utf8_lossy(&bytes)
        );
        serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
    }

    pub(super) async fn tool(&self, name: &str, arguments: Value) -> Value {
        let response = self
            .rpc(
                "tools/call",
                serde_json::json!({"name":name,"arguments":arguments}),
            )
            .await;
        assert!(response["error"].is_null(), "{response}");
        response["result"]["structuredContent"].clone()
    }

    pub(super) async fn read(&self, reference: &str) -> Value {
        self.tool("velune_read", serde_json::json!({"ref":reference}))
            .await
    }
    pub(super) async fn start(&self, target: Value, text: &str, key: &str) -> Value {
        self.tool(
            "velune_submit",
            serde_json::json!({"target":target,"input":{"text":text},"idempotency_key":key}),
        )
        .await
    }
    pub(super) async fn inbox(&self, cursor: Option<&str>, limit: usize) -> Value {
        self.tool(
            "velune_read",
            serde_json::json!({"ref":velune_mcp::INBOX_REF,"cursor":cursor,"limit":limit}),
        )
        .await
    }
    pub(super) fn native_starts(&self) -> Vec<Value> {
        fs::read_to_string(self.fixture.0.join("mcp-turns.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
    pub(super) fn wake_count(&self) -> usize {
        self.native_starts()
            .into_iter()
            .filter(|start| {
                start["thread"] == self.native_id
                    && start["text"]
                        .as_str()
                        .unwrap()
                        .contains("【Velune 协作通知】")
            })
            .count()
    }
}

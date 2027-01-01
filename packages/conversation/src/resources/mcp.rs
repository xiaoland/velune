use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, fmt};

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "transport", rename_all = "camelCase")]
pub enum McpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: Option<String>,
    },
    Http {
        url: String,
        headers: BTreeMap<String, String>,
    },
}

impl fmt::Debug for McpTransport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("McpTransport([redacted])")
    }
}

// External MCP snippets (editor and agent files) omit the internal transport tag.
// Keep product-specific fields such as timeout units with the importing adapter.
#[derive(Deserialize)]
struct Declaration {
    command: Option<String>,
    url: Option<String>,
    args: Option<Vec<String>>,
    env: Option<BTreeMap<String, String>>,
    cwd: Option<String>,
    #[serde(alias = "http_headers")]
    headers: Option<BTreeMap<String, String>>,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(flatten)]
    other: BTreeMap<String, serde::de::IgnoredAny>,
}

impl McpTransport {
    pub fn from_declaration(
        object: Map<String, Value>,
    ) -> Result<(Self, Vec<String>), &'static str> {
        // Never include serde's input-dependent error text: it can contain a secret.
        let d: Declaration = serde_json::from_value(Value::Object(object)).map_err(
            |_| "MCP 的命令、参数、环境变量和请求头应使用文本。请检查字段类型和重复的请求头。",
        )?;
        let mut ignored: Vec<_> = d.other.into_keys().collect();
        let transport = match (d.command, d.url) {
            (Some(command), None)
                if d.headers.is_none()
                    && !matches!(d.kind.as_deref(), Some("http" | "sse" | "streamable-http")) =>
            {
                Self::Stdio {
                    command,
                    args: d.args.unwrap_or_default(),
                    env: d.env.unwrap_or_default(),
                    cwd: d.cwd,
                }
            }
            (None, Some(url))
                if d.args.is_none()
                    && d.env.is_none()
                    && d.cwd.is_none()
                    && d.kind.as_deref() != Some("stdio") =>
            {
                Self::Http {
                    url,
                    headers: d.headers.unwrap_or_default(),
                }
            }
            (None, None) => return Err("需要 command（本地进程）或 url（HTTP）。"),
            _ => return Err("MCP 本地进程和 HTTP 的配置字段不能混用。"),
        };
        if let Some(kind) = d.kind.as_deref()
            && !matches!(kind, "http" | "stdio" | "streamable-http")
        {
            ignored.push("type".into());
            ignored.sort();
        }
        Ok((transport, ignored))
    }
}

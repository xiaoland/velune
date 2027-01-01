//! MCP 服务器在编辑器中的 JSON 形式。三端共用这一份解析与序列化，避免各自维护字段规则。

use super::TemplateMcpTransport;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct McpJsonImport {
    /// 外层 `mcpServers` 包装里的服务器名。
    pub name: Option<String>,
    pub transport: TemplateMcpTransport,
    pub timeout_seconds: Option<u32>,
    /// 没有对应位置、会被丢弃的字段名。
    pub ignored: Vec<String>,
}

use velune_conversation::resources::McpTransport;

impl From<McpTransport> for TemplateMcpTransport {
    fn from(value: McpTransport) -> Self {
        match value {
            McpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => Self::Stdio {
                command,
                args,
                env,
                cwd,
            },
            McpTransport::Http { url, headers } => Self::Http { url, headers },
        }
    }
}

impl From<TemplateMcpTransport> for McpTransport {
    fn from(value: TemplateMcpTransport) -> Self {
        match value {
            TemplateMcpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => Self::Stdio {
                command,
                args,
                env,
                cwd,
            },
            TemplateMcpTransport::Http { url, headers } => Self::Http { url, headers },
        }
    }
}

pub fn mcp_to_json(transport: &TemplateMcpTransport, timeout_seconds: Option<u32>) -> String {
    let mut object = Map::new();
    let strings = |map: &BTreeMap<String, String>| {
        Value::Object(
            map.iter()
                .filter(|(key, _)| !key.is_empty())
                .map(|(key, value)| (key.clone(), Value::String(value.clone())))
                .collect(),
        )
    };
    match transport {
        TemplateMcpTransport::Http { url, headers } => {
            object.insert("url".into(), url.clone().into());
            if headers.keys().any(|key| !key.is_empty()) {
                object.insert("headers".into(), strings(headers));
            }
        }
        TemplateMcpTransport::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            object.insert("command".into(), command.clone().into());
            if !args.is_empty() {
                object.insert("args".into(), args.clone().into());
            }
            if env.keys().any(|key| !key.is_empty()) {
                object.insert("env".into(), strings(env));
            }
            if let Some(cwd) = cwd.as_ref().filter(|cwd| !cwd.is_empty()) {
                object.insert("cwd".into(), cwd.clone().into());
            }
        }
    }
    if let Some(seconds) = timeout_seconds {
        object.insert("timeoutSeconds".into(), seconds.into());
    }
    serde_json::to_string_pretty(&Value::Object(object)).unwrap_or_default()
}

pub fn mcp_from_json(text: &str) -> Result<McpJsonImport, String> {
    let Value::Object(mut root) =
        serde_json::from_str(text).map_err(|_| "需要一个 JSON 对象。".to_owned())?
    else {
        return Err("需要一个 JSON 对象。".into());
    };
    let (name, mut object) = match root.remove("mcpServers") {
        Some(Value::Object(servers)) if servers.len() == 1 => {
            let Some((name, Value::Object(server))) = servers.into_iter().next() else {
                return Err("mcpServers 中应只有一个服务器。".into());
            };
            (Some(name), server)
        }
        Some(_) => return Err("mcpServers 中应只有一个服务器。".into()),
        None => (None, root),
    };
    let timeout_seconds = object
        .remove("timeoutSeconds")
        .filter(|v| !v.is_null())
        .map(serde_json::from_value::<u32>)
        .transpose()
        .map_err(|_| "MCP 超时时间无效。")?;
    let (transport, ignored) = McpTransport::from_declaration(object)?;
    Ok(McpJsonImport {
        name,
        transport: transport.into(),
        timeout_seconds,
        ignored,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapper_supplies_the_name_and_keeps_the_transport() {
        let imported = mcp_from_json(
            r#"{"mcpServers":{"docs":{"url":"https://example.test/mcp","http_headers":{"A":"b"},"timeoutSeconds":30,"oauth":{}}}}"#,
        )
        .unwrap();
        assert_eq!(imported.name.as_deref(), Some("docs"));
        assert_eq!(imported.timeout_seconds, Some(30));
        assert_eq!(imported.ignored, ["oauth"]);
        assert_eq!(
            imported.transport,
            TemplateMcpTransport::Http {
                url: "https://example.test/mcp".into(),
                headers: [("A".to_owned(), "b".to_owned())].into(),
            }
        );
    }

    #[test]
    fn a_wrapper_with_two_servers_is_refused_instead_of_picking_one() {
        let error = mcp_from_json(r#"{"mcpServers":{"a":{"url":"u"},"b":{"url":"u"}}}"#);
        assert_eq!(error.unwrap_err(), "mcpServers 中应只有一个服务器。");
        assert!(mcp_from_json(r#"{"args":[]}"#).is_err());
    }

    #[test]
    fn never_drop_invalid_arguments_or_choose_between_conflicting_transports() {
        for text in [
            r#"{"command":"run","args":["--dir",42,"next"]}"#,
            r#"{"command":"run","env":{"TOKEN":["secret"]}}"#,
            r#"{"command":"run","url":"https://host"}"#,
            r#"{"url":"https://host","headers":{},"http_headers":{"token":"secret"}}"#,
            r#"{"url":"https://host","timeoutSeconds":4294967296}"#,
            r#"{"url":"https://host","type":"stdio"}"#,
        ] {
            assert!(!mcp_from_json(text).unwrap_err().contains("secret"));
        }
    }

    #[test]
    fn round_trip_preserves_stdio_fields() {
        let transport = TemplateMcpTransport::Stdio {
            command: "npx".into(),
            args: vec!["-y".into(), "pkg".into()],
            env: [("K".to_owned(), "v".to_owned())].into(),
            cwd: Some("/tmp".into()),
        };
        let text = mcp_to_json(&transport, Some(9));
        let back = mcp_from_json(&text).unwrap();
        assert_eq!((back.transport, back.timeout_seconds), (transport, Some(9)));
        assert!(back.ignored.is_empty() && back.name.is_none());
    }
}

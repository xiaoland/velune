//! Claude 在 system/init 里报告的、本次会话真正加载的资源，供「应加载 vs 实际加载」核对。

use super::{NativeSession, Value};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReportedNames {
    pub mcp_servers: Vec<String>,
    pub skills: Vec<String>,
    pub commands: Vec<String>,
    pub agents: Vec<String>,
}

/// 叠加层里的插件会给名字加 "插件名:" 前缀，核对时只比较末段。
fn names(value: &Value) -> Vec<String> {
    let mut found: Vec<String> = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().or_else(|| item["name"].as_str()))
        .map(|name| name.rsplit(':').next().unwrap_or(name).to_owned())
        .collect();
    found.sort();
    found.dedup();
    found
}

impl ReportedNames {
    pub(super) fn from_init(record: &Value) -> Self {
        let servers = record["mcp_servers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|server| server["status"].as_str() != Some("failed"))
            .cloned()
            .collect::<Vec<_>>();
        Self {
            mcp_servers: names(&Value::Array(servers)),
            skills: names(&record["skills"]),
            commands: names(&record["slash_commands"]),
            agents: names(&record["agents"]),
        }
    }
}

impl NativeSession {
    pub(super) fn claude_observe_record(&mut self, record: &Value) {
        self.claude_background_record(record);
        self.claude_observe_composed_acceptance(record);
        if record["type"] == "system" && record["subtype"] == "init" {
            self.reported = Some(ReportedNames::from_init(record));
        }
    }

    /// 代理自己报告的已加载资源；还没收到 init，或该代理不上报时为空。
    pub fn reported_resources(&self) -> Option<&ReportedNames> {
        self.reported.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn init_names_drop_plugin_prefixes_and_failed_servers() {
        let reported = ReportedNames::from_init(&json!({
            "type": "system", "subtype": "init",
            "mcp_servers": [{"name": "ok", "status": "connected"}, {"name": "bad", "status": "failed"}],
            "skills": ["velune-session:review", "plain"],
            "slash_commands": ["velune-session:ship", "compact"],
            "agents": ["Explore"],
        }));
        assert_eq!(reported.mcp_servers, ["ok"]);
        assert_eq!(reported.skills, ["plain", "review"]);
        assert_eq!(reported.commands, ["compact", "ship"]);
        assert_eq!(reported.agents, ["Explore"]);
    }
}

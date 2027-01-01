use super::*;

/// Summarize the actual tools/list response, including extensions at this entry.
pub fn connection_report(entry: &str, version: &str, protocol: Value, tools: &[Value]) -> Value {
    let mut names = Vec::new();
    let mut actions = serde_json::Map::new();
    for tool in tools {
        let Some(name) = tool["name"].as_str() else {
            continue;
        };
        names.push(name);
        if let Some(branches) = tool["inputSchema"]["oneOf"].as_array() {
            let choices: Vec<_> = branches
                .iter()
                .filter_map(|branch| branch["properties"]["action"]["const"].as_str())
                .collect();
            if !choices.is_empty() {
                actions.insert(name.to_owned(), json!(choices));
            }
        }
    }
    json!({"ref":CONNECTION_REF, "entry":entry, "server_version":version,
           "protocol_version":protocol, "tools":names, "actions":actions,
           "hint":"这是当前入口声明的能力，操作仍受授权限制。若客户端缺少这里的工具或动作，请刷新工具列表或重新连接。"})
}

pub(super) fn read(
    backend: &impl Backend,
    request: &Read,
    context: &RequestContext<RoleServer>,
) -> Result {
    if request.device.is_some()
        || request.view.is_some()
        || request.cursor.is_some()
        || request.limit.is_some()
    {
        return Err(Error::new(
            Code::InvalidArgument,
            "连接信息属于当前入口，只需传 ref",
        ));
    }
    let tools = backend.router().list_all();
    let catalog = tools.iter().map(|t| json!(t)).collect::<Vec<_>>();
    Ok(connection_report(
        backend.entry(),
        VERSION,
        json!(context.protocol_version()),
        &catalog,
    ))
}

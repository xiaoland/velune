use super::*;
use std::collections::BTreeMap;
use velune_mcp::{Find, FindKind, server::local::Environments};

impl Handler {
    pub(super) async fn find_environments(
        &self,
        query: Environments,
        context: &RequestContext<RoleServer>,
    ) -> McpResult {
        velune_mcp::page_limit(query.limit)?;
        let mut devices = Vec::new();
        if let Some(device) = query.device {
            devices.push(json!({"device_id":device}));
        } else {
            let mut cursor = None;
            loop {
                let find = Find {
                    kind: FindKind::Devices,
                    device: None,
                    parent: None,
                    filters: None,
                    limit: Some(100),
                    cursor,
                };
                let mut page = self
                    .post(Operation::Core(Box::new(McpRequest::Find(find))), context)
                    .await?;
                if let Some(items) = page["items"].as_array_mut() {
                    devices.append(items);
                }
                cursor = page["next_cursor"].as_str().map(str::to_owned);
                if cursor.is_none() {
                    break;
                }
            }
        }

        // Queue all nodes first. An unreachable peer costs at most one shared deadline.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut pending = Vec::new();
        for node in devices {
            if let Some(device) = node["device_id"].as_str() {
                let operation = Operation::EnvironmentPaths {
                    device: device.to_owned(),
                };
                pending.push((node, self.enqueue(operation, context)?));
            }
        }
        let mut groups = BTreeMap::<String, Vec<Value>>::new();
        let mut unavailable = Vec::new();
        let mut unidentified = Vec::new();
        for (node, answer) in pending {
            let Ok(Ok(Ok(Value::Array(paths)))) = tokio::time::timeout_at(deadline, answer).await
            else {
                unavailable.push(node);
                continue;
            };
            for mut path in paths {
                if let Some(name) = node.get("name") {
                    path["device_name"] = name.clone();
                }
                match path
                    .as_object_mut()
                    .and_then(|o| o.remove("environment_id"))
                {
                    Some(Value::String(id)) => groups.entry(id).or_default().push(path),
                    _ => unidentified.push(path),
                }
            }
        }
        let items = groups
            .into_iter()
            .map(|(id, paths)| json!({"environment_id":id,"paths":paths}))
            .collect();
        let mut reply =
            super::super::operations::page(items, query.cursor.as_deref(), query.limit)?;
        reply["unidentified"] = json!(unidentified);
        reply["unavailable"] = json!(unavailable);
        Ok(reply)
    }
}

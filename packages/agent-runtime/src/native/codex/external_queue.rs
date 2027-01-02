use super::*;
use sha2::{Digest, Sha256};
use velune_conversation::{QueueSteerAvailability, QueuedMessage};

pub struct ExternalQueueReceipt {
    pub queue_id: String,
    pub pending: Option<QueuedMessage>,
}

fn list_queue(rpc: &mut rpc::RpcClient, thread: &str) -> Result<Vec<QueuedMessage>> {
    let mut cursor = Value::Null;
    let mut result = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut cursors = std::collections::BTreeSet::new();
    loop {
        let reply = rpc.request(
            "thread/queue/list",
            &json!({"threadId":thread,"cursor":cursor}),
        )?;
        let entries = reply["data"]
            .as_array()
            .ok_or_else(|| Error::new("Codex 返回无效的队列列表"))?;
        for entry in entries {
            let message = queued_message(entry)?;
            if !seen.insert(message.id.clone()) {
                return Err(Error::new("Codex 队列返回重复编号"));
            }
            result.push(message);
        }
        match reply["nextCursor"].as_str() {
            None => return Ok(result),
            Some(next) if !cursors.insert(next.to_owned()) => {
                return Err(Error::new("Codex 队列分页未前进"));
            }
            Some(next) => cursor = json!(next),
        }
    }
}

fn receipt(message: QueuedMessage) -> ExternalQueueReceipt {
    ExternalQueueReceipt {
        queue_id: message.id.clone(),
        pending: Some(message),
    }
}

fn receipt_path(
    execution: &crate::execution::ExecutionTarget,
    home: &Path,
    thread: &str,
    submission: &str,
) -> PathBuf {
    let key = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(thread, submission)).expect("submission identity"))
    );
    execution.join_path(
        home,
        format!("velune-external-queue-receipts/{key}.json").as_ref(),
    )
}

/// Check the claim even after a different writer takes over the conversation.
pub fn previous_external_submission(
    target: &crate::control::Target,
    submission: &str,
) -> Result<Option<String>> {
    let path = receipt_path(
        &target.execution,
        &target.agent_dir,
        &target.native_id,
        submission,
    );
    if !target
        .execution
        .path_exists(&path)
        .map_err(|err| Error::new(err.to_string()))?
    {
        return Ok(None);
    }
    let bytes = target
        .execution
        .read_file(&path)
        .map_err(|err| Error::new(err.to_string()))?;
    let record: Value =
        serde_json::from_slice(&bytes).map_err(|err| Error::new(err.to_string()))?;
    if let Some(reason) = record["rejected"].as_str() {
        return Err(Error::with_code(reason, "external_queue_rejected"));
    }
    record["queueId"]
        .as_str()
        .map(|id| Some(id.to_owned()))
        .ok_or_else(|| {
            Error::with_code(
                "此提交此前已尝试发送，尚无法确认是否被持有方执行，请核对历史和队列",
                "delivery_unknown",
            )
        })
}

fn claim_submission(
    config: &crate::history::HistoryConfig,
    thread: &str,
    submission: &str,
    input: &[Value],
) -> Result<(PathBuf, bool, Value)> {
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(input).map_err(|error| Error::new(error.to_string()))?)
    );
    let path = receipt_path(&config.execution, &config.home, thread, submission);
    let command = config.execution.python_helper(
        "external_queue_claim.py",
        include_str!("../../../resources/external_queue_claim.py"),
    );
    let data = config
        .execution
        .probe_output(
            command,
            Some(
                serde_json::to_vec(&json!({"path":path,"record":{"input":digest}}))
                    .map_err(|error| Error::new(error.to_string()))?,
            ),
            config.os_home.as_deref(),
            &crate::probe::ProbeBudget::new(std::time::Duration::from_secs(5)),
        )
        .map_err(|error| Error::new(error.to_string()))?;
    let reply: Value =
        serde_json::from_slice(&data).map_err(|error| Error::new(error.to_string()))?;
    if reply["record"]["input"].as_str() != Some(&digest) {
        return Err(Error::new("同一个提交编号已经用于不同的输入"));
    }
    Ok((
        path,
        reply["created"].as_bool() == Some(true),
        reply["record"].clone(),
    ))
}

fn save_receipt(
    config: &crate::history::HistoryConfig,
    path: &Path,
    mut record: Value,
    queue_id: &str,
) -> Result<()> {
    record["queueId"] = json!(queue_id);
    save_record(config, path, &record)
}

fn save_record(config: &crate::history::HistoryConfig, path: &Path, record: &Value) -> Result<()> {
    config
        .execution
        .write_file_atomic(
            path,
            &serde_json::to_vec(record).map_err(|error| Error::new(error.to_string()))?,
        )
        .map_err(|error| Error::new(error.to_string()))
}

fn historical_submission(
    rpc: &mut rpc::RpcClient,
    thread: &str,
    submission: &str,
) -> Result<Option<String>> {
    let mut cursor = Value::Null;
    let mut seen = std::collections::BTreeSet::new();
    loop {
        let reply = rpc.request(
            "thread/items/list",
            &json!({"threadId":thread,"limit":100,"sortDirection":"desc","cursor":cursor}),
        )?;
        let data = reply["data"]
            .as_array()
            .ok_or_else(|| Error::new("无法核对已执行的排队输入"))?;
        for item in data {
            let item = item.get("item").unwrap_or(item);
            if item["type"] == "userMessage" && item["clientId"].as_str() == Some(submission) {
                return Ok(item["id"].as_str().map(str::to_owned));
            }
        }
        let Some(next) = reply["nextCursor"].as_str() else {
            return Ok(None);
        };
        if !seen.insert(next.to_owned()) {
            return Err(Error::new("历史分页未前进"));
        }
        cursor = json!(next);
    }
}

pub fn submit_external_queue(
    config: &crate::history::HistoryConfig,
    thread: &str,
    submission: &str,
    input: &crate::TurnInput,
) -> Result<ExternalQueueReceipt> {
    if submission.trim().is_empty() {
        return Err(Error::new("排队输入缺少提交编号"));
    }
    let input = codex_input(input);
    if input.is_empty() {
        return Err(Error::new("请输入消息正文"));
    }
    let mut rpc = history_client_at(config)?;
    let (path, created, mut record) = claim_submission(config, thread, submission, &input)?;
    if !created {
        if let Some(reason) = record["rejected"].as_str() {
            return Err(Error::with_code(reason, "external_queue_rejected"));
        }
        let queue = list_queue(&mut rpc, thread);
        if let Some(message) = queue
            .as_ref()
            .ok()
            .into_iter()
            .flatten()
            .find(|item| item.submission_id.as_deref() == Some(submission))
            .cloned()
        {
            let _ = save_receipt(config, &path, record, &message.id);
            return Ok(receipt(message));
        }
        if let Some(queue_id) = record["queueId"].as_str() {
            return Ok(ExternalQueueReceipt {
                queue_id: queue_id.to_owned(),
                pending: None,
            });
        }
        queue?;
        if let Some(id) = historical_submission(&mut rpc, thread, submission)? {
            let queue_id = format!("codex-submitted:{id}");
            let _ = save_receipt(config, &path, record, &queue_id);
            return Ok(ExternalQueueReceipt {
                queue_id,
                pending: None,
            });
        }
        return Err(Error::with_code(
            "此提交此前已尝试发送，尚无法确认是否被持有方执行，请核对历史和队列",
            "delivery_unknown",
        ));
    }
    let reply = rpc
        .request_classified(
            "thread/queue/add",
            &json!({"threadId":thread,"clientUserMessageId":submission,"input":input}),
            |error| {
                Some(if error["code"].as_i64() == Some(-32601) {
                    "external_queue_unsupported"
                } else {
                    "external_queue_rejected"
                })
            },
        )
        .map_err(|error| {
            if matches!(
                error.code(),
                "external_queue_unsupported" | "external_queue_rejected"
            ) {
                record["rejected"] = json!(error.to_string());
                let _ = save_record(config, &path, &record);
                error
            } else {
                Error::with_code(format!("排队发送结果未知：{error}"), "delivery_unknown")
            }
        })?;
    let message = accepted_message(&reply["queuedSubmission"], submission).map_err(|error| {
        Error::with_code(format!("排队发送结果未知：{error}"), "delivery_unknown")
    })?;
    if let Err(error) = save_receipt(config, &path, record, &message.id) {
        tracing::warn!(target: "velune_agent_runtime", event = "external_queue_receipt_save_failed", code = error.code());
    }
    Ok(receipt(message))
}

fn accepted_message(item: &Value, submission: &str) -> Result<QueuedMessage> {
    let message = queued_message(item)?;
    if message.submission_id.as_deref() != Some(submission) {
        return Err(Error::with_code(
            "Codex 排队回执中的提交编号不一致，请核对队列",
            "delivery_unknown",
        ));
    }
    Ok(message)
}

fn queued_message(item: &Value) -> Result<QueuedMessage> {
    let id = item["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Error::new("Codex 排队消息缺少编号"))?;
    let submission = item["clientUserMessageId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| Error::new("Codex 排队消息缺少提交编号"))?;
    let input = item["input"]
        .as_array()
        .ok_or_else(|| Error::new("Codex 排队消息缺少输入"))?;
    let text = input
        .iter()
        .filter_map(|item| {
            (item["type"] == "text")
                .then(|| item["text"].as_str())
                .flatten()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (body, files) = velune_conversation::attachment_list::split(&text);
    let attachments = files
        .into_iter()
        .map(|path| path.into_owned())
        .chain(
            input
                .iter()
                .filter_map(|item| {
                    item["path"]
                        .as_str()
                        .or_else(|| item["url"].as_str())
                        .or_else(|| item["fileId"].as_str())
                })
                .map(str::to_owned),
        )
        .collect();
    Ok(QueuedMessage {
        id: format!("codex-queued:{id}"),
        submission_id: Some(submission.into()),
        text: body.to_owned(),
        attachments,
        edit_context: None,
        operation_id: None,
        steer_availability: Some(QueueSteerAvailability::NativeUnsupported),
        pending_steer: false,
        delivery_locked: false,
        actions: Default::default(),
    })
}

pub(super) fn stored_queued_message(row: &Value) -> Result<QueuedMessage> {
    let payload = &row["payload"]["UserInput"];
    queued_message(&json!({
        "id": row["id"],
        "clientUserMessageId": payload["client_id"],
        "input": payload["content"],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_queue_retains_native_and_client_identity() {
        let item = json!({"id":"native-q", "clientUserMessageId":"submission-1", "input":[
            {"type":"text", "text":"hello"}, {"type":"localImage", "path":"/shared/a.png"}
        ]});
        let item = queued_message(&item).unwrap();
        assert_eq!(item.id, "codex-queued:native-q");
        assert_eq!(item.submission_id.as_deref(), Some("submission-1"));
        assert_eq!(item.text, "hello");
        assert_eq!(item.attachments, ["/shared/a.png"]);
        assert!(item.edit_context.is_none());
    }

    #[test]
    fn external_queue_reads_native_sqlite_payload_without_rpc() {
        // Actual queue_1.sqlite payload emitted by thread/queue/add.
        let row = json!({"id":"native-q", "payload":{"UserInput":{
            "client_id":"submission-1", "content":[
                {"type":"text", "text":"hello", "text_elements":[]},
                {"type":"local_image", "path":"/shared/a.png"}
            ]
        }}});
        let item = stored_queued_message(&row).unwrap();
        assert_eq!(item.id, "codex-queued:native-q");
        assert_eq!(item.submission_id.as_deref(), Some("submission-1"));
        assert_eq!(item.text, "hello");
        assert_eq!(item.attachments, ["/shared/a.png"]);
    }

    #[test]
    fn external_queue_receipt_must_match_original_submission() {
        let item = json!({"id":"native-q", "clientUserMessageId":"different", "input":[]});
        assert!(accepted_message(&item, "submission-1").is_err());
    }
    #[cfg(unix)]
    #[test]
    fn external_queue_retries_do_not_send_a_second_native_add() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let root = velune_test_support::TempRoot::new("external-queue-retry");
        let binary = root.join("codex");
        fs::write(&binary, r#"#!/usr/bin/python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
if "--version" in sys.argv:
    print("codex-cli 0.180.0")
    raise SystemExit(0)
for line in sys.stdin:
    req = json.loads(line)
    if "id" not in req:
        continue
    method = req["method"]
    params = req.get("params", {})
    if method == "initialize":
        out = {}
    elif method == "thread/queue/add":
        assert params["clientUserMessageId"] == "submit-1"
        assert list(sorted(params)) == ["clientUserMessageId","input","threadId"]
        with (root/"adds").open("a") as file:
            file.write("add\n")
        message = {"id":"native-q","clientUserMessageId":params["clientUserMessageId"],"input":params["input"]}
        (root/"queued").write_text(json.dumps(message))
        out = {"queuedSubmission":message}
    elif method == "thread/queue/list":
        pending = root/"queued"
        out = {"data":[json.loads(pending.read_text())] if pending.exists() else [],"nextCursor":None}
    else:
        raise AssertionError(method)
    print(json.dumps({"jsonrpc":"2.0","id":req["id"],"result":out}),flush=True)
"#).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let target = crate::control::Target {
            execution: crate::execution::ExecutionTarget::Local,
            os_home: Some(root.to_path_buf()),
            agent_dir: root.to_path_buf(),
            native_id: "a".into(),
            probe: crate::control::Probe::CodexQueue,
        };
        let owner = crate::control::Owner {
            pid: 42,
            uid: 501,
            start: "synthetic".into(),
            start_unix_ms: None,
            state_db: None,
            queue_db: None,
            binary,
            name: "Codex".into(),
            sockets: vec![],
            locks: vec![],
        };
        let config = target.queue_config(&owner);
        let input = crate::TurnInput {
            text: "queued".into(),
            effort: Some("high".into()),
            permission_mode: Some("full".into()),
            images: vec![],
        };
        let first = submit_external_queue(&config, "a", "submit-1", &input).unwrap();
        let retry = submit_external_queue(&config, "a", "submit-1", &input).unwrap();
        assert_eq!(first.queue_id, retry.queue_id);
        assert!(retry.pending.is_some());
        fs::remove_file(root.join("queued")).unwrap();
        let executed = submit_external_queue(&config, "a", "submit-1", &input).unwrap();
        assert_eq!(executed.queue_id, first.queue_id);
        assert!(executed.pending.is_none());
        assert_eq!(
            previous_external_submission(&target, "submit-1").unwrap(),
            Some(first.queue_id)
        );
        assert_eq!(fs::read_to_string(root.join("adds")).unwrap(), "add\n");
    }
}

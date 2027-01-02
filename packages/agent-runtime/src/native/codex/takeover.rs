use super::*;
use crate::control::{Observation, Owner, Target};
use crate::probe::ProbeBudget;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};
use velune_conversation::{
    LocalizedText, TakeoverAvailability, TakeoverConfirmation, TakeoverMethod,
};

mod disk;

const UNREACHABLE: &str = "无法连接持有方 Codex 并确认其会话状态";
const THREAD_SOURCES: &[&str] = &[
    "cli",
    "vscode",
    "exec",
    "appServer",
    "subAgent",
    "subAgentReview",
    "subAgentCompact",
    "subAgentThreadSpawn",
    "subAgentOther",
    "unknown",
];

struct LoadedThread {
    status: String,
    parent: Option<String>,
}

fn owner_client(target: &Target, owner: &Owner, budget: &ProbeBudget) -> Result<rpc::RpcClient> {
    for socket in &owner.sockets {
        if budget.finished() {
            break;
        }
        let mut command = target.execution.python_helper(
            "codex_socket_rpc.py",
            include_str!("../../../resources/codex_socket_rpc.py"),
        );
        command.command.arg(socket);
        let Ok(mut rpc) = rpc::RpcClient::spawn_with_settings(
            command,
            &target.execution,
            target.os_home.as_deref(),
            &Default::default(),
        ) else {
            continue;
        };
        let response = rpc.read_within("initialize", &json!({"clientInfo":{"name":"velune","version":"0.1.0"},"capabilities":{"experimentalApi":true}}), budget.remaining().min(Duration::from_secs(2)));
        if let Ok(reply) = response
            && reply["codexHome"]
                .as_str()
                .is_some_and(|home| Path::new(home) == target.agent_dir)
            && rpc.notify("initialized", &json!({})).is_ok()
            && let Ok(threads) = list_with_budget(&mut rpc, "thread/loaded/list", json!({}), budget)
            && threads
                .iter()
                .any(|id| id.as_str() == Some(&target.native_id))
        {
            return Ok(rpc);
        }
    }
    Err(Error::new(UNREACHABLE))
}

fn list(rpc: &mut rpc::RpcClient, method: &str, params: Value) -> Result<Vec<Value>> {
    list_with_budget(rpc, method, params, &ProbeBudget::new(rpc::CONTROL_TIMEOUT))
}

fn list_with_budget(
    rpc: &mut rpc::RpcClient,
    method: &str,
    mut params: Value,
    budget: &ProbeBudget,
) -> Result<Vec<Value>> {
    let mut entries = Vec::new();
    let mut cursors = BTreeSet::new();
    loop {
        if budget.finished() {
            return Err(Error::new("会话状态核对超时"));
        }
        let reply = rpc.read_within(method, &params, budget.remaining())?;
        entries.extend(
            reply["data"]
                .as_array()
                .ok_or_else(|| Error::new("持有方返回未知的会话列表"))?
                .iter()
                .cloned(),
        );
        let Some(next) = reply["nextCursor"].as_str() else {
            return Ok(entries);
        };
        if !cursors.insert(next.to_owned()) {
            return Err(Error::new("持有方会话分页未前进"));
        }
        params["cursor"] = json!(next);
    }
}

fn waiting_queue(rpc: &mut rpc::RpcClient, id: &str, budget: &ProbeBudget) -> Result<bool> {
    let reply = rpc.read_classified_within(
        "thread/queue/list",
        &json!({"threadId":id,"limit":1}),
        budget.remaining(),
        |error| (error["code"].as_i64() == Some(-32601)).then_some("external_queue_unsupported"),
    );
    match reply {
        Ok(reply) => reply["data"]
            .as_array()
            .map(|items| !items.is_empty())
            .ok_or_else(|| Error::new("无法确认会话队列状态")),
        Err(error) if error.code() == "external_queue_unsupported" => Ok(false),
        Err(error) => Err(error),
    }
}

fn loaded_threads(rpc: &mut rpc::RpcClient) -> Result<BTreeMap<String, LoadedThread>> {
    loaded_threads_with_budget(rpc, &ProbeBudget::new(rpc::CONTROL_TIMEOUT))
}

fn loaded_threads_with_budget(
    rpc: &mut rpc::RpcClient,
    budget: &ProbeBudget,
) -> Result<BTreeMap<String, LoadedThread>> {
    let mut result = BTreeMap::new();
    for id in list_with_budget(rpc, "thread/loaded/list", json!({}), budget)? {
        if budget.finished() {
            return Err(Error::new("会话状态核对超时"));
        }
        let id = id
            .as_str()
            .ok_or_else(|| Error::new("持有方返回未知会话编号"))?;
        let read = rpc.read_within(
            "thread/read",
            &json!({"threadId":id,"includeTurns":false}),
            budget.remaining(),
        )?;
        let thread = &read["thread"];
        if thread["id"].as_str() != Some(id) {
            return Err(Error::new("持有方返回不同的会话"));
        }
        let mut status = thread["status"]["type"]
            .as_str()
            .unwrap_or("unknown")
            .to_owned();
        if status == "idle" && waiting_queue(rpc, id, budget)? {
            status = "queued".into();
        }
        result.insert(
            id.into(),
            LoadedThread {
                status,
                parent: thread["parentThreadId"].as_str().map(str::to_owned),
            },
        );
    }
    Ok(result)
}

fn descendant(threads: &BTreeMap<String, LoadedThread>, id: &str, root: &str) -> bool {
    let mut current = id;
    let mut seen = BTreeSet::new();
    while seen.insert(current) {
        if current == root {
            return true;
        }
        let Some(parent) = threads
            .get(current)
            .and_then(|thread| thread.parent.as_deref())
        else {
            break;
        };
        current = parent;
    }
    false
}

struct Eligibility {
    session_unavailable_reason: Option<String>,
    process_unavailable_reason: Option<String>,
    other_sessions: Option<u32>,
    busy_reason: Option<&'static str>,
}

const RUNNING: &str = "持有方仍有会话正在运行，请等执行结束后接管。";
const QUEUED: &str = "持有方仍有消息等待执行，请等执行结束后接管。";
const UNKNOWN: &str = "暂时无法确认持有方已空闲，请稍后重试。";
const TIMED_OUT: &str = crate::control::CONTROL_STATUS_TIMEOUT;

fn eligibility(
    target: &Target,
    owner: &Owner,
    threads: &BTreeMap<String, LoadedThread>,
) -> Eligibility {
    let target_idle = threads
        .get(&target.native_id)
        .is_some_and(|thread| thread.status == "idle");
    let descendants_idle = threads
        .iter()
        .filter(|(id, _)| descendant(threads, id, &target.native_id))
        .all(|(_, thread)| thread.status == "idle");
    let session = if !target_idle || !descendants_idle {
        Some("会话或其子代理正在运行、有待执行消息，或无法确认空闲".into())
    } else {
        None
    };
    let expected: BTreeSet<_> = threads
        .keys()
        .map(|id| {
            target.execution.join_path(
                &target.agent_dir,
                format!("thread-writer-locks/{id}.lock").as_ref(),
            )
        })
        .collect();
    let actual: BTreeSet<_> = owner.locks.iter().cloned().collect();
    let same_locks = !actual.is_empty()
        && actual.is_subset(&expected)
        && target
            .lock_path()
            .is_some_and(|lock| actual.contains(&lock));
    let process = if !same_locks {
        Some("无法确认持有进程的全部会话".into())
    } else if !target_idle || threads.values().any(|thread| thread.status != "idle") {
        Some("持有进程有会话正在运行、有待执行消息，或无法确认空闲".into())
    } else {
        None
    };
    let busy_reason = if threads.values().any(|thread| thread.status == "active") {
        Some(RUNNING)
    } else if threads.values().any(|thread| thread.status == "queued") {
        Some(QUEUED)
    } else {
        None
    };
    Eligibility {
        session_unavailable_reason: session,
        process_unavailable_reason: process,
        other_sessions: same_locks.then(|| actual.len().saturating_sub(1) as u32),
        busy_reason,
    }
}

pub(crate) struct ObservedTakeover {
    pub availability: TakeoverAvailability,
    pub history_stamp: Option<String>,
    pub queue: Option<Vec<velune_conversation::QueuedMessage>>,
    pub watch: Option<crate::control::FileWatch>,
}

pub(crate) fn observe_takeover(
    target: &Target,
    owner: &Owner,
    budget: &ProbeBudget,
    prior_timed_out: bool,
    queue: Option<Vec<Value>>,
    before: Option<&crate::control::FileWatch>,
) -> ObservedTakeover {
    let evidence = disk::observe(target, owner, budget, before);
    let queue = queue.and_then(|items| {
        let result = items.iter().map(super::external_queue::stored_queued_message).collect::<Result<Vec<_>>>();
        if result.is_err() {
            tracing::info!(target: "velune_agent_runtime", event = "external_control_probe", stage = "queue_decode", success = false);
        }
        result.ok()
    });
    let (availability, history_stamp) = availability_from_report(
        target,
        owner,
        budget,
        &evidence.report,
        evidence.timed_out || prior_timed_out,
    );
    let watch = if prior_timed_out
        || evidence.timed_out
        || (!owner.sockets.is_empty() && budget.finished())
    {
        None
    } else {
        evidence.watch
    };
    ObservedTakeover {
        availability,
        history_stamp,
        queue,
        watch,
    }
}

fn availability_from_report(
    target: &Target,
    owner: &Owner,
    budget: &ProbeBudget,
    disk_report: &disk::DiskReport,
    disk_timed_out: bool,
) -> (TakeoverAvailability, Option<String>) {
    let started = std::time::Instant::now();
    let result = if owner.sockets.is_empty() {
        Err(Error::new(UNREACHABLE))
    } else {
        owner_client(target, owner, budget)
            .and_then(|mut rpc| loaded_threads_with_budget(&mut rpc, budget))
    };
    tracing::info!(target: "velune_agent_runtime", event = "external_control_probe", stage = "socket",
        skipped = owner.sockets.is_empty(), success = result.is_ok(), elapsed_ms = started.elapsed().as_millis() as u64,
        timed_out = budget.finished() && !owner.sockets.is_empty());
    let mut info = match result {
        Ok(threads) => eligibility(target, owner, &threads),
        Err(error) => Eligibility {
            session_unavailable_reason: Some(error.to_string()),
            process_unavailable_reason: None,
            other_sessions: None,
            busy_reason: None,
        },
    };
    info.process_unavailable_reason = disk_report.reason().or(info.process_unavailable_reason);
    info.other_sessions =
        disk::lock_ids(target, owner).map(|ids| ids.len().saturating_sub(1) as u32);
    let busy_reason = if disk_report.running > 0 {
        Some(RUNNING)
    } else if disk_report.pending > 0 {
        Some(QUEUED)
    } else {
        info.busy_reason
    };
    let method = if info.session_unavailable_reason.is_none() {
        Some(TakeoverMethod::Session)
    } else if info.process_unavailable_reason.is_none() {
        Some(TakeoverMethod::ProcessConfirmed)
    } else {
        None
    };
    let unavailable = if disk_timed_out || (!owner.sockets.is_empty() && budget.finished()) {
        TIMED_OUT
    } else {
        UNKNOWN
    };
    let availability = TakeoverAvailability {
        owner_token: owner.token(),
        unavailable_reason: method
            .is_none()
            .then(|| busy_reason.unwrap_or(unavailable).into()),
        confirmation: (method == Some(TakeoverMethod::ProcessConfirmed))
            .then(|| process_confirmation(&owner.name, info.other_sessions)),
        method,
    };
    (availability, disk_report.history_stamp(&target.native_id))
}

fn process_confirmation(name: &str, other_sessions: Option<u32>) -> TakeoverConfirmation {
    let title = if name == "Codex" {
        LocalizedText::plain("结束 Codex 进程并接管？")
    } else {
        LocalizedText::new("结束 {0} 的 Codex 进程并接管？", [name.to_owned()])
    };
    let mut paragraphs = Vec::new();
    match other_sessions {
        Some(1) => paragraphs.push(LocalizedText::plain("此操作还会释放另外 1 个会话。")),
        Some(count) if count > 1 => paragraphs.push(LocalizedText::new(
            "此操作还会释放另外 {0} 个会话。",
            [count.to_string()],
        )),
        _ => {}
    }
    paragraphs.push(LocalizedText::plain(
        "未发现正在运行的会话。如果还有后台终端或其他后台任务，结束进程可能中断这些工作。",
    ));
    TakeoverConfirmation {
        title,
        paragraphs,
        action: LocalizedText::plain("结束进程并接管"),
    }
}

fn check_available(info: &Eligibility, method: &TakeoverMethod) -> Result<()> {
    let reason = match method {
        TakeoverMethod::Session => &info.session_unavailable_reason,
        TakeoverMethod::ProcessConfirmed => &info.process_unavailable_reason,
    };
    if let Some(reason) = reason {
        return Err(Error::new(reason));
    }
    Ok(())
}

fn latest_turn(rpc: &mut rpc::RpcClient, id: &str) -> Result<Option<(String, String)>> {
    let reply = rpc.request(
        "thread/turns/list",
        &json!({"threadId":id,"limit":1,"sortDirection":"desc","itemsView":"notLoaded"}),
    )?;
    let turns = reply["data"]
        .as_array()
        .ok_or_else(|| Error::new("无法核对最后一轮"))?;
    turns
        .first()
        .map(|turn| {
            Ok((
                turn["id"]
                    .as_str()
                    .ok_or_else(|| Error::new("缺少轮次编号"))?
                    .to_owned(),
                turn["status"]
                    .as_str()
                    .ok_or_else(|| Error::new("缺少轮次状态"))?
                    .to_owned(),
            ))
        })
        .transpose()
}

fn archive_history_changes(
    rpc: &mut rpc::RpcClient,
    id: &str,
    previous: Option<&(String, String)>,
) -> Result<(bool, bool)> {
    let mut cursor = Value::Null;
    let mut cursors = BTreeSet::new();
    let mut turns = Vec::new();
    loop {
        let reply = rpc.request("thread/turns/list", &json!({"threadId":id,"limit":100,"sortDirection":"desc","itemsView":"notLoaded","cursor":cursor}))?;
        let data = reply["data"]
            .as_array()
            .ok_or_else(|| Error::new("无法核对归档后的轮次"))?;
        turns.extend(data.iter().cloned());
        if previous.is_some_and(|(id, _)| data.iter().any(|turn| turn["id"].as_str() == Some(id))) {
            return compare_archive_history(&turns, previous);
        }
        let Some(next) = reply["nextCursor"].as_str() else {
            return compare_archive_history(&turns, previous);
        };
        if !cursors.insert(next.to_owned()) {
            return Err(Error::new("归档后历史轮次分页未前进"));
        }
        cursor = json!(next);
    }
}

fn compare_archive_history(
    turns: &[Value],
    previous: Option<&(String, String)>,
) -> Result<(bool, bool)> {
    let mut changed = false;
    let mut interrupted = false;
    for turn in turns {
        let id = turn["id"]
            .as_str()
            .ok_or_else(|| Error::new("缺少轮次编号"))?;
        let status = turn["status"]
            .as_str()
            .ok_or_else(|| Error::new("缺少轮次状态"))?;
        if let Some((previous_id, previous_status)) = previous
            && id == previous_id
        {
            changed |= status != previous_status;
            interrupted |= status != previous_status && status == "interrupted";
            return Ok((changed, interrupted));
        }
        changed = true;
        interrupted |= status == "interrupted";
    }
    if previous.is_some() {
        return Err(Error::new(
            "归档后无法核对原有最后一轮，会话已恢复未归档状态",
        ));
    }
    Ok((changed, interrupted))
}

fn descendants(rpc: &mut rpc::RpcClient, root: &str, archived: bool) -> Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for item in list(
        rpc,
        "thread/list",
        json!({"ancestorThreadId":root,"archived":archived,"sourceKinds":THREAD_SOURCES,"modelProviders":[]}),
    )? {
        ids.insert(
            item["id"]
                .as_str()
                .ok_or_else(|| Error::new("无法确认子代理会话"))?
                .to_owned(),
        );
    }
    Ok(ids)
}

fn restore_threads(
    ids: &BTreeSet<String>,
    mut restore: impl FnMut(&str) -> Result<()>,
) -> Result<()> {
    let mut failures = Vec::new();
    for id in ids {
        let result = restore(id).or_else(|_| restore(id));
        if let Err(error) = result {
            failures.push(format!("{id}: {error}"));
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(Error::new(format!(
            "无法恢复未归档状态：{}",
            failures.join("；")
        )))
    }
}

fn unarchive_all(config: &crate::history::HistoryConfig, ids: &BTreeSet<String>) -> Result<()> {
    restore_threads(ids, |id| {
        match manage_thread_at(config, id, ThreadChange::Unarchive) {
            Ok(()) => Ok(()),
            Err(error) => {
                // Unarchive is not idempotent in Codex. Confirm the exact
                // thread is already visible in the non-archived index.
                let visible = history_client_at(config).and_then(|mut rpc| list(
                    &mut rpc, "thread/list", json!({"includedThreadIds":[id],"archived":false,"sourceKinds":THREAD_SOURCES,"modelProviders":[]}),
                ));
                if visible
                    .is_ok_and(|items| items.iter().any(|item| item["id"].as_str() == Some(id)))
                {
                    Ok(())
                } else {
                    Err(error)
                }
            }
        }
    })
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Recovery {
    owner: Owner,
    ids: BTreeSet<String>,
    archived_before: BTreeSet<String>,
    recover_after_ms: u64,
}

fn recovery_path(target: &Target) -> PathBuf {
    target.execution.join_path(
        &target.agent_dir,
        format!("velune-takeover-recovery/{}", target.native_id).as_ref(),
    )
}

fn save_recovery(target: &Target, recovery: &Recovery) -> Result<()> {
    let directory = recovery_path(target);
    let budget = ProbeBudget::new(Duration::from_secs(5));
    target
        .execution
        .create_dir_all_with_budget(&directory, &budget)
        .map_err(|error| Error::new(error.to_string()))?;
    let path = target
        .execution
        .join_path(&directory, "restore.json".as_ref());
    target
        .execution
        .write_file_atomic(
            &path,
            &serde_json::to_vec(recovery).map_err(|error| Error::new(error.to_string()))?,
        )
        .map_err(|error| Error::new(error.to_string()))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn clear_recovery(target: &Target) -> Result<()> {
    target
        .execution
        .remove_dir_all(&recovery_path(target))
        .map_err(|error| Error::new(error.to_string()))
}

fn restore_recovery(target: &Target, recovery: &Recovery) -> Result<BTreeSet<String>> {
    let config = target.queue_config(&recovery.owner);
    let archived = history_client_at(&config)
        .and_then(|mut reader| descendants(&mut reader, &target.native_id, true));
    let mut ids = recovery.ids.clone();
    if let Ok(archived) = &archived {
        ids.extend(archived.difference(&recovery.archived_before).cloned());
    }
    // Restore every originally unarchived child even if the archive RPC or
    // the follow-up listing failed. Keep the journal until both have settled.
    unarchive_all(&config, &ids)?;
    archived?;
    clear_recovery(target)?;
    Ok(ids)
}

pub fn recover_external_archive(target: &Target, budget: &ProbeBudget) -> Result<()> {
    let directory = recovery_path(target);
    let path = target
        .execution
        .join_path(&directory, "restore.json".as_ref());
    if !target
        .execution
        .path_exists_with_budget(&path, budget)
        .map_err(|error| Error::new(error.to_string()))?
    {
        return Ok(());
    }
    let data = target
        .execution
        .read_file(&path)
        .map_err(|error| Error::new(error.to_string()))?;
    let recovery: Recovery =
        serde_json::from_slice(&data).map_err(|error| Error::new(error.to_string()))?;
    if now_ms() < recovery.recover_after_ms {
        return Ok(());
    }
    restore_recovery(target, &recovery).map(|_| ())
}

fn session_release(target: &Target, owner: &Owner, mut rpc: rpc::RpcClient) -> Result<()> {
    let mut ids = descendants(&mut rpc, &target.native_id, false)?;
    ids.insert(target.native_id.clone());
    let archived_before = descendants(&mut rpc, &target.native_id, true)?;
    let mut before = BTreeMap::new();
    let budget = ProbeBudget::new(Duration::from_secs(5));
    let loaded = loaded_threads(&mut rpc)?;
    for id in &ids {
        let mut child = target.clone();
        child.native_id.clone_from(id);
        if !loaded.contains_key(id) && child.try_observe(&budget) != Some(Observation::Available) {
            return Err(Error::new("子代理会话的控制权无法确认"));
        }
        before.insert(id.clone(), latest_turn(&mut rpc, id)?);
    }
    let loaded = loaded_threads(&mut rpc)?;
    check_available(
        &eligibility(target, owner, &loaded),
        &TakeoverMethod::Session,
    )?;
    if target
        .owner(&ProbeBudget::new(Duration::from_secs(5)))
        .as_ref()
        != Some(owner)
    {
        return Err(Error::new("会话持有方已变化"));
    }
    let config = target.queue_config(owner);
    let mut final_ids = descendants(&mut rpc, &target.native_id, false)?;
    final_ids.insert(target.native_id.clone());
    if final_ids != ids {
        return Err(Error::new("接管前子代理会话已变化，请重试"));
    }
    // Arm durable recovery before issuing an archive. The observation worker
    // defers recovery while the 15-second archive RPC is in flight.
    let mut recovery = Recovery {
        owner: owner.clone(),
        ids,
        archived_before,
        recover_after_ms: now_ms() + 30_000,
    };
    save_recovery(target, &recovery)?;
    // Last observation on the holder immediately before archive.
    let last_check = loaded_threads(&mut rpc).and_then(|loaded| {
        check_available(
            &eligibility(target, owner, &loaded),
            &TakeoverMethod::Session,
        )
    });
    if let Err(error) = last_check {
        clear_recovery(target)?;
        return Err(error);
    }
    let archive = rpc.request("thread/archive", &json!({"threadId":target.native_id}));
    let restored = match restore_recovery(target, &recovery) {
        Ok(restored) => restored,
        Err(error) => {
            recovery.recover_after_ms = 0;
            let _ = save_recovery(target, &recovery);
            return Err(error);
        }
    };
    let mut reader = history_client_at(&config)?;
    let mut interrupted = false;
    let mut changed = false;
    for id in restored {
        let previous = before.get(&id).and_then(|turn| turn.as_ref());
        let observed = archive_history_changes(&mut reader, &id, previous)?;
        changed |= observed.0;
        interrupted |= observed.1;
    }
    if interrupted {
        return Err(Error::new(
            "归档期间有新轮次被中断，已恢复未归档状态，请核对历史",
        ));
    }
    if changed {
        return Err(Error::new(
            "归档期间会话出现新轮次或轮次结果变化，已恢复未归档状态，请核对历史",
        ));
    }
    archive.map(|_| ())
}

fn terminate_holder(target: &Target, owner: &Owner) -> Result<disk::DiskReport> {
    let before = disk::report(target, owner, &ProbeBudget::new(Duration::from_secs(5)));
    before.require_idle()?;
    if let Ok(mut rpc) = owner_client(target, owner, &ProbeBudget::new(rpc::CONTROL_TIMEOUT)) {
        let state = loaded_threads(&mut rpc)?;
        check_available(
            &eligibility(target, owner, &state),
            &TakeoverMethod::ProcessConfirmed,
        )?;
    }
    let latest = disk::report(target, owner, &ProbeBudget::new(Duration::from_secs(5)));
    before.recheck(&latest)?;
    let budget = ProbeBudget::new(Duration::from_secs(5));
    let path = target
        .lock_path()
        .ok_or_else(|| Error::new("无法定位目标锁"))?;
    let command = target.execution.python_helper(
        "control_owner.py",
        include_str!("../../../resources/control_owner.py"),
    );
    let bytes = target
        .execution
        .probe_output(
            command,
            Some(
                serde_json::to_vec(
                    &json!({"path":path,"terminate":owner,"fingerprints":latest.fingerprints,"cache":latest.samples}),
                )
                .map_err(|error| Error::new(error.to_string()))?,
            ),
            target.os_home.as_deref(),
            &budget,
        )
        .map_err(|error| Error::new(error.to_string()))?;
    if serde_json::from_slice::<bool>(&bytes).ok() != Some(true) {
        return Err(Error::new("终止前持有进程身份、锁或会话证据已变化"));
    }
    Ok(latest)
}

/// Release the exact external holder. The application must then acquire and
/// retain its own native handle before it can report a successful takeover.
pub fn release_external_control(
    target: &Target,
    owner_token: &str,
    method: TakeoverMethod,
) -> Result<()> {
    let owner = target
        .owner(&ProbeBudget::new(Duration::from_secs(5)))
        .ok_or_else(|| Error::new("无法确认会话持有进程"))?;
    if owner.token() != owner_token {
        return Err(Error::new("持有进程已变化，请刷新后重新确认"));
    }
    match method {
        TakeoverMethod::Session => {
            let rpc = owner_client(target, &owner, &ProbeBudget::new(rpc::CONTROL_TIMEOUT))?;
            session_release(target, &owner, rpc)?;
            wait_for_release(target, &ProbeBudget::new(Duration::from_secs(5)))
        }
        TakeoverMethod::ProcessConfirmed => {
            let before = terminate_holder(target, &owner)?;
            let released = wait_for_release(target, &ProbeBudget::new(Duration::from_secs(5)));
            let after = disk::report(target, &owner, &ProbeBudget::new(Duration::from_secs(5)));
            before.after_release(&after)?;
            released
        }
    }
}

fn wait_for_release(target: &Target, budget: &ProbeBudget) -> Result<()> {
    while !budget.finished() {
        if target.try_observe(budget) == Some(Observation::Available) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(Error::new("持有方尚未释放锁，或已重新取得控制权"))
}

#[cfg(test)]
mod tests;

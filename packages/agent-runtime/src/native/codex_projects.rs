use super::{
    Error, Result, codex,
    codex_history::{is_handoff_summary_thread, list_threads, pages, summary},
};
#[path = "codex_active_index.rs"]
mod active_index;
pub use crate::projects::{NativeProject, ProjectListing, ProjectRoot};
use crate::{creation::Retained, history::HistoryConfig};
pub use active_index::ActiveListIndex;
use serde_json::json;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub fn list_projects(
    config: &HistoryConfig,
    runtime_id: &str,
    archived: bool,
) -> Result<Retained<ProjectListing>> {
    read_projects(config, runtime_id, archived, None).map(|(listing, _)| listing)
}

pub fn list_projects_with_active_index(
    config: &HistoryConfig,
    runtime_id: &str,
    index: &ActiveListIndex,
) -> Result<Retained<ProjectListing>> {
    read_projects(config, runtime_id, false, Some(index)).map(|(listing, _)| listing)
}

pub fn warm_active_index(config: &HistoryConfig, index: &ActiveListIndex) -> Result<()> {
    let Some(mut active_read) = index.prepare(config) else {
        return Ok(());
    };
    active_read.warm(|| codex::history_client_at(config))
}

// Built-in section identity used by the desktop and the app-server. Display names
// (including a custom section named "Pinned") are not stable identifiers.
const PINNED: &str = "01984de2-8f74-7c91-a3b2-5c5e937cf318";

pub fn set_pin(config: &HistoryConfig, id: &str, pin: bool) -> Result<bool> {
    let mut rpc = codex::history_client_at(config)?;
    let read = |rpc: &mut super::rpc::RpcClient| -> Result<bool> {
        let response = rpc.request("thread/read", &json!({"threadId":id,"includeTurns":false}))?;
        let thread = &response["thread"];
        if thread["id"] != id
            || !thread
                .get("section")
                .is_some_and(|section| section.is_null() || section["id"].is_string())
        {
            return Err(Error::new("Codex 未返回会话所属分组"));
        }
        Ok(thread["section"]["id"] == PINNED)
    };
    // Avoid moving an already pinned thread to the end or clearing a custom
    // section after an external unpin.
    if read(&mut rpc)? == pin {
        return Ok(false);
    }
    rpc.request(
        "thread/section/move",
        &json!({"threadId":id,"sectionId":pin.then_some(PINNED)}),
    )?;
    match read(&mut rpc) {
        Ok(actual) if actual == pin => Ok(true),
        _ => Err(Error::with_code(
            "无法确认 Codex 置顶结果",
            "submission_indeterminate",
        )),
    }
}

pub fn list_active_with_pins(
    config: &HistoryConfig,
    runtime_id: &str,
    index: Option<&ActiveListIndex>,
) -> Result<(Retained<ProjectListing>, BTreeSet<String>)> {
    read_projects(config, runtime_id, false, index)
}

fn read_projects(
    config: &HistoryConfig,
    runtime_id: &str,
    archived: bool,
    index: Option<&ActiveListIndex>,
) -> Result<(Retained<ProjectListing>, BTreeSet<String>)> {
    let mut active_read = index.and_then(|index| index.prepare(config));
    let mut rpc = codex::history_client_at(config)?;
    let (project_values, mut retention) =
        pages(&mut rpc, "project/list", json!({"limit":100}))?.into_parts();
    let projects = project_values
        .into_iter()
        .map(|value| {
            serde_json::from_value(value)
                .map_err(|e| Error::new(format!("Codex 项目格式无效：{e}")))
        })
        .collect::<Result<Vec<NativeProject>>>()?;
    let mut project_ids = BTreeSet::new();
    if projects
        .iter()
        .any(|project| project.id.is_empty() || !project_ids.insert(project.id.as_str()))
    {
        return Err(Error::new("Codex 返回无效或重复的项目身份"));
    }
    let threads = match &mut active_read {
        Some(read) => read.list_threads(&mut rpc),
        None => list_threads(&mut rpc, &config.home, &config.execution, archived)
            .map(|threads| threads.map(Arc::new)),
    }?;
    let (threads, thread_retention) = threads.into_parts();
    retention = retention.merge(thread_retention);
    let mut assignments = BTreeMap::new();
    let mut conversations = Vec::new();
    let mut seen = BTreeSet::new();
    let mut pins = BTreeSet::new();
    for thread in threads.iter() {
        if is_handoff_summary_thread(thread) {
            continue;
        }
        let conversation = summary(thread, runtime_id, &config.execution)?;
        if !seen.insert(conversation.id.clone()) {
            return Err(Error::new("Codex 返回重复逻辑会话"));
        }
        if let Some(id) = thread["projectId"].as_str() {
            if !project_ids.contains(id) {
                return Err(Error::new("Codex 会话引用了未返回的项目；请刷新重试"));
            }
            assignments.insert(conversation.id.clone(), id.to_owned());
        }
        if thread["section"]["id"] == PINNED {
            pins.insert(conversation.id.clone());
        }
        conversations.push(conversation);
    }
    Ok((
        Retained::from_parts(
            ProjectListing {
                cohub_account: None,
                projects,
                assignments,
                conversations,
                default_project_id: None,
                active_conversation_ids: Vec::new(),
            },
            retention,
        ),
        pins,
    ))
}

pub fn update_project(
    config: &HistoryConfig,
    project_id: &str,
    name: &str,
    roots: &[String],
) -> Result<Retained<NativeProject>> {
    let mut rpc = codex::history_client_at(config)?;
    let updated = rpc.request("project/update", &json!({"projectId":project_id,"name":name,"roots":roots.iter().map(|path| json!({"path":path})).collect::<Vec<_>>()}))?;
    updated.try_map(|mut value| {
        serde_json::from_value(value["project"].take()).map_err(|e| Error::new(e.to_string()))
    })
}

#[cfg(test)]
#[test]
#[ignore = "requires VELUNE_TEST_CODEX pointing to a section-capable app-server"]
fn codex_pin_round_trip() {
    let root = velune_test_support::TempRoot::new("codex-pin");
    let config = HistoryConfig {
        kind: crate::version::RuntimeKind::Codex166,
        execution: crate::execution::ExecutionTarget::Local,
        environment_settings: Default::default(),
        os_home: Some(root.to_path_buf()),
        binary: std::env::var_os("VELUNE_TEST_CODEX").unwrap().into(),
        node_binary: root.join("unused"),
        resources_directory: root.to_path_buf(),
        root: root.to_path_buf(),
        home: root.to_path_buf(),
    };
    std::fs::write(
        root.join("config.toml"),
        r#"
model_provider = "fake"
[model_providers.fake]
name = "fake"
base_url = "http://127.0.0.1:1/v1"
wire_api = "responses"
"#,
    )
    .unwrap();
    let mut rpc = codex::history_client_at(&config).unwrap();
    let started = rpc
        .request("thread/start", &json!({"cwd":root.path()}))
        .unwrap();
    let id = started["thread"]["id"].as_str().unwrap();
    rpc.request("thread/name/set", &json!({"threadId":id,"name":"test pin"}))
        .unwrap();
    // A named but empty thread is omitted from thread/list.
    let turn = rpc
        .request(
            "turn/start",
            &json!({"threadId":id,"input":[{"type":"text","text":"test","text_elements":[]}]}),
        )
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let event = rpc.receive("turn/start", deadline).unwrap();
        if event["method"] == "turn/completed" {
            break;
        }
        if event["method"] == "item/completed" {
            let _ = rpc.request(
                "turn/interrupt",
                &json!({"threadId":id,"turnId":turn["turn"]["id"]}),
            );
            break;
        }
    }
    drop(rpc);
    let index = ActiveListIndex::default();
    for pinned in [true, false] {
        assert!(set_pin(&config, id, pinned).unwrap());
        assert!(!set_pin(&config, id, pinned).unwrap());
        let (_, ids) = list_active_with_pins(&config, "test", Some(&index)).unwrap();
        assert_eq!(ids.contains(&format!("test:{id}")), pinned);
    }
}

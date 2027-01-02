use super::*;

async fn management_call(
    service: &ApplicationService,
    principal: &str,
    scope: velune_mcp::Scope,
    kind: &str,
    arguments: serde_json::Value,
) -> velune_mcp::Result {
    let request =
        serde_json::from_value(serde_json::json!({"type":kind,"arguments":arguments})).unwrap();
    service
        .call_mcp(crate::McpCaller::remote(principal.into(), scope), request)
        .await
}

#[tokio::test]
async fn mcp_submission_waits_for_pi_rejection_and_settles_the_original_key() {
    use serde_json::json;
    use velune_mcp::{Code, Object, Reference, Scope};

    let fixture = Fixture::new("composed-reject", false);
    let service = fixture.open();
    service.bind_mcp_device("fixture-device".into()).unwrap();
    let id = fixture.id("edit");
    let _ = snapshot(&service, id.clone());
    let arguments = json!({
        "target": {"conversation_ref": Reference::new(
            "fixture-device", Object::Conversation(id.clone()),
        ).to_string()},
        "input": {"text": "ordinary composed prompt"},
        "idempotency_key": "delayed-native-rejection",
    });
    let request = || {
        management_call(
            &service,
            "fixture-mcp",
            Scope::Device,
            "submit",
            arguments.clone(),
        )
    };
    let pending = request();
    tokio::pin!(pending);
    let end = Instant::now() + Duration::from_secs(4);
    while !fixture.0.join("entered-composed-send").exists() {
        tokio::select! {
            early = &mut pending => panic!("MCP replied before native acceptance: {early:?}"),
            _ = tokio::time::sleep(Duration::from_millis(5)) => {}
        }
        assert!(Instant::now() < end, "Pi prompt never reached the fixture");
    }
    let timeout = Duration::from_secs(4);
    let duplicate = tokio::time::timeout(timeout, request())
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(duplicate.code, Code::OutcomeUnknown);
    fs::write(fixture.0.join("release-composed-send"), []).unwrap();
    let rejection = tokio::time::timeout(timeout, pending)
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(rejection.code, Code::InvalidArgument, "{rejection:?}");
    assert!(
        rejection.message.contains("synthetic prompt rejection"),
        "{rejection:?}"
    );
    assert_eq!(request().await.unwrap_err().code, Code::InvalidArgument);
    assert_eq!(
        fixture
            .requests("edit")
            .iter()
            .filter(|row| row["type"] == "prompt" && row["message"] == "ordinary composed prompt")
            .count(),
        1
    );
    close_after_cleanup(&service);
}

#[tokio::test]
async fn mcp_management_filters_organizes_and_edits_native_history_with_attachments() {
    use serde_json::json;
    use velune_mcp::{Code, Object, Reference, Scope};

    let fixture = Fixture::new("mcp-management", false);
    let original = fixture.0.join("original.txt");
    fs::write(&original, b"original attachment").unwrap();
    let history_path = fixture.0.join("edit-history.json");
    let mut history: serde_json::Value =
        serde_json::from_slice(&fs::read(&history_path).unwrap()).unwrap();
    history["messages"][2]["content"] = json!(velune_conversation::attachment_list::compose(
        "old selected body",
        [original.to_str().unwrap()]
    ));
    fs::write(history_path, history.to_string()).unwrap();

    let service = fixture.open();
    service.bind_mcp_device("mcp-management".into()).unwrap();
    let native_ref = |name| {
        format!(
            "pi:pi-session:{}",
            velune_test_support::pi_fixture_session_id(name)
        )
    };
    let conv =
        |name| Reference::new("mcp-management", Object::Conversation(native_ref(name))).to_string();
    let id = conv("edit");
    let other = conv("other");
    let tool = |kind, args| management_call(&service, "manager", Scope::SessionControl, kind, args);
    let view = ClientViewId("desktop".into());
    let list = |command| match service.execute(view.clone(), command).unwrap() {
        Response::ReadConfiguration(value) | Response::ShowArchivedConversations(value) => value
            .conversations
            .into_iter()
            .map(|item| item.conversation.id)
            .collect::<Vec<_>>(),
        _ => panic!("expected conversation list"),
    };
    let desktop = list(Command::ShowArchivedConversations { archived: true });
    let result = tool(
        "find",
        json!({"kind":"conversations","filters":{"archived":false,"text":"Synthetic"},"limit":1}),
    )
    .await
    .unwrap();
    let cursor = result["next_cursor"]
        .as_str()
        .expect("second indexed conversation");
    let next = tool("find", json!({"kind":"conversations","filters":{"archived":false,"text":"Synthetic"},"limit":1,"cursor":cursor})).await.unwrap();
    assert_ne!(result["items"][0]["ref"], next["items"][0]["ref"]);
    assert_eq!(list(Command::ReadConfiguration), desktop);

    let read = |id: &str| tool("read", json!({"ref":id}));
    let previous = read(&id).await.unwrap();
    let renamed = tool("conversation", json!({"action":"rename","conversation_ref":id,"title":"Named by MCP","if_revision":previous["revision"]})).await.unwrap();
    assert_eq!(renamed["title"], "Named by MCP");
    let stale = tool(
        "conversation",
        json!({"action":"archive","conversation_ref":id,"if_revision":previous["revision"]}),
    )
    .await
    .unwrap_err();
    assert_eq!(stale.code, Code::RevisionConflict);
    let Response::ManageProjectLibrary(velune_application_api::ProjectLibraryResult::Library {
        library,
        ..
    }) = service
        .execute(
            view.clone(),
            Command::ManageProjectLibrary {
                operation: velune_application_api::ProjectLibraryOperation::Read,
            },
        )
        .unwrap()
    else {
        panic!("expected the library");
    };
    let Response::ManageProjectLibrary(velune_application_api::ProjectLibraryResult::Library {
        selected_project_id: Some(destination),
        ..
    }) = service
        .execute(
            view.clone(),
            Command::ManageProjectLibrary {
                operation: velune_application_api::ProjectLibraryOperation::Edit {
                    revision: library.revision,
                    edit: velune_application_api::ProjectLibraryEdit::Create {
                        name: "Destination".into(),
                        location: None,
                        match_clues: false,
                    },
                },
            },
        )
        .unwrap()
    else {
        panic!("expected the created project");
    };
    let moved = tool("conversation", json!({"action":"move","conversation_ref":id,"project_id":destination,"if_revision":renamed["revision"]})).await.unwrap();
    assert_eq!(moved["project"], json!(destination));
    let archived = tool(
        "conversation",
        json!({"action":"archive","conversation_ref":id,"if_revision":moved["revision"]}),
    )
    .await
    .unwrap();
    assert_eq!(archived["archived"], true);
    let found = tool("find", json!({"kind":"conversations","filters":{"archived":true,"project":destination,"text":"Named by MCP"}})).await.unwrap();
    assert_eq!(found["items"][0]["ref"], id);
    let restored = tool(
        "conversation",
        json!({"action":"restore","conversation_ref":id,"if_revision":archived["revision"]}),
    )
    .await
    .unwrap();
    assert_eq!(restored["archived"], false);

    let uploaded = tool(
        "attach",
        json!({"name":"new.txt","bytes":"bmV3IGF0dGFjaG1lbnQ="}),
    )
    .await
    .unwrap();
    let attachment_ref = uploaded["attachment_ref"].as_str().unwrap();
    assert_eq!(
        read(attachment_ref).await.unwrap()["bytes"],
        "bmV3IGF0dGFjaG1lbnQ="
    );
    assert!(
        management_call(
            &service,
            "another",
            Scope::SessionControl,
            "read",
            json!({"ref":attachment_ref})
        )
        .await
        .is_err()
    );

    let message_id = "pi:synthetic:edited-user:0";
    let edit = |placement, revision: &serde_json::Value, key| {
        tool(
            "conversation",
            json!({
                "action":"edit_message","conversation_ref":id,"message_id":message_id,
                "placement":placement,"expected_revision":revision,"input":{"text":"replacement","attachments":[attachment_ref]},
                "idempotency_key":key,
            }),
        )
    };
    let revision = read(&id).await.unwrap()["edit_revision"].clone();
    assert_eq!(
        edit("in_place", &json!("obsolete"), "stale-edit")
            .await
            .unwrap_err()
            .code,
        Code::RevisionConflict
    );
    let forked = edit("fork", &revision, "edit-fork").await.unwrap();
    assert_ne!(forked["conversation_ref"], id);
    assert_eq!(edit("fork", &revision, "edit-fork").await.unwrap(), forked);
    let replaced = edit("in_place", &revision, "edit-in-place").await.unwrap();
    assert_eq!(replaced["conversation_ref"], id);
    for name in ["fork", "edit"] {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let text = loop {
            let wire = fixture.requests(name);
            if let Some(text) = wire
                .iter()
                .filter_map(|request| request["message"].as_str())
                .find(|text| text.starts_with("replacement"))
            {
                break text.to_owned();
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "no {name} replacement: {wire:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let (body, attachments) = velune_conversation::attachment_list::split(&text);
        assert_eq!(body, "replacement");
        assert!(
            attachments
                .iter()
                .any(|path| path.as_ref() == original.to_str().unwrap())
        );
        assert!(attachments.iter().any(|path| path.ends_with("/new.txt")));
    }

    let fork = tool(
        "conversation",
        json!({"action":"fork","conversation_ref":other,
        "message_id":"pi:synthetic:prefix-user:0","idempotency_key":"explicit-fork"}),
    )
    .await
    .unwrap();
    assert_ne!(fork["conversation_ref"], other);
    let shared = || {
        Scope::Sessions(BTreeMap::from([(
            native_ref("other"),
            velune_mcp::SessionAccess {
                read: true,
                send: true,
                stop: false,
            },
        )]))
    };
    let uploaded = management_call(
        &service,
        "shared",
        shared(),
        "attach",
        json!({
            "conversation_ref":other,"name":"shared.txt","bytes":"c2hhcmVk",
        }),
    )
    .await
    .unwrap();
    management_call(&service, "shared", shared(), "submit", json!({
        "target":{"conversation_ref":other},"input":{"text":"shared attachment","attachments":[uploaded["attachment_ref"]]},
        "idempotency_key":"send-shared","notify":false,
    })).await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !fixture.requests("other").iter().any(|request| {
        request["message"]
            .as_str()
            .is_some_and(|text| text.contains("shared attachment") && text.contains("/shared.txt"))
    }) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "shared attachment did not reach Pi"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    close_after_cleanup(&service);
}

#[tokio::test]
async fn mcp_background_tasks_stop_only_the_selected_execution_and_poll_output() {
    use serde_json::json;
    use velune_mcp::{Code, Object, Reference, Scope};

    let fixture = Fixture::new("mcp-management", false);
    let service = fixture.open();
    service.bind_mcp_device("mcp-management".into()).unwrap();
    let session =
        Reference::new("mcp-management", Object::Conversation(fixture.id("edit"))).to_string();
    let tool = |kind, args| management_call(&service, "manager", Scope::SessionControl, kind, args);
    let submitted = tool("submit", json!({
        "target":{"conversation_ref":session},"input":{"text":"hold parent for tasks"},"notify":false
    })).await.unwrap();
    let find = || tool("find", json!({"kind":"background_tasks","parent":session}));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let items = loop {
        let list = find().await.unwrap();
        if list["items"]
            .as_array()
            .is_some_and(|items| items.len() == 2)
        {
            assert_eq!(list["live"], true);
            break list["items"].as_array().unwrap().clone();
        }
        assert!(tokio::time::Instant::now() < deadline, "{list}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let one = items.iter().find(|task| task["title"] == "one").unwrap();
    let two = items.iter().find(|task| task["title"] == "two").unwrap();
    assert_eq!(one["can_stop"], true);
    assert_eq!(one["can_read_output"], true);
    let initial = tool("read", json!({"ref":one["ref"],"view":"output"}))
        .await
        .unwrap();
    assert_eq!(initial["output"]["state"], "checking");
    let cursor = initial["next_cursor"].as_str().unwrap();
    loop {
        let read = tool(
            "read",
            json!({"ref":one["ref"],"view":"output","cursor":cursor}),
        )
        .await
        .unwrap();
        if read["output"]["state"] == "ready" {
            assert_eq!(read["output"]["text"].as_str().unwrap().len(), 64 * 1024);
            assert_eq!(read["output"]["truncated"], true);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{read}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        tool("stop", json!({"ref":two["ref"]}))
            .await
            .unwrap_err()
            .code,
        Code::Unsupported
    );
    let stopped = tool("stop", json!({"ref":one["ref"]})).await.unwrap();
    assert_eq!(stopped["state"], "stopping");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let task = tool("read", json!({"ref":one["ref"]})).await.unwrap();
        if task["state"] == "cancelled" {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "{task}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        tool("read", json!({"ref":two["ref"]})).await.unwrap()["state"],
        "running"
    );
    assert_eq!(
        tool("read", json!({"ref":submitted["turn_ref"]}))
            .await
            .unwrap()["state"],
        "accepted"
    );
    let wire = fixture.requests("edit");
    let requests = fs::read_to_string(fixture.0.join("mcp-task-wire")).unwrap();
    let selected: Vec<serde_json::Value> = requests
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|request| request["operation"] == "stop_task")
        .collect();
    assert_eq!(selected, [json!({"operation":"stop_task","taskId":"one"})]);
    assert!(wire.iter().all(|request| request["type"] != "abort"));
    close_after_cleanup(&service);

    let reopened = ApplicationService::open(fixture.options()).unwrap();
    let cold = management_call(
        &reopened,
        "manager",
        Scope::SessionControl,
        "stop",
        json!({"ref":one["ref"]}),
    )
    .await
    .unwrap_err();
    assert_eq!(cold.code, Code::Unavailable);
    assert_eq!(cold.details.unwrap()["live"], false);
    close_after_cleanup(&reopened);
}

#[tokio::test]
async fn pi_fork_plan_display_mcp_and_native_or_rebuilt_copy_agree() {
    use serde_json::json;
    use velune_mcp::{Object, Reference, Scope};

    for mode in ["fork-plan-entry", "fork-plan-fallback", "fork-plan-reject"] {
        let fixture = Fixture::new(mode, false);
        let path = fixture.0.join("edit-history.json");
        let mut history: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let selected = if mode == "fork-plan-fallback" {
            history["messages"][0]["id"] = json!("message-0");
            "message-0"
        } else {
            "pi:synthetic:prefix-user:0"
        };
        fs::write(&path, history.to_string()).unwrap();
        let original = fs::read(&path).unwrap();
        let service = fixture.open();
        service.bind_mcp_device("fork-plan".into()).unwrap();
        let native = format!(
            "pi:pi-session:{}",
            velune_test_support::pi_fixture_session_id("edit")
        );
        let reference = Reference::new("fork-plan", Object::Conversation(native)).to_string();
        let displayed = snapshot(&service, fixture.id("edit"));
        assert!(
            displayed
                .transcript_turns
                .iter()
                .find(|turn| turn.user_message_id == selected)
                .unwrap()
                .can_fork,
            "{mode}"
        );
        let result = management_call(
            &service,
            "manager",
            Scope::SessionControl,
            "conversation",
            json!({"action":"fork","conversation_ref":reference,
                   "message_id":selected,"idempotency_key":"fork-plan"}),
        )
        .await
        .unwrap_or_else(|error| panic!("{mode}: {error:?}"));
        let copy_ref = result["conversation_ref"].as_str().unwrap();
        assert_ne!(copy_ref, reference);
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(
            fixture.0.join("fork.jsonl").exists(),
            mode == "fork-plan-entry"
        );
        // Reopen to check the persisted copy through the MCP cold-read path.
        close_after_cleanup(&service);
        let service = ApplicationService::open(fixture.options()).unwrap();
        service.bind_mcp_device("fork-plan".into()).unwrap();
        let read = management_call(
            &service,
            "manager",
            Scope::SessionControl,
            "read",
            json!({"ref":copy_ref,"view":"messages"}),
        )
        .await
        .unwrap_or_else(|error| panic!("{mode}: {error:?}"))
        .to_string();
        assert!(
            read.contains("retained prompt") && read.contains("retained reply"),
            "{mode}: {read}"
        );
        assert!(!read.contains("discarded future"), "{mode}: {read}");
        close_after_cleanup(&service);
    }
}

#[tokio::test]
async fn mcp_reads_active_pi_copy_before_metadata_receipt() {
    assert_opened_pi_copy_before_maintenance_receipt("hold-fork-sync", "fork-name-replied").await;
}

#[tokio::test]
async fn mcp_reads_active_pi_copy_before_name_receipt() {
    assert_opened_pi_copy_before_maintenance_receipt("hold-fork-name", "fork-sync-replied").await;
}

async fn assert_opened_pi_copy_before_maintenance_receipt(held: &str, first: &str) {
    use serde_json::json;
    use std::net::TcpListener;
    use velune_mcp::{Object, Reference, Scope};

    let fixture = Fixture::new("fork-plan-entry", false);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    fixture
        .0
        .write(held, listener.local_addr().unwrap().port().to_string());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(listener.accept());
    });
    let service = fixture.open();
    service.bind_mcp_device("fork-sync".into()).unwrap();
    let reference = Reference::new(
        "fork-sync",
        Object::Conversation(format!(
            "pi:pi-session:{}",
            velune_test_support::pi_fixture_session_id("edit")
        )),
    )
    .to_string();
    let _ = snapshot(&service, fixture.id("edit"));
    let read = |kind, args| management_call(&service, "manager", Scope::SessionControl, kind, args);
    let result = read("conversation", json!({"action":"fork","conversation_ref":reference,"message_id":"pi:synthetic:prefix-user:0","idempotency_key":"held-maintenance"})).await;
    let (fence, _) = rx
        .recv_timeout(Duration::from_secs(6))
        .expect("copy reached held maintenance operation")
        .unwrap();
    let copy = result.unwrap_or_else(|error| {
        panic!(
            "{held}: {error:?}; fork wire: {:?}",
            fixture.requests("fork")
        )
    });
    fixture.wait(first);
    let last = if held == "hold-fork-sync" {
        "fork-sync-replied"
    } else {
        "fork-name-replied"
    };
    assert!(
        !fixture.0.join(last).exists(),
        "held receipt must not have arrived"
    );
    let messages = read(
        "read",
        json!({"ref":copy["conversation_ref"],"view":"messages"}),
    )
    .await;
    drop(fence);
    fixture.wait(last);
    let messages = messages.unwrap().to_string();
    assert!(
        messages.contains("retained prompt") && messages.contains("retained reply"),
        "{messages}"
    );
    assert!(!messages.contains("discarded future"), "{messages}");
    let Reference::Device {
        object: Object::Conversation(copy_id),
        ..
    } = copy["conversation_ref"]
        .as_str()
        .unwrap()
        .parse::<Reference>()
        .unwrap()
    else {
        panic!("fork returned a non-conversation reference: {copy}");
    };
    let expected = fixture.0.read("name-written");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let copy_snapshot = snapshot(&service, copy_id.clone());
        if copy_snapshot.conversation.title.display_text() == expected
            && (held != "hold-fork-sync"
                || copy_snapshot.conversation.created_at_unix_ms == Some(123456789))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "confirmed name lost after metadata: {:?}, created={:?}, copy={copy_id}",
            copy_snapshot.conversation.title,
            copy_snapshot.conversation.created_at_unix_ms
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    close_after_cleanup(&service);
}

#[tokio::test]
async fn mcp_opened_pi_copy_survives_rename_rejection() {
    use serde_json::json;
    use velune_mcp::{Object, Reference, Scope};
    let fixture = Fixture::new("fork-plan-entry", false);
    fixture.0.write("reject-fork-name", "yes");
    let service = fixture.open();
    service.bind_mcp_device("fork-name".into()).unwrap();
    let reference = Reference::new(
        "fork-name",
        Object::Conversation(format!(
            "pi:pi-session:{}",
            velune_test_support::pi_fixture_session_id("edit")
        )),
    )
    .to_string();
    let _ = snapshot(&service, fixture.id("edit"));
    let copy = management_call(&service, "manager", Scope::SessionControl, "conversation", json!({"action":"fork","conversation_ref":reference,"message_id":"pi:synthetic:prefix-user:0","idempotency_key":"rejected-name"})).await.unwrap();
    fixture.wait("fork-name-replied");
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let messages = management_call(
            &service,
            "manager",
            Scope::SessionControl,
            "read",
            json!({"ref":copy["conversation_ref"],"view":"messages"}),
        )
        .await
        .unwrap()
        .to_string();
        assert!(
            messages.contains("retained prompt") && messages.contains("retained reply"),
            "{messages}"
        );
        if messages.contains("synthetic rename refused") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "rename failure was not visible: {messages}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    close_after_cleanup(&service);
}

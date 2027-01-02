use super::*;
use velune_conversation::{
    AutoCompactionSetting, BackgroundTaskList, BackgroundTaskStatus as Status,
};

pub(super) struct Work {
    start: fn(&mut Peer),
    exact: fn(&mut Peer),
    batch: fn(&mut Peer, Reply),
    finish: fn(&mut Peer),
    lease: fn(&mut Peer, &Value),
    pending: fn(&mut Peer),
    prepare: fn(&mut Peer),
    release: fn(&mut Peer),
    setting: AutoCompactionSetting,
    configure_before_launch: bool,
}

impl Peer<'_> {
    pub(super) fn tasks(&self, manual: bool) -> BackgroundTaskList {
        let Response::ReadBackgroundTasks(list) = self
            .execute(Command::ReadBackgroundTasks {
                runtime_id: RUNTIME_ID.into(),
                conversation_id: self.id.clone(),
                manual,
            })
            .unwrap()
        else {
            panic!("background task list")
        };
        list
    }
    fn stop_task(&self, title: &str) {
        let list = self.tasks(false);
        assert!(list.live, "{list:?}");
        let task = list.tasks.iter().find(|task| task.title == title).unwrap();
        assert!(task.can_stop);
        self.execute(Command::StopBackgroundTask {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: self.id.clone(),
            task_id: task.id.clone(),
        })
        .unwrap();
    }
    fn states(&mut self, expected: &[(&str, Status)]) -> BackgroundTaskList {
        self.fence();
        let list = self.tasks(false);
        for (title, status) in expected {
            assert_eq!(
                list.tasks
                    .iter()
                    .find(|t| t.title == *title)
                    .map(|t| t.status),
                Some(*status),
                "{list:?}"
            );
        }
        list
    }
}

pub(super) fn stops(runtime: &Runtime) {
    let mut peer = Peer::new(runtime);
    let first = peer.start_turn("foreground");
    let batch = Command::StopSubAgents {
        runtime_id: RUNTIME_ID.into(),
        conversation_id: peer.id.clone(),
    };
    if let Some(work) = &runtime.background {
        (work.start)(&mut peer);
        peer.fence();
        assert!(peer.snapshot().unwrap().follow_up.can_stop_sub_agents);
        (work.exact)(&mut peer);
        let result = peer.begin(batch);
        (work.batch)(&mut peer, result);
        let snapshot = peer.snapshot().unwrap();
        assert_eq!(snapshot.run_state, RunState::Running);
        assert!(snapshot.actions.can_cancel);
        (work.finish)(&mut peer);
        peer.signal(Signal::Completed, &first);
    } else {
        assert!(!peer.snapshot().unwrap().follow_up.can_stop_sub_agents);
        let before = peer.writes();
        let failure = peer
            .execute(batch)
            .err()
            .expect("background stop unsupported");
        assert!(
            failure.message.contains("没有可停止的后台工作"),
            "{failure:?}"
        );
        assert_eq!(peer.writes(), before);
        assert!(peer.snapshot().unwrap().actions.can_cancel);
        peer.stop();
        peer.signal(Signal::Cancelled, &first);
    }
    peer.snapshot_when("parent ended", first_turn_ended);
    if runtime.background.is_some() {
        peer.done_retained();
    } else {
        peer.done();
    }
}

fn lease(runtime: &Runtime) {
    let work = runtime.background.as_ref().unwrap();
    let mut peer = Peer::registered(runtime);
    let model = (runtime.next)();
    let configure = Command::SetRuntimeModelAutoCompaction {
        runtime_id: RUNTIME_ID.into(),
        model: model.clone(),
        setting: Some(work.setting.clone()),
    };
    if work.configure_before_launch {
        peer.execute(configure.clone()).unwrap();
    }
    peer.create();
    let first = peer.start_turn("foreground");
    (work.lease)(&mut peer, &first);
    peer.fence();
    if !work.configure_before_launch {
        // Pi loads reserves for all models at launch. Change the map while this host is leased.
        peer.execute(configure).unwrap();
    }
    let head = peer.queue_with("after settlement", Some(model));
    peer.signal(Signal::Completed, &first);
    let waiting = |s: DeliveredSnapshot| {
        assert_eq!(queue_ids(&s), [head.as_str()]);
        assert_eq!(
            s.follow_up.waiting,
            Some(QueueWait::SubAgents),
            "C07 relaunch must wait for settlement"
        );
    };
    // A frame is readable here before its writer records completion, and Claude reports
    // Control for that moment. Both samples wait it out so they see the lease.
    let settled = |s: &DeliveredSnapshot| {
        first_turn_ended(s) && s.follow_up.waiting != Some(QueueWait::Control)
    };
    waiting(peer.snapshot_when("foreground settled", settled));
    (work.pending)(&mut peer);
    peer.fence();
    waiting(peer.snapshot_when("partial background settlement", settled));
    assert_eq!(peer.requests(runtime.prompt).len(), 1);
    (work.release)(&mut peer);
    peer.expect_eof();
    peer.snapshot_when("C07 queue re-evaluated after lease release", |s| {
        assert!(
            s.follow_up.paused.is_none(),
            "C07 queue paused on release: {:?}",
            s
        );
        s.follow_up.waiting != Some(QueueWait::SubAgents)
    });
    (work.prepare)(&mut peer);
    let next = peer.prompt("after settlement");
    assert_ne!(next["pid"], first["pid"]);
    peer.signal(Signal::Accepted, &next);
    peer.signal(Signal::Echo, &next);
    peer.signal(Signal::Completed, &next);
    peer.snapshot_when("recomputed queue drained", |s| {
        s.follow_up.queue.is_empty() && s.run_state == RunState::Idle
    });
    peer.done_retained();
    assert_eq!(peer.requests(runtime.prompt).len(), 2);
}

#[test]
fn codex_c07_initial_idle_keeps_lease() {
    lease(&CODEX)
}
#[test]
fn claude_c07_task_keeps_lease() {
    lease(&CLAUDE)
}
#[test]
fn pi_c07_notification_keeps_lease() {
    lease(&PI)
}

pub(super) fn child(peer: &mut Peer, id: &str, active: bool) {
    if active {
        peer.native(json!({"method":"thread/started","params":{"thread":{"id":id,"parentThreadId":runtime::THREAD}}}));
        peer.native(json!({"method":"thread/status/changed","params":{"threadId":id,"status":{"type":"active","activeFlags":[]}}}));
        peer.native(json!({"method":"turn/started","params":{"threadId":id,"turn":{"id":format!("turn-{id}")}}}));
    } else {
        peer.native(json!({"method":"turn/completed","params":{"threadId":id,"turn":{"id":format!("turn-{id}"),"status":"interrupted"}}}));
    }
}

pub(super) const CHILDREN: Work = Work {
    start: |p| {
        p.native(json!({"method":"turn/started","params":{
            "threadId":"unrelated","turn":{"id":"outside"}
        }}));
        p.fence();
        assert!(!p.snapshot().unwrap().follow_up.can_stop_sub_agents);
        for id in ["selected", "child-a", "child-b"] {
            child(p, id, true)
        }
    },
    exact: |p| {
        p.native(json!({"method":"thread/status/changed","params":{
            "threadId":"child-a","status":{"type":"active","activeFlags":["waitingOnUserInput"]}
        }}));
        p.fence();
        let Response::ReadConversationActivity(activity) = p
            .execute(Command::ReadConversationActivity { since: 0 })
            .unwrap()
        else {
            panic!("active child")
        };
        let id = format!("{RUNTIME_ID}:child-a");
        let waiting = activity
            .sessions
            .iter()
            .find(|entry| entry.conversation_id == id)
            .unwrap();
        assert_eq!(waiting.parent_conversation_id.as_ref(), Some(&p.id));
        assert_eq!(
            waiting.attention_count, 0,
            "a flag cannot open another actionable request"
        );
        assert!(!waiting.needs_attention);
        let Response::ReadAgentRows(rows) = p
            .execute(Command::ReadAgentRows {
                runtime_id: RUNTIME_ID.into(),
                conversation_id: p.id.clone(),
            })
            .unwrap()
        else {
            panic!("agent rows")
        };
        let row = rows
            .rows
            .iter()
            .find(|row| row.conversation_id == id)
            .unwrap();
        assert_eq!(row.status, velune_application_api::AgentStatus::Waiting);
        assert!(
            !rows
                .rows
                .iter()
                .any(|row| row.conversation_id.ends_with(":unrelated"))
        );
        let Response::ReadSnapshot(selected) = p
            .execute(Command::ReadSnapshot {
                runtime_id: RUNTIME_ID.into(),
                conversation_id: format!("{RUNTIME_ID}:selected"),
            })
            .unwrap()
        else {
            panic!("selected child")
        };
        assert_eq!(
            selected
                .snapshot
                .unwrap()
                .conversation
                .parent_conversation_id
                .as_ref(),
            Some(&p.id)
        );
        let command = p.begin(Command::Cancel {
            runtime_id: RUNTIME_ID.into(),
            conversation_id: format!("{RUNTIME_ID}:selected"),
        });
        let stop = p.read("turn/interrupt");
        assert_eq!(
            stop["params"],
            json!({"threadId":"selected","turnId":"turn-selected"})
        );
        p.signal(Signal::StopAccepted, &stop);
        response(command).unwrap();
        child(p, "selected", false);
        p.fence();
        assert_eq!(p.requests("turn/interrupt").len(), 1);
    },
    batch: |p, result| {
        let mut targets = Vec::new();
        for _ in 0..2 {
            let request = p.read("turn/interrupt");
            assert_eq!(request["method"], "turn/interrupt");
            let target = &request["params"]["threadId"];
            targets.push(target.as_str().unwrap().to_owned());
            p.signal(
                if target == "child-b" {
                    Signal::Rejected
                } else {
                    Signal::StopAccepted
                },
                &request,
            );
        }
        targets.sort();
        assert_eq!(targets, ["child-a", "child-b"]);
        let failure = response(result).err().expect("partial stop");
        assert_eq!(failure.code, "runtime_operation_completed");
        assert!(
            failure.message.contains("1/2") && failure.message.contains("child-b"),
            "{failure:?}"
        );
    },
    finish: |p| {
        for id in ["child-a", "child-b"] {
            child(p, id, false)
        }
    },
    configure_before_launch: true,
    setting: AutoCompactionSetting::Codex {
        token_limit: 100_000,
    },
    lease: |p, r| {
        let thread = &r["params"]["threadId"];
        p.native(json!({"method":"item/completed","params":{"threadId":thread,"turnId":format!("turn-{}",r["id"]),
            "item":{"type":"collabAgentToolCall","id":"spawn","tool":"spawnAgent","status":"completed",
                "senderThreadId":thread,"receiverThreadIds":["new-child"],
                "agentsStates":{"new-child":{"status":"pendingInit"}}}}}));
        p.native(json!({"method":"thread/status/changed","params":{"threadId":"new-child","status":{"type":"idle"}}}));
    },
    prepare: |_| {},
    pending: |p| {
        assert!(!p.snapshot().unwrap().follow_up.can_stop_sub_agents);
        child(p, "new-child", true);
    },
    release: |p| child(p, "new-child", false),
};

#[test]
fn quit_allows_idle_codex_with_terminal_inventory_in_flight() {
    let runtime = Runtime {
        gates: &["thread/backgroundTerminals/list"],
        ..CODEX
    };
    let mut peer = Peer::new(&runtime);
    let turn = peer.start_turn("foreground");
    peer.signal(Signal::Completed, &turn);
    peer.snapshot_when("foreground ended", first_turn_ended);
    peer.tasks(true);
    let inventory = peer.read("terminal inventory");
    assert_eq!(inventory["method"], "thread/backgroundTerminals/list");

    let impact = peer.app.shutdown_impact().unwrap();
    let closed = peer.app.close(false);
    assert_eq!(
        impact.stopping_work_count, 0,
        "{impact:?}, close: {closed:?}"
    );
    assert_eq!(impact.blocking_failure, None);
    assert!(impact.affected_work.is_empty());
    closed.unwrap();
}

#[test]
fn quit_still_protects_a_running_codex_turn() {
    const TITLE: &str = "检查退出提示中的会话标题";
    let runtime = Runtime {
        fixture: |cwd| {
            let mut fixture = (CODEX.fixture)(cwd);
            fixture["bootstrap"]["thread/start"]["thread"]["name"] = json!(TITLE);
            fixture
        },
        ..CODEX
    };
    let mut peer = Peer::new(&runtime);
    let turn = peer.start_turn(TITLE);
    peer.snapshot_when("conversation title", |snapshot| {
        snapshot.conversation.title.display_text() == TITLE
    });
    let impact = peer.app.shutdown_impact().unwrap();
    assert_eq!(impact.stopping_work_count, 1);
    assert!(
        impact.affected_work.iter().any(|work| {
            work.kind == velune_application_api::ShutdownWorkKind::Turn && work.id == peer.id
        }),
        "{impact:?}"
    );
    let refusal = peer.app.close(false).unwrap_err();
    assert_eq!(refusal.class(), velune_application::FailureClass::Busy);
    assert!(refusal.message.contains(TITLE), "{refusal}");
    assert!(!refusal.message.contains(&peer.id), "{refusal}");
    assert_eq!(
        refusal.diagnostics.shutdown_work_ids(),
        std::slice::from_ref(&peer.id)
    );
    peer.signal(Signal::Completed, &turn);
    peer.snapshot_when("foreground ended", first_turn_ended);
    peer.done();
}

#[test]
fn quit_can_stop_pi_once_the_user_accepts() {
    let mut peer = Peer::new(&PI);
    peer.start_turn("foreground");
    assert_eq!(
        peer.app.close(false).unwrap_err().class(),
        velune_application::FailureClass::Busy
    );
    peer.app.close(true).unwrap();
    peer.expect_eof();
}

#[test]
fn codex_c07_terminal_inventory() {
    let runtime = Runtime {
        gates: &[
            "thread/backgroundTerminals/terminate",
            "thread/backgroundTerminals/list",
        ],
        ..CODEX
    };
    let mut p = Peer::new(&runtime);
    let first = p.start_turn("foreground");
    p.tasks(true);
    let list = |p: &mut Peer, ids: &[&str]| {
        let request = p.read("terminal list");
        assert_eq!(request["method"], "thread/backgroundTerminals/list");
        assert_eq!(request["params"]["threadId"], first["params"]["threadId"]);
        let entries = ids
            .iter()
            .map(|id| json!({"itemId":id,"processId":format!("process-{id}"),"command":id}))
            .collect::<Vec<_>>();
        p.native(json!({"id":request["id"],"result":{"data":entries,"nextCursor":null}}));
    };
    list(&mut p, &["a", "b"]);
    p.fence();
    let impact = p.app.shutdown_impact().unwrap();
    assert_eq!(impact.stopping_work_count, 1, "one session, two terminals");
    let background = impact
        .affected_work
        .iter()
        .find(|w| w.kind == velune_application_api::ShutdownWorkKind::BackgroundTask)
        .unwrap();
    let context = background.session.as_ref().unwrap();
    assert_eq!(context.terminal_count, 2);
    assert!(!context.detaches && !context.runtime_name.is_empty());
    assert_eq!(context.turn_source, None);
    p.stop_task("a");
    let stop = p.read("terminal stop");
    assert_eq!(stop["method"], "thread/backgroundTerminals/terminate");
    assert_eq!(stop["params"]["processId"], "process-a");
    p.native(json!({"id":stop["id"],"result":{"terminated":true}}));
    list(&mut p, &["b"]);
    p.states(&[("a", Status::Unknown), ("b", Status::Running)]);
    for (id, status) in [("a", "failed"), ("b", "completed")] {
        p.native(json!({"method":"item/completed","params":{"threadId":first["params"]["threadId"],"turnId":format!("turn-{}",first["id"]),
            "item":{"type":"commandExecution","id":id,"source":"unifiedExecStartup","processId":format!("process-{id}"),"status":status}}}));
    }
    p.states(&[("a", Status::Cancelled), ("b", Status::Completed)]);
    p.signal(Signal::Completed, &first);
    p.snapshot_when("parent ended", first_turn_ended);
    p.done();
}

fn task(p: &mut Peer, id: &str, run: &str, status: &str) {
    p.native(json!({"type":"system","subtype":if status=="running" {"task_started"}else{"task_notification"},
        "task_id":id,"run_id":run,"task_type":"local_bash","description":id,"status":status}));
}
fn task_ack(p: &mut Peer, r: &Value, ok: bool) {
    p.native(
        json!({"type":"control_response","response":{"request_id":r["request_id"],
        "subtype":if ok{"success"}else{"error"},"response":{},"error":"rejected"}}),
    );
}

pub(super) const TASKS: Work = Work {
    start: |p| {
        for id in ["one", "two", "three"] {
            task(p, id, id, "running")
        }
    },
    exact: |p| {
        p.stop_task("one");
        let r = p.read("stop_task");
        assert_eq!(r["request"], json!({"subtype":"stop_task","task_id":"one"}));
        task_ack(p, &r, true);
        p.states(&[("one", Status::Stopping), ("two", Status::Running)]);
        task(p, "one", "one", "stopped");
        p.states(&[("one", Status::Cancelled)]);
    },
    batch: |p, result| {
        for _ in 0..2 {
            let r = p.read("stop_task");
            assert_eq!(r["method"], "stop_task");
            task_ack(p, &r, r["request"]["task_id"] == "two");
        }
        response(result).unwrap();
        let list = p.states(&[("two", Status::Stopping), ("three", Status::Running)]);
        assert!(list.issue.is_some());
        assert!(p.requests("interrupt").is_empty());
    },
    finish: |p| {
        for id in ["two", "three"] {
            task(p, id, id, "completed")
        }
    },
    lease: |p, _| {
        task(p, "shell", "old", "running");
        task(p, "shell", "new", "running")
    },
    prepare: |_| {},
    pending: |p| task(p, "shell", "old", "completed"),
    release: |p| {
        task(p, "shell", "new", "completed");
        p.native(json!({"type":"system","subtype":"session_state_changed","state":"idle"}));
    },
    configure_before_launch: true,
    setting: AutoCompactionSetting::Claude {
        window_tokens: 700_000,
    },
};

fn host(p: &mut Peer, r: Option<&Value>, tasks: &[(&str, &str)], extra: Value) {
    let items = tasks
        .iter()
        .map(|(id, status)| {
            json!({"id":id,"kind":"shell","description":id,"status":status,
        "canStop":true,"notifyOnCompletion":*status=="completed"})
        })
        .collect::<Vec<_>>();
    let targets = tasks
        .iter()
        .filter(|(_, s)| *s == "running")
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    let mut data = json!({"version":1,"kind":"snapshot","tasks":items,"parentSessionFile":p.root.join("pi-session.jsonl"),
        "stopTargets":{"taskIds":targets,"childRunIds":[]}});
    data.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    p.root.write("background", data.to_string());
    p.native(json!({"type":"extension_ui_request","method":"setStatus","statusKey":"velune.background-work-v1","statusText":data.to_string()}));
    if let Some(request) = r {
        p.native(json!({"type":"response","command":"prompt","id":request["id"],"success":true,"data":{"disposition":"handled"}}));
    }
}
pub(super) const HOST: Work = Work {
    start: |p| {
        host(
            p,
            None,
            &[("one", "running"), ("two", "running"), ("three", "running")],
            json!({}),
        )
    },
    exact: |p| {
        p.stop_task("one");
        let r = p.read("Pi stop_task");
        assert_eq!(
            r["operation"],
            json!({"operation":"stop_task","taskId":"one"})
        );
        host(
            p,
            Some(&r),
            &[
                ("one", "stopping"),
                ("two", "running"),
                ("three", "running"),
            ],
            json!({}),
        );
        p.states(&[("one", Status::Stopping), ("two", Status::Running)]);
    },
    batch: |p, result| {
        let r = p.read("Pi stop_all");
        assert_eq!(
            r["operation"],
            json!({"operation":"stop_all","taskIds":["two","three"],"childRunIds":[]})
        );
        host(
            p,
            Some(&r),
            &[("two", "stopping"), ("three", "running")],
            json!({"stopResults":[
            {"taskId":"two","outcome":"accepted"},{"taskId":"three","outcome":"rejected","error":"denied"}]}),
        );
        response(result).unwrap();
        let list = p.states(&[("two", Status::Stopping), ("three", Status::Running)]);
        let issue = list.issue.unwrap();
        assert!(issue.contains("three") && issue.contains("denied") && !issue.contains("two"));
        assert!(p.requests("abort").is_empty());
    },
    finish: |p| host(p, None, &[], json!({})),
    lease: |p, _| host(p, None, &[("one", "running")], json!({})),
    prepare: |p| {
        let model = p.read("set_model");
        assert_eq!(model["modelId"], "beta");
        p.native(json!({"type":"response","id":model["id"],"command":"set_model","success":true,"data":{"provider":"synthetic","id":"beta"}}));
    },
    pending: |p| {
        host(
            p,
            None,
            &[("one", "completed")],
            json!({"persistedNotificationIds":["other"]}),
        )
    },
    release: |p| host(p, None, &[], json!({"persistedNotificationIds":["one"]})),
    configure_before_launch: false,
    setting: AutoCompactionSetting::Pi {
        reserve_tokens: 8192,
    },
};

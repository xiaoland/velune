use super::*;

mod control;
mod models;
mod queue;

struct AcpControlPeer {
    fixture: Fixture,
    app: ApplicationService,
    id: String,
    selection: Option<crate::ModelSelection>,
}

impl AcpControlPeer {
    fn new(kind: crate::conversation::RuntimeKind, can_load: bool) -> Self {
        let fixture = Fixture(TempRoot::new("acp-control-peer"));
        let binary = fixture.0.join("peer");
        fs::write(&binary, include_str!("fixtures/acp_control.py")).unwrap();
        if can_load {
            fs::write(fixture.0.join("can-load"), []).unwrap();
        }
        Self::launch(fixture, &binary, kind)
    }

    fn launch(fixture: Fixture, binary: &Path, kind: crate::conversation::RuntimeKind) -> Self {
        use crate::conversation::RuntimeKind;
        fs::set_permissions(binary, fs::Permissions::from_mode(0o700)).unwrap();
        let app = open_control_service(&fixture);
        let runtime = crate::config::RuntimeInstance {
            enabled: true,
            id: "synthetic".into(),
            name: "Synthetic ACP peer".into(),
            type_id: kind,
            gateway_id: "default".into(),
            settings: BTreeMap::from([
                ("binary".into(), binary.to_string_lossy().into_owned()),
                ("nodeBinary".into(), "/usr/bin/python3".into()),
                ("agentDir".into(), fixture.0.to_string_lossy().into_owned()),
            ]),
        };
        let execution = crate::RuntimeExecution {
            home: crate::RuntimeHome::Managed { remote_root: None },
            ..Default::default()
        };
        let execute = |command| app.execute(ClientViewId("control-view".into()), command);
        execute(if kind == RuntimeKind::Acp {
            Command::UpsertAcpRuntime {
                runtime,
                execution,
                launch: crate::AcpLaunch::default(),
            }
        } else {
            Command::UpsertRuntimeWithExecution { runtime, execution }
        })
        .unwrap();
        let selection = (kind == RuntimeKind::DeepSeek).then(|| crate::ModelSelection::Native {
            provider_id: Some("provider".into()),
            model_id: "model".into(),
        });
        let Response::CreateConversation(created) = execute(Command::CreateConversation {
            runtime_id: "synthetic".into(),
            cwd: Some(fixture.0.to_string_lossy().into_owned()),
            temporary: false,
            project: None,
            selection: selection.clone(),
        })
        .unwrap() else {
            panic!("create response")
        };
        Self {
            fixture,
            app,
            id: created.snapshot.unwrap().conversation.id,
            selection,
        }
    }

    fn execute(&self, command: Command) -> Result<Response, Failure> {
        self.app
            .execute(ClientViewId("control-view".into()), command)
    }

    fn send(&self, text: &str) -> Result<Response, Failure> {
        self.execute(Command::SendTurn {
            submission_id: None,
            source_runtime_id: "synthetic".into(),
            conversation_id: self.id.clone(),
            target_runtime_id: "synthetic".into(),
            selection: self.selection.clone(),
            turn: control_turn(text),
        })
    }

    fn snapshot(&self) -> crate::DeliveredSnapshot {
        control_snapshot(&self.app, &self.id)
    }

    fn disconnect(&self) -> crate::DeliveredSnapshot {
        self.send("disconnect").unwrap();
        fs::write(self.fixture.0.join("disconnect-now"), []).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match self.execute(Command::ReadSnapshot {
                runtime_id: "synthetic".into(),
                conversation_id: self.id.clone(),
            }) {
                Ok(Response::ReadSnapshot(result)) => {
                    let snapshot = result.snapshot.unwrap();
                    if snapshot.run_state == crate::conversation::RunState::Failed {
                        return snapshot;
                    }
                }
                Err(error) if error.message.contains("运行时事件读取失败") => {}
                Err(error) => panic!("unexpected failure after disconnect: {error:?}"),
                Ok(_) => panic!("snapshot response"),
            }
            assert!(
                Instant::now() < deadline,
                "peer disconnect was not projected"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wire(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(self.fixture.0.join("wire"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

#![cfg(unix)]

use serde_json::Value;
use std::{collections::BTreeMap, sync::mpsc, time::Duration};
use velune_application::{
    ApplicationService, ClientViewId, Command, Failure, FailureClass, ModelSelection, Options,
    Response, RuntimeExecution, RuntimeHome, RuntimeTransport, config::RuntimeInstance,
    conversation::RuntimeKind,
};
use velune_test_support::{TempRoot, wait_until};

struct Fixture {
    root: TempRoot,
    service: ApplicationService,
    runtime: RuntimeInstance,
    execution: RuntimeExecution,
}

impl Fixture {
    fn send(&self, command: Command) -> Result<Response, Failure> {
        self.service
            .execute(ClientViewId("pi-catalog".into()), command)
    }

    fn read_catalog(&self) -> Result<Response, Failure> {
        self.send(Command::ReadRuntimeModels {
            runtime_id: self.runtime.id.clone(),
            conversation_id: None,
            project: None,
            model_id: None,
            mode: Default::default(),
        })
    }
}

fn fixture() -> Fixture {
    let root = TempRoot::new("pi-catalog");
    let resources = root.dir("resources");
    for name in include_str!("../../agent-runtime/resource-scripts.txt").lines() {
        root.write(resources.join(name), []);
    }
    let bootstrap = velune_test_support::REMOTE_BOOTSTRAP.as_bytes();
    let ssh = root.executable(
        "ssh",
        include_str!("fixtures/pi-catalog-ssh.py")
            .replace("BOOTSTRAP_BYTES", &bootstrap.len().to_string()),
    );
    let service = ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: resources,
    })
    .unwrap();
    let runtime = RuntimeInstance {
        enabled: true,
        id: "synthetic-pi".into(),
        name: "Synthetic Pi".into(),
        type_id: RuntimeKind::Pi,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), "/synthetic/pi".into()),
            ("nodeBinary".into(), "/synthetic/node".into()),
        ]),
    };
    let execution = RuntimeExecution {
        transport: RuntimeTransport::Ssh {
            binary: ssh.to_str().unwrap().into(),
            destination: "synthetic.invalid".into(),
            port: None,
        },
        home: RuntimeHome::Managed {
            remote_root: Some("/synthetic/homes".into()),
        },
        remote_resources_directory: Some("/synthetic/helpers".into()),
    };
    let fixture = Fixture {
        root,
        service,
        runtime,
        execution,
    };
    fixture
        .send(Command::UpsertRuntimeWithExecution {
            runtime: fixture.runtime.clone(),
            execution: fixture.execution.clone(),
        })
        .unwrap();
    fixture
}

#[test]
fn pi_catalog_prepares_the_remote_home_once_and_answers_later_reads_from_the_host() {
    let fixture = fixture();

    for _ in 0..2 {
        let Response::ReadRuntimeModels(models) = fixture.read_catalog().unwrap() else {
            panic!("expected a runtime model catalog");
        };
        assert!(
            models
                .retained_models()
                .unwrap_or_default()
                .iter()
                .any(|model| {
                    model.selection
                        == ModelSelection::Native {
                            provider_id: Some("synthetic".into()),
                            model_id: "example".into(),
                        }
                })
        );
    }

    let operations = fixture.root.read("ssh-operations.jsonl");
    let operations = operations
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    let kinds = operations
        .iter()
        .map(|request| request["operation"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        ["mkdir", "mkdir", "write_resources", "launch",],
        "the second read must not touch the remote again"
    );
    let home = operations[0]["path"].as_str().unwrap();
    assert!(home.starts_with("/synthetic/homes/"));
    assert_eq!(operations[1]["path"], format!("{home}/.pi/agent"));
}

/// Fails when a read that cannot be answered from the host's memory (here: the runtime was
/// reconfigured, so the remembered list no longer applies) installs the helpers again.
#[test]
fn a_catalog_read_that_misses_reuses_the_helpers_already_installed() {
    let fixture = fixture();
    fixture.read_catalog().unwrap();
    let mut runtime = fixture.runtime.clone();
    runtime
        .settings
        .insert("binary".into(), "/synthetic/pi-next".into());
    fixture
        .send(Command::UpsertRuntimeWithExecution {
            runtime,
            execution: fixture.execution.clone(),
        })
        .unwrap();
    fixture.read_catalog().unwrap();

    let kinds = fixture
        .root
        .read("ssh-operations.jsonl")
        .lines()
        .map(|line| {
            serde_json::from_str::<Value>(line).unwrap()["operation"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [
            "mkdir",
            "mkdir",
            "write_resources",
            "launch",
            "mkdir",
            "mkdir",
            "launch"
        ],
        "the second prepare reuses the installed helpers"
    );
}

#[test]
fn pending_catalog_keeps_owner_available_and_rejects_models_from_changed_runtime() {
    let fixture = fixture();
    fixture.root.touch("hold-catalog");
    std::thread::scope(|threads| {
        let catalog = threads.spawn(|| fixture.read_catalog());
        assert!(
            fixture
                .root
                .wait_for("catalog-entered", Duration::from_secs(5))
        );
        let (done, result) = mpsc::channel();
        let fixture = &fixture;
        let other = threads.spawn(move || {
            let home = fixture.send(Command::ReadRuntimeHomeDirectory {
                runtime_id: fixture.runtime.id.clone(),
            });
            let mut runtime = fixture.runtime.clone();
            runtime
                .settings
                .insert("binary".into(), "/synthetic/new-pi".into());
            let saved = fixture.send(Command::UpsertRuntimeWithExecution {
                runtime,
                execution: fixture.execution.clone(),
            });
            let _ = done.send((home, saved));
        });
        let concurrent = result.recv_timeout(Duration::from_secs(3));
        fixture.root.touch("release-catalog");
        let (home, saved) = concurrent
            .expect("runtime home read and save must finish while the remote model query waits");
        assert!(matches!(
            home.unwrap(),
            Response::ReadRuntimeHomeDirectory(Some(_))
        ));
        assert!(matches!(
            saved.unwrap(),
            Response::UpsertRuntimeWithExecution(_)
        ));
        let Err(failure) = catalog.join().unwrap() else {
            panic!("discard models read from the previous executable");
        };
        assert_eq!(failure.class(), FailureClass::Stale);
        other.join().unwrap();
    });
}

#[test]
fn waiting_catalogs_leave_capacity_for_configuration_history() {
    let fixture = fixture();
    fixture.root.touch("hold-catalog");
    std::thread::scope(|threads| {
        let first = threads.spawn(|| fixture.read_catalog());
        assert!(
            fixture
                .root
                .wait_for("catalog-entered", Duration::from_secs(5))
        );
        let second = threads.spawn(|| fixture.read_catalog());
        let both_readers_entered = wait_until(Duration::from_millis(750), || {
            fixture.root.read("catalog-readers").lines().count() == 2
        });

        let (done, result) = mpsc::channel();
        let fixture = &fixture;
        threads.spawn(move || {
            let _ = done.send(fixture.send(Command::ReadConfiguration));
        });
        let configuration = result.recv_timeout(Duration::from_secs(1));
        fixture.root.touch("release-catalog");
        for catalog in [first, second] {
            assert!(matches!(
                catalog.join().unwrap().unwrap(),
                Response::ReadRuntimeModels(_)
            ));
        }
        assert!(
            matches!(configuration, Ok(Ok(Response::ReadConfiguration(_)))),
            "configuration blocked with both catalog readers active: {both_readers_entered}"
        );
    });
}

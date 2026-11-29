//! The native Pi catalog shares one captured execution host with its helper setup.
#![cfg(unix)]

use serde_json::Value;
use std::collections::BTreeMap;
use velune_application::{
    ApplicationService, ClientViewId, Command, ModelSelection, Options, Response, RuntimeExecution,
    RuntimeHome, RuntimeTransport, config::RuntimeInstance, conversation::RuntimeKind,
};
use velune_test_support::TempRoot;

#[test]
fn pi_catalog_prepares_remote_home_once_per_read_and_reuses_the_installed_helpers() {
    let root = TempRoot::new("pi-catalog");
    let resources = root.dir("resources");
    for name in include_str!("../../agent-runtime/resource-scripts.txt").lines() {
        root.write(resources.join(name), []);
    }
    let ssh = root.executable("ssh", include_str!("fixtures/pi-catalog-ssh.py"));
    let service = ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: resources,
    })
    .unwrap();
    let execute = |command| {
        service
            .execute(ClientViewId("pi-catalog".into()), command)
            .unwrap()
    };
    execute(Command::UpsertRuntimeWithExecution {
        runtime: RuntimeInstance {
            enabled: true,
            id: "synthetic-pi".into(),
            name: "Synthetic Pi".into(),
            type_id: RuntimeKind::Pi,
            gateway_id: "default".into(),
            settings: BTreeMap::from([
                ("binary".into(), "/synthetic/pi".into()),
                ("nodeBinary".into(), "/synthetic/node".into()),
            ]),
        },
        execution: RuntimeExecution {
            transport: RuntimeTransport::Ssh {
                binary: ssh.to_str().unwrap().into(),
                destination: "synthetic.invalid".into(),
                port: None,
            },
            home: RuntimeHome::Managed {
                remote_root: Some("/synthetic/homes".into()),
            },
            remote_resources_directory: Some("/synthetic/helpers".into()),
        },
    });

    for _ in 0..2 {
        let Response::ReadRuntimeModels(models) = execute(Command::ReadRuntimeModels {
            runtime_id: "synthetic-pi".into(),
        }) else {
            panic!("expected a runtime model catalog");
        };
        assert!(models.iter().any(|model| {
            model.selection
                == ModelSelection::Native {
                    provider_id: Some("synthetic".into()),
                    model_id: "example".into(),
                }
        }));
    }

    let operations = root.read("ssh-operations.jsonl");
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
        [
            "mkdir", "mkdir", "write", "launch", "mkdir", "mkdir", "launch"
        ]
    );
    let home = operations[0]["path"].as_str().unwrap();
    assert!(home.starts_with("/synthetic/homes/"));
    assert_eq!(operations[1]["path"], format!("{home}/.pi/agent"));
}

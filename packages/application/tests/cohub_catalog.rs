#![cfg(unix)]

use std::collections::BTreeMap;
use velune_application::{
    ApplicationService, ClientViewId, Command, ModelSelection, Options, Response, RuntimeExecution,
    RuntimeHome, config::RuntimeInstance, conversation::RuntimeKind,
};
use velune_test_support::TempRoot;

#[test]
fn cohub_catalog_uses_selected_project_or_conversation_space() {
    let root = TempRoot::new("cohub-catalog");
    let node = root.executable(
        "node",
        r#"#!/usr/bin/env python3
import json
import sys

if sys.argv[1:] == ["--version"]:
    print("v24.0.0")
    sys.exit(0)

request = json.load(sys.stdin)
if request["operation"] == "models":
    space = request.get("spaceId", "default-space")
    model = space + ("/" + request["harness"] if request.get("harness") else "")
    print(json.dumps({"models": [{"id": model, "name": model}]}))
elif request["operation"] == "list_active":
    print(json.dumps({"activeConversationIds": []}))
else:
    assert request["operation"] == "list"
    print(json.dumps({
        "projects": [{"id": "project-space", "name": "Selected Space", "kind": {
            "kind": "cohubSpace", "runtime": {
                "kind": "local", "connected": True, "runtimeId": "registration-current",
                "harnesses": ["claude"],
            },
        }}],
        "assignments": {},
        "conversations": [],
        "cohubAccount": {"id": "account", "spaceIds": ["project-space"]},
    }))
"#,
    );
    let application = ApplicationService::open(Options {
        home_directory: root.dir("state"),
        resources_directory: root.dir("resources"),
    })
    .unwrap();
    let send = |command| {
        application
            .execute(ClientViewId("cohub-space-catalog".into()), command)
            .unwrap()
    };
    let runtime = RuntimeInstance {
        id: "synthetic-cohub".into(),
        name: "Synthetic Cohub".into(),
        enabled: true,
        type_id: RuntimeKind::Cohub,
        gateway_id: "default".into(),
        settings: BTreeMap::from([
            ("binary".into(), "/synthetic/cohub".into()),
            ("nodeBinary".into(), node.to_string_lossy().into_owned()),
        ]),
    };
    let runtime_id = runtime.id.clone();
    send(Command::UpsertRuntimeWithExecution {
        runtime,
        execution: RuntimeExecution {
            home: RuntimeHome::Managed { remote_root: None },
            ..RuntimeExecution::default()
        },
    });
    let conversation = format!("{runtime_id}:thread-space/thread");
    let catalog = |conversation_id, project| {
        let Response::ReadRuntimeModels(models) = send(Command::ReadRuntimeModels {
            runtime_id: runtime_id.clone(),
            conversation_id,
            project,
            model_id: None,
            mode: Default::default(),
        }) else {
            panic!("expected scoped runtime models");
        };
        assert_eq!(models.retained_models().unwrap().len(), 1);
        models
            .retained_models()
            .unwrap_or_default()
            .first()
            .unwrap()
            .selection
            .clone()
    };
    let native_model = |space: &str| ModelSelection::Native {
        provider_id: None,
        model_id: space.into(),
    };
    assert_eq!(catalog(None, None), native_model("default-space"));
    assert_eq!(
        catalog(Some(conversation.clone()), None),
        native_model("thread-space")
    );
    use velune_application_api::{
        ProjectLibraryEdit, ProjectLibraryOperation, ProjectLibraryResult, ProjectLocationInput,
    };
    let manage = |operation| {
        let Response::ManageProjectLibrary(result) =
            send(Command::ManageProjectLibrary { operation })
        else {
            panic!("expected a project library result");
        };
        result
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let location = loop {
        // The account's Spaces arrive with the first read of the list.
        send(Command::ReadConfiguration);
        match application.execute(
            ClientViewId("cohub-space-catalog".into()),
            Command::ManageProjectLibrary {
                operation: ProjectLibraryOperation::ConfirmLocation {
                    input: ProjectLocationInput::CohubSpace {
                        runtime_id: runtime_id.clone(),
                        space_id: "project-space".into(),
                    },
                },
            },
        ) {
            Ok(Response::ManageProjectLibrary(ProjectLibraryResult::ConfirmedLocation {
                location,
            })) => break location,
            Ok(_) => panic!("expected a confirmed Space"),
            Err(error) => {
                assert!(std::time::Instant::now() < deadline, "{error}");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    };
    let ProjectLibraryResult::Library {
        library: snapshot, ..
    } = manage(ProjectLibraryOperation::Read)
    else {
        panic!("expected the library");
    };
    manage(ProjectLibraryOperation::Edit {
        revision: snapshot.revision,
        edit: ProjectLibraryEdit::Create {
            name: "Selected Space".into(),
            location: Some(location),
            match_clues: false,
        },
    });
    let Response::ReadConfiguration(configuration) = send(Command::ReadConfiguration) else {
        panic!("expected the configuration to expose the selected Space");
    };
    let project = configuration.working_directory_projects[&runtime_id]
        .iter()
        .find(|project| project.name == "Selected Space")
        .unwrap();
    assert_eq!(
        catalog(Some(conversation), Some(project.project.clone())),
        native_model("project-space")
    );
    let Response::DiscoverAgentHarnesses(candidates) = send(Command::DiscoverAgentHarnesses {
        runtime_id: format!("{runtime_id}@registration-current"),
    }) else {
        panic!("expected a harness for the project runtime");
    };
    let harness = candidates.into_iter().next().unwrap().harness;
    let current = harness.id.clone();
    send(Command::UpsertAgentHarness { harness });
    let read = |runtime_id| {
        application.execute(
            ClientViewId("cohub-space-catalog".into()),
            Command::ReadRuntimeModels {
                runtime_id,
                conversation_id: None,
                project: Some(project.project.clone()),
                model_id: None,
                mode: Default::default(),
            },
        )
    };
    let Response::ReadRuntimeModels(models) = read(current).unwrap() else {
        panic!("expected the imported harness catalog");
    };
    assert_eq!(
        models.retained_models().unwrap()[0].selection,
        native_model("project-space/claude")
    );
    let Err(unknown) = read("unknown-agent".into()) else {
        panic!("an unknown agent had a catalog");
    };
    assert!(unknown.message.contains("unknown-agent"), "{unknown}");
    let Err(stale) = read(format!("{runtime_id}#claude@registration-old")) else {
        panic!("an old registration had a catalog");
    };
    assert_eq!(stale.code, "cohub_registration_mismatch");
    assert!(stale.message.contains("registration-old"), "{stale}");
    assert!(stale.message.contains("registration-current"), "{stale}");
}

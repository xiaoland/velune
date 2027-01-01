use super::*;

#[test]
fn runtime_workspaces_round_trip_over_direct_and_routed_links() {
    run(async {
        let chain = Chain::new(&["workspace-client", "workspace-relay", "workspace-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let source = &chain.devices[0];
        let relay = &chain.devices[1];
        for host in &chain.devices[1..] {
            let connect = |session| async move {
                if host.id == relay.id {
                    source
                        .service
                        .connect_direct_client(&host.id, session)
                        .await
                } else {
                    source.service.connect_client(&host.id, session).await
                }
            };
            let via = if host.id == relay.id {
                Vec::new()
            } else {
                vec![relay.id.clone()]
            };
            let session = ClientSession::new().unwrap();
            let modern = connect(session.clone()).await.unwrap();
            assert_eq!(modern.via_device_ids(), via);

            let list = Command::ListRuntimeWorkspaces {
                runtime_id: RUNTIME.into(),
            };
            let id = modern.next_request_id().unwrap();
            let before = relay.forwards();
            let status = modern
                .submit(id.clone(), view(), execution(), list.clone())
                .await
                .unwrap();
            let catalog = wait_for_reply(&modern, &id, status).await;
            assert!(matches!(
                &catalog,
                RequestStatus::Completed(Ok(reply))
                    if matches!(&reply.response, Response::RuntimeWorkspaceCatalog(value)
                        if value.runtime_id == RUNTIME && value.capabilities.can_list)
            ));
            if !via.is_empty() {
                assert!(relay.forwards() > before);
            }
            host.handler
                .assert_operator(&source.id, &[CommandKind::ListRuntimeWorkspaces]);
            host.handler.calls.lock().unwrap().clear();
            let queried = modern.query(id).await.unwrap();
            assert_eq!(
                serde_json::to_value(queried).unwrap(),
                serde_json::to_value(catalog).unwrap()
            );
            host.handler.assert_idle();
        }
        chain.close().await;
    });
}

#[test]
fn cloudflare_commands_round_trip_over_direct_and_routed_links() {
    run(async {
        let chain = Chain::new(&["cloudflare-client", "cloudflare-relay", "cloudflare-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let source = &chain.devices[0];
        let relay = &chain.devices[1];
        let commands = [
            Command::InspectCloudflareDeployEnvironment,
            Command::ListCloudflareSandboxes {
                endpoint_url: "https://fixture.example.workers.dev".into(),
                auth_token: None,
                runtime_id: None,
            },
            Command::DeployCloudflareSandbox {
                request: CloudflareDeployRequest {
                    worker_name: "fixture".into(),
                    sandbox_id: "test".into(),
                    instance_type: "basic".into(),
                    runtime_name: None,
                    runtime_id: None,
                },
            },
        ];
        for host in &chain.devices[1..] {
            let routed = host.id != relay.id;
            let connect = |session| async move {
                if routed {
                    source.service.connect_client(&host.id, session).await
                } else {
                    source
                        .service
                        .connect_direct_client(&host.id, session)
                        .await
                }
            };
            let session = ClientSession::new().unwrap();
            let modern = connect(session.clone()).await.unwrap();
            assert_eq!(
                modern.via_device_ids(),
                if routed {
                    vec![relay.id.clone()]
                } else {
                    vec![]
                }
            );
            let mut completed = Vec::new();
            for (command, expected) in commands.iter().cloned().zip([
                "cloudflareDeployEnvironment",
                "cloudflareSandboxes",
                "cloudflareSandboxDeployed",
            ]) {
                let id = modern.next_request_id().unwrap();
                let before = relay.forwards();
                let status = modern
                    .submit(id.clone(), view(), execution(), command)
                    .await
                    .unwrap();
                let reply = wait_for_reply(&modern, &id, status).await;
                let RequestStatus::Completed(Ok(application)) = reply else {
                    panic!("Cloudflare response unavailable")
                };
                let response = serde_json::to_value(&application.response).unwrap();
                assert_eq!(response["response"], expected);
                if routed {
                    assert!(relay.forwards() > before);
                }
                completed.push((id, response));
            }
            host.handler
                .assert_operator(&source.id, &commands.each_ref().map(Command::kind));
            host.handler.calls.lock().unwrap().clear();
            exercise_change_feed(&modern, host).await;
            drop(modern);
            let modern = connect(session).await.unwrap();
            for (id, expected) in completed {
                let RequestStatus::Completed(Ok(reply)) = modern.query(id).await.unwrap() else {
                    panic!("Cloudflare result missing after reconnect")
                };
                assert_eq!(serde_json::to_value(reply.response).unwrap(), expected);
            }
            assert!(host.handler.calls.lock().unwrap().is_empty());
        }
        source.handler.assert_idle();
        chain.close().await;
    });
}

#[test]
fn logical_workspaces_round_trip_over_direct_and_routed_links() {
    run(async {
        let chain = Chain::new(&["workspace-client", "workspace-relay", "workspace-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let [source, relay, host] = &chain.devices[..] else {
            unreachable!()
        };
        let input = LogicalWorkspaceInput {
            id: Some("workspace".into()),
            name: "Example".into(),
            description: None,
            default_branch: Some("main".into()),
            repository_url: None,
        };
        let commands = [
            (Command::ListWorkspaces, "workspaceCatalog"),
            (Command::UpsertWorkspace { workspace: input }, "workspace"),
            (
                Command::AttachWorkspaceProjection {
                    workspace_id: "workspace".into(),
                    runtime_id: RUNTIME.into(),
                    runtime_workspace_id: Some("/project".into()),
                    provision: None,
                    branch: None,
                    read_only: false,
                },
                "workspaceProjection",
            ),
            (
                Command::RunRuntimeCommand {
                    request: WorkspaceCommandRequest {
                        workspace_id: Some("workspace".into()),
                        runtime_id: RUNTIME.into(),
                        runtime_path: None,
                        argv: vec!["true".into()],
                        environment: Default::default(),
                        timeout_ms: Some(1000),
                        stdin: None,
                    },
                },
                "runtimeCommand",
            ),
            (
                Command::DetachWorkspaceProjection {
                    workspace_id: "workspace".into(),
                    projection_id: "projection".into(),
                    remove_runtime_workspace: false,
                    recovery: None,
                },
                "workspace",
            ),
            (
                Command::DeleteWorkspace {
                    workspace_id: "workspace".into(),
                },
                "ack",
            ),
        ];
        for (target, routed) in [(relay, false), (host, true)] {
            let connect = |session| async move {
                if routed {
                    source.service.connect_client(&target.id, session).await
                } else {
                    source
                        .service
                        .connect_direct_client(&target.id, session)
                        .await
                }
            };
            let session = ClientSession::new().unwrap();
            let modern = connect(session.clone()).await.unwrap();
            assert_eq!(
                modern.via_device_ids(),
                if routed {
                    vec![relay.id.clone()]
                } else {
                    vec![]
                }
            );
            let mut completed = Vec::new();
            for (command, expected) in &commands {
                let id = modern.next_request_id().unwrap();
                let before = relay.forwards();
                let status = modern
                    .submit(id.clone(), view(), execution(), command.clone())
                    .await
                    .unwrap();
                let RequestStatus::Completed(Ok(reply)) =
                    wait_for_reply(&modern, &id, status).await
                else {
                    panic!("workspace operation did not complete")
                };
                let value = serde_json::to_value(reply.response).unwrap();
                assert_eq!(value["response"], *expected);
                if routed {
                    assert!(relay.forwards() > before);
                }
                completed.push((id, value));
            }
            target.handler.assert_operator(
                &source.id,
                &commands.each_ref().map(|(command, _)| command.kind()),
            );
            target.handler.calls.lock().unwrap().clear();

            exercise_history_operations(&modern, source, relay, target, routed).await;
            drop(modern);
            let modern = connect(session).await.unwrap();
            for (id, expected) in completed {
                let RequestStatus::Completed(Ok(reply)) = modern.query(id).await.unwrap() else {
                    panic!("workspace result missing after reconnect")
                };
                assert_eq!(serde_json::to_value(reply.response).unwrap(), expected);
            }
            target.handler.assert_idle();
        }
        source.handler.assert_idle();
        chain.close().await;
    });
}

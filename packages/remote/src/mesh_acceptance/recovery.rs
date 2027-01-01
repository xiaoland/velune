use super::*;

#[test]
fn restarting_an_offline_member_learns_its_revocation_without_regaining_access() {
    run(async {
        let directory = tempfile::tempdir().unwrap();
        let client = persistent_full_device(directory.path(), "offline-client", 100).await;
        let host = full_device("revoking-host", 200).await;
        pair_devices(&client, &host).await;
        let client_id = client.id.clone();
        client.service.close().await.unwrap();
        host.service.revoke_control(&client_id).unwrap();
        assert!(!host.store.allows_control(&host.id, &client_id).unwrap());
        let learned = |store: &DeviceStore| {
            store
                .export_trust_bundle(None)
                .unwrap()
                .memberships
                .iter()
                .any(|edge| edge.issuer == host.id && edge.subject == client_id && edge.revoked)
        };
        assert!(!learned(&client.store));
        drop(client);

        let resumed = persistent_full_device(directory.path(), "offline-client", 100).await;
        assert_eq!(resumed.id, client_id);
        assert!(matches!(
            resumed
                .service
                .connect_direct_client(&host.id, ClientSession::new().unwrap())
                .await,
            Err(RemoteError::Unauthorized)
        ));
        eventually(
            "reopened member received its revocation from the host",
            || learned(&resumed.store),
        )
        .await;
        resumed.service.close().await.unwrap();
        host.service.close().await.unwrap();
    });
}

#[test]
fn long_query_reports_completion_without_reexecuting_a_cancelled_wait() {
    run(async {
        let chain = Chain::new(&["query-client", "query-relay", "query-host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let controller = chain.connect_last().await;
        let host = &chain.devices[2];
        let relay = &chain.devices[1];
        let client = controller.client().unwrap();
        let id = client.next_request_id().unwrap();
        assert!(matches!(
            client
                .submit(id.clone(), view(), execution(), send(HELD_MESSAGE))
                .await
                .unwrap(),
            RequestStatus::Running
        ));
        eventually("宿主正在执行原请求", || {
            host.handler.sends.load(Ordering::SeqCst) == 1
        })
        .await;
        let query = |wait_ms| {
            client.rpc(Request::Query {
                id: id.clone(),
                trace_context: None,
                wait_ms: Some(wait_ms),
            })
        };
        assert!(matches!(
            query(5).await.unwrap(),
            Reply::Status(RequestStatus::Running)
        ));
        let before = relay.forwards();
        let mut cancelled = Box::pin(query(2_000));
        tokio::select! {
            result = &mut cancelled => panic!("the running query ended early: {:?}", result.err()),
            _ = eventually("中继已转发即将取消的查询", || relay.forwards() > before) => {}
        }
        drop(cancelled);
        let mut waiting = std::pin::pin!(query(2_000));
        tokio::select! {
            result = &mut waiting => panic!("the running query ended early: {:?}", result.err()),
            _ = eventually("中继已转发后续查询", || relay.forwards() >= before + 2) => {}
        }
        assert_eq!(relay.forwards() - before, 2);
        host.handler.finish_held_send.add_permits(1);
        let reply = tokio::time::timeout(Duration::from_millis(500), waiting)
            .await
            .unwrap()
            .unwrap();
        let Reply::Status(status) = reply else {
            panic!("expected request status");
        };
        assert_completed_send(status, host.handler.revision);
        assert_eq!(host.handler.sends.load(Ordering::SeqCst), 1);
        chain.close().await;
    });
}

#[test]
fn dropped_call_leaves_its_original_effect_for_recovery() {
    run(async {
        let chain = Chain::new(&["sender", "via", "owner"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let controller = chain.connect_last().await;
        let (sender, host) = (&chain.devices[0], &chain.devices[2]);
        let mut call = Box::pin(controller.request(view(), execution(), send(HELD_MESSAGE)));
        tokio::select! {
            result = &mut call => panic!("提前结束的请求 {:?}", result.err()),
            _ = eventually("宿主已执行发送", || host.handler.sends.load(Ordering::SeqCst) == 1) => {}
        }
        let pending = sender.store.snapshot().unwrap().pending;
        assert_eq!(pending.len(), 1);
        let id = &pending[0].request_id;
        drop(call);
        host.handler.finish_held_send.add_permits(1);
        eventually("调用方消失后自动取回原结果", || {
            sender
                .store
                .snapshot()
                .unwrap()
                .pending
                .iter()
                .any(|operation| {
                    operation.request_id == *id && operation.status == PendingStatus::Completed
                })
        })
        .await;
        assert_eq!(host.handler.sends.load(Ordering::SeqCst), 1);
        chain.close().await;
    });
}

#[test]
fn unique_relay_failure_recovers_original_target_request_without_reexecuting_effect() {
    run(async {
        let chain = Chain::new(&["synthetic-A", "synthetic-B", "synthetic-C"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let (a, b, c) = (&chain.devices[0], &chain.devices[1], &chain.devices[2]);
        let controller = chain.connect_last().await;
        let original_epoch = controller.status().unwrap().connection_epoch;
        let original_incarnation = controller.descriptor().unwrap().incarnation;
        let relay_addresses = b.service.descriptor().unwrap().direct_addresses;
        let before = b.service.network_state().unwrap().saved.unwrap();
        let caller = controller.clone();
        let request = tokio::spawn(async move {
            caller
                .request(view(), execution(), send(HELD_MESSAGE))
                .await
        });
        eventually("C 已接纳并执行一次副作用", || {
            c.handler.sends.load(Ordering::SeqCst) == 1
        })
        .await;
        let pending = a.store.snapshot().unwrap().pending;
        assert_eq!(pending.len(), 1);
        let original_id = pending[0].request_id.clone();
        assert_eq!(pending[0].peer_id, c.id);
        assert_eq!(original_id.incarnation, original_incarnation);
        assert_eq!(c.handler.completed_sends.load(Ordering::SeqCst), 0);

        b.service.network().unwrap().close().await.unwrap();
        let error = tokio::time::timeout(WAIT, request)
            .await
            .unwrap()
            .unwrap()
            .err()
            .expect("唯一中转失效时不得伪造已完成响应");
        assert_eq!(error.request_id.as_ref(), Some(&original_id));
        assert!(matches!(error.failure, CallFailure::Transport(_)));
        assert_eq!(controller.peer_id(), c.id);
        assert!(
            controller
                .request(view(), execution(), read())
                .await
                .is_err(),
            "唯一中转失效后，A 不应仍可通过隐藏直连访问 C"
        );
        assert_eq!(
            a.store.snapshot().unwrap().pending[0].request_id,
            original_id
        );

        c.handler.finish_held_send.add_permits(1);
        eventually("断路期间 C 继续完成原业务", || {
            c.handler.completed_sends.load(Ordering::SeqCst) == 1
        })
        .await;
        let mut restored = config();
        restored.bind_addresses = relay_addresses;
        assert_ne!(
            restored.bind_addresses, before.bind_addresses,
            "恢复将最初的随机端口配置固定为已公布地址，因此必须产生新配置版本"
        );
        let applied = b
            .service
            .apply_network(NetworkSettingsUpdate {
                expected_revision: before.revision,
                config: restored,
                credentials: before
                    .credentials
                    .iter()
                    .map(|credential| RelayCredentialEdit {
                        url: credential.url.clone(),
                        credential: CredentialEdit::Keep,
                    })
                    .collect(),
                restore_lookup_urls: Vec::new(),
            })
            .await
            .unwrap();
        assert!(matches!(applied.phase, NetworkApplicationPhase::Applied));
        assert_eq!(applied.applied_revision, Some(before.revision + 1));
        assert_eq!(applied.saved.unwrap().revision, before.revision + 1);
        chain.block_shortcuts();
        eventually("原 Controller 自动恢复并查询原请求", || {
            let status = controller.status().unwrap();
            status.phase == ControllerPhase::Connected
                && status.connection_epoch > original_epoch
                && a.store.snapshot().unwrap().pending.iter().any(|operation| {
                    operation.request_id == original_id
                        && operation.peer_id == c.id
                        && operation.status == PendingStatus::Completed
                })
        })
        .await;
        chain.assert_route(&controller);
        assert_eq!(
            controller.descriptor().unwrap().incarnation,
            original_incarnation
        );
        for _ in 0..2 {
            let before = b.forwards();
            let status = controller.query(original_id.clone()).await.unwrap();
            assert_completed_send(status, c.handler.revision);
            assert!(b.forwards() > before, "原结果查询也必须经过恢复后的 B");
        }
        let duplicate = controller
            .client()
            .unwrap()
            .submit(original_id.clone(), view(), execution(), send(HELD_MESSAGE))
            .await
            .unwrap();
        assert_completed_send(duplicate, c.handler.revision);
        c.handler.assert_operator(&a.id, &[CommandKind::SendTurn]);
        assert_eq!(c.handler.sends.load(Ordering::SeqCst), 1);
        assert_eq!(c.handler.completed_sends.load(Ordering::SeqCst), 1);
        a.handler.assert_idle();
        b.handler.assert_idle();
        controller.acknowledge(&original_id).unwrap();
        assert!(a.store.snapshot().unwrap().pending.is_empty());
        chain.close().await;
    });
}

pub(super) fn assert_completed_send(status: RequestStatus, owner_revision: u64) {
    let RequestStatus::Completed(Ok(reply)) = status else {
        panic!(
            "应取回 C 的原请求结果：{}",
            serde_json::to_string(&status).unwrap()
        );
    };
    assert_eq!(reply.revision, Revision(owner_revision));
    let Response::SendTurn(snapshot) = reply.response else {
        panic!("查询必须返回原发送结果");
    };
    assert_eq!(
        snapshot.submitted_message_id,
        Some(format!("synthetic-owner-{owner_revision}-message-1"))
    );
}

#[test]
fn target_revocation_survives_member_alternate_path_stale_proof_and_restart() {
    run(async {
        let home = tempfile::tempdir().unwrap();
        let p = Phone::new("synthetic-primary-phone-P").await;
        let q = Phone::new("synthetic-alternative-phone-Q").await;
        let a = full_device("synthetic-full-A", 100).await;
        let mut c = persistent_full_device(home.path(), "synthetic-full-C", 300).await;
        block_services(&a.service, &c.service, true);
        block_services(&p.service, &q.service, true);
        pair_services(&p.service, &a.service).await;
        pair_services(&p.service, &c.service).await;
        discover_member(&a.service, &c.id).await;
        let controller = connect_member(&a.service, &c, std::slice::from_ref(&p.id)).await;
        assert_local_root(&c.store, &c.id, &a.id);
        let original_id = controller.next_request_id().unwrap();
        let refused_id = controller.next_request_id().unwrap();
        let credential_id = controller.next_request_id().unwrap();
        controller
            .client()
            .unwrap()
            .submit(original_id.clone(), view(), execution(), read())
            .await
            .unwrap();
        eventually("C 的原读取已执行", || {
            c.handler.calls.lock().unwrap().len() == 1
        })
        .await;
        pair_services(&q.service, &a.service).await;
        pair_services(&q.service, &c.service).await;
        eventually("A/C 均已取得 Q 的独立成员根", || {
            a.store.introducers_for(&c.id).unwrap().contains(&q.id)
                && c.store
                    .export_trust_bundle(None)
                    .unwrap()
                    .memberships
                    .iter()
                    .any(|statement| {
                        statement.issuer == q.id && statement.subject == a.id && !statement.revoked
                    })
        })
        .await;
        let old = a
            .store
            .export_trust_bundle(Some(&a.service.descriptor().unwrap()))
            .unwrap();
        controller.set_activity(false, true).unwrap();
        c.service.revoke_control(&p.id).unwrap();
        assert!(!c.store.is_member(&p.id).unwrap());
        assert!(
            c.store.is_member(&a.id).unwrap(),
            "排除 P 不能切断经独立正常根 Q 加入的 A"
        );
        let independent = c.store.membership_proof(&a.id).unwrap();
        assert!(
            independent
                .statements
                .iter()
                .all(|statement| statement.issuer != p.id && statement.subject != p.id),
            "验成员链不得经过被本机排除的 P"
        );
        assert_local_root(&c.store, &c.id, &a.id);
        let before = q.forwards();
        let hello = hostile_replay(&a, &q, &c, &old, Request::Hello).await;
        assert!(matches!(hello, Reply::Hello(descriptor) if descriptor.endpoint_id == c.id));
        assert!(q.forwards() > before, "替代路径必须在撤销前实际可用");

        c.service.revoke_control(&a.id).unwrap();
        assert!(!c.store.allows_control(&c.id, &a.id).unwrap());
        assert!(!c.store.is_member(&a.id).unwrap());
        assert!(c.store.allows_control(&c.id, &q.id).unwrap());
        assert!(
            a.store.allows_control(&a.id, &c.id).unwrap(),
            "C 的拒绝不是反向控制撤销"
        );
        c.store.merge_trust_bundle(&q.id, &old).unwrap();
        assert!(!c.store.is_member(&a.id).unwrap());
        block_services(&a.service, &p.service, true);
        let before = q.forwards();
        for request in [
            Request::Query {
                id: original_id.clone(),
                trace_context: None,
                wait_ms: None,
            },
            Request::Submit {
                id: refused_id,
                view: view(),
                execution: execution(),
                command: Box::new(send("must-not-execute-after-target-revocation")),
                trace_context: None,
                retained: None,
                completion_wait_ms: None,
            },
            Request::Submit {
                id: credential_id,
                view: view(),
                execution: execution(),
                command: Box::new(Command::SetAgentRuntimeCredential {
                    runtime_id: RUNTIME.into(),
                    token: velune_application_api::AgentRuntimeCredential::new(
                        "test-bearer".into(),
                    ),
                }),
                trace_context: None,
                retained: None,
                completion_wait_ms: None,
            },
        ] {
            let refused = hostile_replay(&a, &q, &c, &old, request).await;
            assert!(
                matches!(refused, Reply::Error(RemoteError::Unauthorized)),
                "原首跳被阻断后，C 仍须亲自拒绝替代路径携带的 A 和旧证明"
            );
        }
        assert!(q.forwards() > before);
        c.handler
            .assert_operator(&a.id, &[CommandKind::ReadConversation]);
        assert_eq!(c.handler.sends.load(Ordering::SeqCst), 0);

        let stable_id = c.id.clone();
        let old_incarnation = c.service.descriptor().unwrap().incarnation;
        c.service.close().await.unwrap();
        c = persistent_full_device(home.path(), "synthetic-full-C", 300).await;
        assert_eq!(c.id, stable_id);
        assert_ne!(c.service.descriptor().unwrap().incarnation, old_incarnation);
        block_services(&a.service, &c.service, true);
        assert!(!c.store.is_member(&a.id).unwrap());
        assert!(!c.store.allows_control(&c.id, &a.id).unwrap());
        assert!(c.store.allows_control(&c.id, &q.id).unwrap());
        let current_addresses = c.service.descriptor().unwrap().direct_addresses;
        eventually("重启后的 C 经成员交换更新 Q 的位置", || {
            q.store.contact(&c.id).unwrap().locator.direct_addresses == current_addresses
        })
        .await;
        let still_allowed = connect_member(&q.service, &c, &[]).await;
        let reply = still_allowed
            .request(view(), execution(), read())
            .await
            .unwrap();
        assert_eq!(reply.revision, Revision(c.handler.revision));
        assert!(matches!(reply.response, Response::ReadConversation(_)));
        let before = q.forwards();
        for request in [
            Request::Query {
                id: original_id,
                trace_context: None,
                wait_ms: None,
            },
            Request::Submit {
                id: RequestId {
                    incarnation: c.service.descriptor().unwrap().incarnation,
                    client: ClientSession::new().unwrap().id,
                    sequence: 1,
                },
                view: view(),
                execution: execution(),
                command: Box::new(send("must-not-execute-after-target-restart")),
                trace_context: None,
                retained: None,
                completion_wait_ms: None,
            },
        ] {
            let refused = hostile_replay(&a, &q, &c, &old, request).await;
            assert!(
                matches!(refused, Reply::Error(RemoteError::Unauthorized)),
                "C 重启后不能用旧证明恢复 A 的查询或副作用资格"
            );
        }
        assert!(q.forwards() > before);
        c.handler
            .assert_operator(&q.id, &[CommandKind::ReadConversation]);
        assert_eq!(c.handler.sends.load(Ordering::SeqCst), 0);
        assert!(!c.store.allows_control(&c.id, &a.id).unwrap());
        assert!(!p.service.read_state().unwrap().control_ingress);
        assert!(!q.service.read_state().unwrap().control_ingress);
        a.handler.assert_idle();
        for service in [&p.service, &q.service, &a.service, &c.service] {
            service.close().await.unwrap();
        }
    });
}

async fn hostile_replay(
    operator: &Device,
    carrier: &Phone,
    target: &Device,
    stale: &TrustBundle,
    request: Request,
) -> Reply {
    tokio::time::timeout(WAIT, async {
        let descriptor = carrier.service.descriptor().unwrap();
        let locator = DeviceLocator {
            relay_urls: descriptor.relay_urls,
            direct_addresses: descriptor.direct_addresses,
            lookup_urls: descriptor.lookup_urls,
        };
        let network = operator.service.network().unwrap();
        let endpoint = network.prepare_peer(&carrier.id, &locator).unwrap();
        let native = endpoint
            .connect(locator.address(&carrier.id).unwrap(), crate::mesh::ALPN)
            .await
            .unwrap();
        assert_eq!(native.remote_id().to_string(), carrier.id);
        let (send, recv) = native.open_bi().await.unwrap();
        let mut io = tokio::io::join(recv, send);
        write_test_frame(
            &mut io,
            &serde_json::json!({
                "operation": "tunnel", "target": target.id, "visited": [operator.id],
            }),
        )
        .await;
        let ready: serde_json::Value = read_test_frame(&mut io).await;
        assert_eq!(
            ready.get("reply").and_then(|value| value.as_str()),
            Some("ready")
        );
        assert_eq!(
            ready["value"]["path"],
            serde_json::json!([operator.id, carrier.id, target.id]),
            "回放必须实际到达 C 的目标入口"
        );
        let mut tls =
            crate::tunnel_tls::connect(&operator.service.state.identity.key, &target.id, io)
                .await
                .unwrap();
        #[derive(Serialize)]
        struct StaleRequest<'a> {
            trust: &'a TrustBundle,
            request: Request,
        }
        write_test_frame(
            &mut tls,
            &Envelope {
                version: crate::protocol::APPLICATION_WIRE_VERSION,
                body: StaleRequest {
                    trust: stale,
                    request,
                },
            },
        )
        .await;
        let response: Envelope<Reply> = read_test_frame(&mut tls).await;
        assert_eq!(response.version, crate::protocol::APPLICATION_WIRE_VERSION);
        let _ = tls.shutdown().await;
        native.close(0u8.into(), b"synthetic stale proof fixture finished");
        response.body
    })
    .await
    .expect("对 C 的旧证明回放必须得到明确拒绝，不能只等连接超时")
}

async fn write_test_frame<W: AsyncWrite + Unpin, T: Serialize>(io: &mut W, value: &T) {
    let bytes = serde_json::to_vec(value).unwrap();
    assert!(bytes.len() <= MAX_FRAME_BYTES);
    io.write_u32(u32::try_from(bytes.len()).unwrap())
        .await
        .unwrap();
    io.write_all(&bytes).await.unwrap();
    io.flush().await.unwrap();
}

async fn read_test_frame<R: AsyncRead + Unpin, T: DeserializeOwned>(io: &mut R) -> T {
    let length = io.read_u32().await.unwrap() as usize;
    assert!((1..=MAX_FRAME_BYTES).contains(&length));
    let mut bytes = vec![0; length];
    io.read_exact(&mut bytes).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn submit_and_query_preserve_an_indeterminate_send() {
    run(async {
        let chain = Chain::new(&["client", "relay", "host"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let [source, relay, host] = &chain.devices[..] else {
            unreachable!()
        };
        for target in [relay, host] {
            let client = source
                .service
                .connect_client(&target.id, ClientSession::new().unwrap())
                .await
                .unwrap();
            let id = client.next_request_id().unwrap();
            let submit = || client.submit(id.clone(), view(), execution(), send(UNKNOWN_MESSAGE));
            let status = submit().await.unwrap();
            let final_status = wait_for_reply(&client, &id, status).await;
            assert!(matches!(final_status,
                RequestStatus::Completed(Err(error)) if error.code == "runtime_operation_indeterminate"));
            assert!(matches!(submit().await.unwrap(),
                RequestStatus::Completed(Err(error)) if error.code == "runtime_operation_indeterminate"));
            assert!(matches!(client.query(id).await.unwrap(),
                RequestStatus::Completed(Err(error)) if error.code == "runtime_operation_indeterminate"));
            let error = client
                .call(view(), execution(), send(UNKNOWN_MESSAGE))
                .await
                .err()
                .unwrap();
            assert!(matches!(error.failure,
                CallFailure::Business(error) if error.code == "runtime_operation_indeterminate"));
            assert!(error.request_id.is_some());
            assert_eq!(target.handler.sends.load(Ordering::SeqCst), 2);
        }
        chain.close().await;
    });
}

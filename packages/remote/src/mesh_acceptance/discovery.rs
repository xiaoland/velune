use super::*;

pub(super) async fn discover_member(source: &Arc<RemoteAccessService>, target: &str) {
    eventually(
        "标准配对成员自动发现目标并取得控制资格",
        || {
            source.read_state().unwrap().contacts.iter().any(|contact| {
                contact.peer_id == target
                    && contact.hosts_sessions
                    && matches!(contact.confirmation, ContactConfirmation::Confirmed { .. })
            })
        },
    )
    .await;
}

pub(super) async fn connect_member(
    source: &Arc<RemoteAccessService>,
    target: &Device,
    via: &[String],
) -> Arc<Controller> {
    let controller = source.controller(&target.id).unwrap();
    tokio::time::timeout(WAIT, controller.connect())
        .await
        .unwrap()
        .unwrap();
    assert_via(&controller, via);
    assert_eq!(controller.descriptor().unwrap().endpoint_id, target.id);
    assert_eq!(
        controller.descriptor().unwrap().incarnation,
        target.service.descriptor().unwrap().incarnation
    );
    controller
}

#[test]
fn adjacent_mesh_route_does_not_block_a_direct_client() {
    run(async {
        let operator = full_device("synthetic-upgrade-operator", 10).await;
        let host = full_device("synthetic-upgrade-host", 20).await;
        pair_devices(&operator, &host).await;
        let routed = crate::mesh::connect(
            operator.service.network().unwrap(),
            &host.id,
            ClientSession::new().unwrap(),
        )
        .await
        .unwrap();
        assert!(routed.is_routed());
        assert!(routed.via_device_ids().is_empty());
        let started = std::time::Instant::now();
        let direct = tokio::time::timeout(
            Duration::from_secs(1),
            operator
                .service
                .connect_direct_client(&host.id, ClientSession::new().unwrap()),
        )
        .await
        .expect("direct dial within the upgrade probe budget")
        .unwrap();
        assert!(!direct.is_routed());
        eprintln!(
            "direct dial beside a mesh route took {:?}",
            started.elapsed()
        );
        operator.service.close().await.unwrap();
        host.service.close().await.unwrap();
    });
}

#[test]
fn phone_hub_without_handler_enables_mutual_control_and_disabled_full_member_still_routes() {
    run(async {
        let p = Phone::new("synthetic-phone-P").await;
        let a = full_device("synthetic-full-A", 100).await;
        let c = full_device("synthetic-full-C", 300).await;
        let d = full_device("synthetic-new-full-D", 400).await;
        for (left, right) in [
            (&a.service, &c.service),
            (&a.service, &d.service),
            (&p.service, &d.service),
            (&c.service, &d.service),
        ] {
            block_services(left, right, true);
        }
        pair_services(&p.service, &a.service).await;
        pair_services(&p.service, &c.service).await;
        discover_member(&a.service, &c.id).await;
        discover_member(&c.service, &a.id).await;
        assert_local_root(&a.store, &a.id, &c.id);
        assert_local_root(&c.store, &c.id, &a.id);
        eventually(
            "手机成员可中转但不被标为业务执行目标",
            || {
                [&a.store, &c.store].iter().all(|store| {
                    store.is_member(&p.id).unwrap() && !store.contact(&p.id).unwrap().hosts_sessions
                })
            },
        )
        .await;
        assert_phone_member(&a, &p);
        assert_phone_member(&c, &p);
        assert!(!p.service.read_state().unwrap().control_ingress);
        for (source, target) in [(&a.service, &c.id), (&c.service, &a.id)] {
            assert!(
                matches!(
                    source
                        .connect_direct_client(target, ClientSession::new().unwrap())
                        .await,
                    Err(RemoteError::Unavailable)
                ),
                "A/C 的普通入口不得偷偷直达"
            );
        }
        let a_to_c = connect_member(&a.service, &c, std::slice::from_ref(&p.id)).await;
        exercise_requests(&a_to_c, &c, &[&p.service], std::slice::from_ref(&p.id)).await;
        let c_to_a = connect_member(&c.service, &a, std::slice::from_ref(&p.id)).await;
        exercise_requests(&c_to_a, &a, &[&p.service], std::slice::from_ref(&p.id)).await;
        c.handler.assert_operator(&a.id, &business_kinds());
        a.handler.assert_operator(&c.id, &business_kinds());
        assert_eq!(a.handler.sends.load(Ordering::SeqCst), 1);
        assert_eq!(a.handler.approvals.load(Ordering::SeqCst), 1);
        assert_eq!(c.handler.sends.load(Ordering::SeqCst), 1);
        assert_eq!(c.handler.approvals.load(Ordering::SeqCst), 1);
        assert!(p.forwards() > 0);
        assert!(!p.service.read_state().unwrap().control_ingress);
        assert!(
            p.store.snapshot().unwrap().pending.is_empty(),
            "手机不能把过路副作用变成自己的请求"
        );

        a_to_c.set_activity(false, true).unwrap();
        c_to_a.set_activity(false, true).unwrap();
        let old_member_proof = a
            .store
            .export_trust_bundle(Some(&a.service.descriptor().unwrap()))
            .unwrap();
        c.service.revoke_control(&p.id).unwrap();
        assert!(!c.store.is_member(&p.id).unwrap());
        assert!(
            !c.store.is_member(&a.id).unwrap(),
            "C 的唯一成员根经过 P，排除 P 后不能继续把 A 当成员"
        );
        assert!(!c.store.allows_control(&c.id, &a.id).unwrap());
        assert!(matches!(
            c.store.merge_trust_bundle(&p.id, &old_member_proof),
            Err(RemoteError::Unauthorized)
        ));
        pair_services(&p.service, &c.service).await;
        eventually("新明确配对恢复经 P 的成员根", || {
            c.store.is_member(&p.id).unwrap()
                && c.store.is_member(&a.id).unwrap()
                && c.store.allows_control(&c.id, &a.id).unwrap()
        })
        .await;
        assert_local_root(&c.store, &c.id, &a.id);
        a.service.set_control_ingress(false).unwrap();
        block_services(&p.service, &c.service, true);
        block_services(&a.service, &c.service, false);
        block_services(&c.service, &d.service, false);
        pair_devices(&c, &d).await;
        discover_member(&p.service, &d.id).await;
        let p_to_d = connect_member(&p.service, &d, &[a.id.clone(), c.id.clone()]).await;
        exercise_requests(
            &p_to_d,
            &d,
            &[&a.service, &c.service],
            &[a.id.clone(), c.id.clone()],
        )
        .await;
        d.handler.assert_operator(&p.id, &business_kinds());
        a.handler.assert_operator(&c.id, &business_kinds());
        c.handler.assert_operator(&a.id, &business_kinds());
        assert!(!a.service.read_state().unwrap().control_ingress);
        assert!(!p.service.read_state().unwrap().control_ingress);
        assert!(p.store.snapshot().unwrap().pending.is_empty());
        p_to_d.disconnect().unwrap();
        for service in [&p.service, &a.service, &c.service, &d.service] {
            service.close().await.unwrap();
        }
    });
}

#[test]
fn agent_mcp_reaches_a_discovered_host_via_a_peer_without_selecting_the_host() {
    run(async {
        let chain = Chain::new(&["synthetic-A", "synthetic-B", "synthetic-C"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let (a, b, c) = (&chain.devices[0], &chain.devices[1], &chain.devices[2]);
        let before = b.forwards();
        let request = serde_json::json!({"kind":"runtimes"});
        let result = a
            .service
            .call_agent_mcp(&c.id, "agent:cage".into(), request.clone())
            .await
            .unwrap();
        assert_eq!(
            result,
            serde_json::json!({"owner":300,"peer":a.id,"caller":"agent:cage","operation":request})
        );
        assert!(b.forwards() > before);
        chain.close().await;
    });
}

#[test]
fn automatic_discovery_and_controller_business_really_traverse_a_b_c() {
    run(async {
        let chain = Chain::new(&["synthetic-A", "synthetic-B", "synthetic-C"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let controller = chain.connect_last().await;
        let (a, b, c) = (&chain.devices[0], &chain.devices[1], &chain.devices[2]);
        let original_client = controller.client().unwrap();
        let firsthop = original_client.connection.clone();
        let physical = firsthop.status();
        assert_eq!(physical.peer_id, b.id);
        assert!(!physical.closed);
        assert!(
            physical
                .paths
                .iter()
                .any(|path| path.selected && path.kind == PathKind::Direct)
        );
        let mut observer = controller.observe_paths().unwrap();
        let initial = next_path(&mut observer).await;
        assert_routed_path(&initial, &c.id, physical.connection_id);
        assert!(!initial.status.closed);
        exercise_business(&chain, &controller).await;

        let observed_target = c.id.clone();
        let ending = tokio::spawn(async move {
            loop {
                let observation = next_path(&mut observer).await;
                assert_routed_path(&observation, &observed_target, physical.connection_id);
                if observation.status.closed {
                    assert!(observer.next().await.is_none());
                    break;
                }
            }
        });
        tokio::task::yield_now().await;
        controller.disconnect().unwrap();
        drop(original_client);
        tokio::time::timeout(WAIT, ending).await.unwrap().unwrap();
        assert!(
            !firsthop.status().closed,
            "结束 C 代理或其路径观察误关了共享首跳"
        );

        let other_target = crate::mesh::connect(
            a.service.network().unwrap(),
            &b.id,
            ClientSession::new().unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(
            other_target.connection_status().connection_id,
            physical.connection_id,
            "其他目标应仍可复用原首跳，不能靠重拨掩盖误关闭"
        );
        assert_eq!(other_target.descriptor().endpoint_id, b.id);
        assert!(!other_target.connection_status().closed);
        other_target.close();
        drop(other_target);
        assert!(!firsthop.status().closed);

        a.service.set_device_enabled(&c.id, true).unwrap();
        eventually("重新启用后恢复原中转路径", || {
            let status = controller.status().unwrap();
            status.phase == ControllerPhase::Connected
                && status.via_device_ids == std::slice::from_ref(&b.id)
        })
        .await;
        assert_via(&controller, std::slice::from_ref(&b.id));
        assert_eq!(
            controller.connection_status().unwrap().connection_id,
            physical.connection_id
        );
        let incarnation = controller.descriptor().unwrap().incarnation;
        let mut state_observer = a.service.observe_state();
        let baseline = state_observer
            .next(Duration::from_secs(5))
            .await
            .unwrap()
            .unwrap();
        let baseline_controller = baseline
            .controllers
            .iter()
            .find(|status| status.peer_id == c.id)
            .unwrap();
        assert_eq!(
            baseline_controller.via_device_ids,
            std::slice::from_ref(&b.id)
        );
        let before_upgrade = a.service.read_state().unwrap();
        assert!(before_upgrade.version >= baseline.version);
        block_link(a, c, false);

        let published = tokio::time::timeout(WAIT, async {
            loop {
                if let Some(snapshot) = state_observer.next(Duration::from_secs(5)).await.unwrap()
                    && snapshot.controllers.iter().any(|status| {
                        status.peer_id == c.id
                            && status.phase == ControllerPhase::Connected
                            && status.connection_epoch > baseline_controller.connection_epoch
                            && status.via_device_ids.is_empty()
                    })
                {
                    assert!(
                        snapshot.version > before_upgrade.version,
                        "直达升级必须推进公开快照版本，不能只改变 Controller 内部字段"
                    );
                    break snapshot;
                }
            }
        })
        .await
        .expect("状态观察者未收到 C 从 B 中转升级直达的版本/epoch/via 变化");
        let current = a.service.read_state().unwrap();
        assert!(current.version >= published.version && current.version > before_upgrade.version);
        let current_controller = current
            .controllers
            .iter()
            .find(|status| status.peer_id == c.id)
            .unwrap();
        assert!(current_controller.via_device_ids.is_empty());
        assert!(current_controller.connection_epoch > baseline_controller.connection_epoch);
        assert_eq!(
            current_controller.intent_revision,
            baseline_controller.intent_revision
        );
        assert_via(&controller, &[]);
        assert_eq!(controller.descriptor().unwrap().incarnation, incarnation);
        let mut direct_paths = controller.observe_paths().unwrap();
        let observation = next_path(&mut direct_paths).await;
        assert_eq!(observation.status.peer_id, c.id);
        assert!(!observation.status.closed);
        assert!(
            observation
                .status
                .paths
                .iter()
                .any(|path| path.selected && path.kind == PathKind::Direct)
        );
        let before_direct_read = b.forwards();
        let reply = a
            .service
            .controller(&c.id)
            .unwrap()
            .request(view(), execution(), read())
            .await
            .unwrap();
        assert_eq!(reply.revision, Revision(c.handler.revision));
        assert!(matches!(reply.response, Response::ReadConversation(_)));
        assert_eq!(
            b.forwards(),
            before_direct_read,
            "升级后的读取不应再由 B 转送"
        );
        assert!(!firsthop.status().closed, "升级直达不得关闭共享的 A-B 首跳");
        c.handler.assert_operator(
            &a.id,
            &[
                CommandKind::ReadConversation,
                CommandKind::SendTurn,
                CommandKind::ReplyRuntimeInteraction,
                CommandKind::ReadConversation,
            ],
        );
        a.handler.assert_idle();
        b.handler.assert_idle();
        controller.disconnect().unwrap();
        drop(direct_paths);
        assert!(!firsthop.status().closed);
        chain.close().await;
        assert!(firsthop.status().closed, "首跳应由所属网络代际最终关闭");
    });
}

#[test]
fn controller_business_traverses_both_relays_in_a_b_c_d() {
    run(async {
        let chain = Chain::new(&["synthetic-A", "synthetic-B", "synthetic-C", "synthetic-D"]).await;
        chain.pair().await;
        chain.discover(0, 3).await;
        chain.discover(1, 3).await;
        let controller = chain.connect_last().await;
        exercise_business(&chain, &controller).await;
        chain.close().await;
    });
}

#[test]
fn existing_controller_automatically_fails_over_from_b_to_d_for_same_c_request() {
    run(async {
        let topology =
            Chain::new(&["synthetic-A", "synthetic-B", "synthetic-C", "synthetic-D"]).await;
        let (a, b, c, d) = (
            &topology.devices[0],
            &topology.devices[1],
            &topology.devices[2],
            &topology.devices[3],
        );
        pair_devices(a, b).await;
        pair_devices(b, c).await;
        topology.discover(0, 2).await;
        let controller = a.service.controller(&c.id).unwrap();
        tokio::time::timeout(WAIT, controller.connect())
            .await
            .unwrap()
            .unwrap();
        assert_via(&controller, std::slice::from_ref(&b.id));

        block_link(a, d, false);
        pair_devices(a, d).await;
        pair_devices(d, c).await;
        eventually("A 经自动交换取得 D 对 C 的介绍", || {
            a.store.introducers_for(&c.id).unwrap().contains(&d.id)
        })
        .await;
        assert_via(&controller, std::slice::from_ref(&b.id));
        let initial = controller.status().unwrap();
        let incarnation = controller.descriptor().unwrap().incarnation;
        let old_firsthop = controller.client().unwrap().connection.clone();
        assert_eq!(old_firsthop.status().peer_id, b.id);
        let d_before = d.forwards();

        let caller = controller.clone();
        let request = tokio::spawn(async move {
            caller
                .request(view(), execution(), send(HELD_MESSAGE))
                .await
        });
        eventually("C 已在 B 路径接纳原副作用", || {
            c.handler.sends.load(Ordering::SeqCst) == 1
        })
        .await;
        let pending = a.store.snapshot().unwrap().pending;
        assert_eq!(pending.len(), 1);
        let original_id = pending[0].request_id.clone();
        assert_eq!(pending[0].peer_id, c.id);
        assert_eq!(original_id.incarnation, incarnation);
        b.service.network().unwrap().close().await.unwrap();
        let error = tokio::time::timeout(WAIT, request)
            .await
            .unwrap()
            .unwrap()
            .err()
            .expect("完成被暂挂时不得伪造副作用成功");
        assert_eq!(error.request_id.as_ref(), Some(&original_id));
        assert!(matches!(error.failure, CallFailure::Transport(_)));

        eventually("现有 Controller 自动把首跳从 B 切换为 D", || {
            let status = controller.status().unwrap();
            status.phase == ControllerPhase::Connected
                && status.connection_epoch > initial.connection_epoch
                && status.via_device_ids == [d.id.clone()]
                && d.forwards() > d_before
        })
        .await;
        assert!(old_firsthop.status().closed);
        assert_eq!(controller.peer_id(), c.id);
        assert_eq!(controller.descriptor().unwrap().incarnation, incarnation);
        assert_eq!(
            controller.status().unwrap().intent_revision,
            initial.intent_revision
        );
        let pending = a.store.snapshot().unwrap().pending;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].request_id, original_id);
        assert_eq!(pending[0].peer_id, c.id);
        assert_eq!(c.handler.sends.load(Ordering::SeqCst), 1);

        c.handler.finish_held_send.add_permits(1);
        eventually("D 路径自动查询并完成同一个未决请求", || {
            a.store.snapshot().unwrap().pending.iter().any(|operation| {
                operation.request_id == original_id
                    && operation.peer_id == c.id
                    && operation.status == PendingStatus::Completed
            })
        })
        .await;
        let before_query = d.forwards();
        assert_completed_send(
            a.service
                .controller(&c.id)
                .unwrap()
                .query(original_id.clone())
                .await
                .unwrap(),
            c.handler.revision,
        );
        assert!(
            d.forwards() > before_query,
            "切换后的原结果查询必须实际经过 D"
        );
        assert_via(&controller, std::slice::from_ref(&d.id));
        c.handler.assert_operator(&a.id, &[CommandKind::SendTurn]);
        assert_eq!(c.handler.sends.load(Ordering::SeqCst), 1);
        assert_eq!(c.handler.completed_sends.load(Ordering::SeqCst), 1);
        a.handler.assert_idle();
        b.handler.assert_idle();
        d.handler.assert_idle();
        let pending = a.store.snapshot().unwrap().pending;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].request_id, original_id);
        assert_eq!(pending[0].peer_id, c.id);
        controller.acknowledge(&original_id).unwrap();
        assert!(a.store.snapshot().unwrap().pending.is_empty());
        topology.close().await;
    });
}

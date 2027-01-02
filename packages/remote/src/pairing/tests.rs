use super::*;

#[test]
fn compact_invitation_preserves_binary_tokens_and_pairing_scope() {
    use base64::Engine as _;

    let mut token = [0x8a; 32];
    token[0] = 0;
    token[12] = 0;
    token[31] = 0;
    let mut offer = PairingOffer {
        version: PROTOCOL_VERSION,
        purpose: "velunePairing".into(),
        permission: PairingPermission::Control,
        no_executor: false,
        issuer: iroh::SecretKey::from_bytes(&[0x33; 32])
            .public()
            .to_string(),
        invite_id: "00112233445566778899aabbccddeeff".into(),
        token,
        expires_at_unix_seconds: 1_800_000_000,
        name: "配对夹具".into(),
        locator: DeviceLocator {
            relay_urls: vec!["https://relay.example/".into()],
            direct_addresses: vec!["127.0.0.1:8080".parse().unwrap()],
            lookup_urls: vec!["https://lookup.example/".into()],
        },
    };
    let url = |bytes: &[u8]| {
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
        format!("{OFFER_URL_PREFIX}{encoded}")
    };
    let mut legacy = format!("{}\0{}\0", offer.issuer, offer.invite_id).into_bytes();
    legacy.extend_from_slice(&token);
    let token_separator = legacy.len();
    legacy.push(0);
    legacy.extend_from_slice(offer.name.as_bytes());
    legacy.extend_from_slice(
        b"\0\x01https://relay.example/\0\x01127.0.0.1:8080\0\x01https://lookup.example/\0",
    );
    let locator_terminator = legacy.len();
    legacy.push(0);
    legacy.extend_from_slice(&offer.expires_at_unix_seconds.to_le_bytes());
    let legacy_url = url(&legacy);
    assert_eq!(offer.encode_url().unwrap(), legacy_url);
    let json = offer.encode().unwrap();
    for input in [&legacy_url, &json] {
        let decoded = PairingOffer::decode(input).unwrap();
        assert_eq!(decoded.token, token);
        assert_eq!(decoded.encode().unwrap(), json);
    }

    offer.permission = PairingPermission::TelemetryProfileRead;
    let mut telemetry = legacy.clone();
    telemetry.push(2);
    let retired_json = serde_json::to_string(&offer).unwrap();
    for input in [url(&telemetry), retired_json] {
        assert!(matches!(
            PairingOffer::decode(&input),
            Err(RemoteError::IncompatibleVersion)
        ));
    }
    assert!(matches!(
        offer.encode(),
        Err(RemoteError::IncompatibleVersion)
    ));
    assert!(matches!(
        offer.encode_url(),
        Err(RemoteError::IncompatibleVersion)
    ));

    offer.permission = PairingPermission::Control;
    assert!(!json.contains("no_executor"));
    offer.no_executor = true;
    let mut non_executing = legacy.clone();
    non_executing.push(NO_EXECUTOR_SUFFIX);
    assert_eq!(offer.encode_url().unwrap(), url(&non_executing));
    for input in [offer.encode_url().unwrap(), offer.encode().unwrap()] {
        assert!(PairingOffer::decode(&input).unwrap().no_executor);
    }

    for separator in [token_separator, locator_terminator] {
        let mut invalid = legacy.clone();
        invalid[separator] = 1;
        assert!(matches!(
            PairingOffer::decode(&url(&invalid)),
            Err(RemoteError::InvalidInvitation)
        ));
    }
    assert!(matches!(
        PairingOffer::decode(&url(&legacy[..legacy.len() - 1])),
        Err(RemoteError::InvalidInvitation)
    ));
    for tail in [&[1][..], &[2, 0][..], &[4][..]] {
        let mut invalid = legacy.clone();
        invalid.extend_from_slice(tail);
        assert!(matches!(
            PairingOffer::decode(&url(&invalid)),
            Err(RemoteError::InvalidInvitation)
        ));
    }

    offer.locator.relay_urls = vec![format!("https://relay.example/{}", "a".repeat(OFFER_LIMIT))];
    assert!(matches!(
        offer.encode_url(),
        Err(RemoteError::FrameTooLarge)
    ));
    assert!(matches!(
        PairingOffer::decode(&format!("{OFFER_URL_PREFIX}{}", "A".repeat(OFFER_LIMIT))),
        Err(RemoteError::FrameTooLarge)
    ));
}

struct PairingTestHandler;
impl crate::Handler for PairingTestHandler {
    fn execute(
        &self,
        _: crate::RequestContext,
        _: velune_application_api::Command,
    ) -> crate::HandlerFuture<'_> {
        Box::pin(async {
            Err(velune_application_api::Failure::new(
                velune_application_api::FailureClass::Unsupported,
                "配对夹具不执行业务",
            ))
        })
    }
}

async fn device(name: &str) -> Arc<RemoteAccessService> {
    device_with_execution(name, true).await
}

async fn device_with_execution(name: &str, executable: bool) -> Arc<RemoteAccessService> {
    let service = RemoteAccessService::bind(
        DeviceIdentity::generate(name.into()).unwrap(),
        EndpointConfig {
            relay: RelayConfig::default(),
            discovery: DiscoveryConfig::None,
            local_discovery: false,
            bind_addresses: vec!["127.0.0.1:0".parse().unwrap()],
            request_timeout: Duration::from_secs(5),
            ..EndpointConfig::default()
        },
        Arc::new(DeviceStore::memory()),
        executable.then(|| Arc::new(PairingTestHandler) as Arc<dyn crate::Handler>),
    )
    .await
    .unwrap();
    Arc::new(service)
}

async fn wait_phase(controller: &Controller, phase: ControllerPhase) {
    tokio::time::timeout(Duration::from_secs(8), async {
        while controller.status().unwrap().phase != phase {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "连接状态未到达预期值：{}",
            serde_json::to_string(&controller.status().unwrap()).unwrap()
        )
    });
}

#[test]
fn pairing_exchanges_addresses_and_execution_capabilities_in_both_directions() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            for (host_executes, scanner_executes) in
                [(false, false), (false, true), (true, false), (true, true)]
            {
                let host = device_with_execution("host", host_executes).await;
                let scanner = device_with_execution("scanner", scanner_executes).await;
                let host_id = host.descriptor().unwrap().endpoint_id;
                let scanner_id = scanner.descriptor().unwrap().endpoint_id;
                let offer = host.create_invitation(Duration::from_secs(60)).unwrap();
                assert_eq!(offer.no_executor, !host_executes);
                if !host_executes {
                    let mut stripped = offer.clone();
                    stripped.no_executor = false;
                    assert!(matches!(
                        scanner.begin_pairing(&stripped).await,
                        Err(RemoteError::Protocol)
                    ));
                    assert!(!scanner.state.store.is_pinned(&host_id).unwrap());
                }
                let pending = scanner
                    .begin_pairing(&PairingOffer::decode(&offer.encode_url().unwrap()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(
                    pending.verification_code,
                    host.read_state()
                        .unwrap()
                        .incoming_pairings
                        .iter()
                        .find(|candidate| candidate.attempt_id == pending.attempt_id)
                        .unwrap()
                        .verification_code
                );
                assert!(!scanner.state.store.active_member(&host_id).unwrap());
                assert!(!host.state.store.active_member(&scanner_id).unwrap());
                assert!(matches!(
                    scanner.finish_pairing_status(
                        &host_id,
                        PairingWireState {
                            permission: PairingPermission::TelemetryProfileRead,
                            can_execute: Some(true),
                            attempt_id: pending.attempt_id.clone(),
                            phase: PairingPhase::Granted,
                            challenge: None,
                            expires_at_unix_seconds: 0,
                        }
                    ),
                    Err(RemoteError::PairingUnavailable)
                ));
                assert!(!scanner.state.store.active_member(&host_id).unwrap());
                host.approve_pairing(&pending.attempt_id, &scanner_id)
                    .unwrap();
                scanner.pairing_status(&host_id).await.unwrap();

                for (local, remote, can_execute) in [
                    (&scanner, &host, host_executes),
                    (&host, &scanner, scanner_executes),
                ] {
                    let descriptor = remote.descriptor().unwrap();
                    let peer = descriptor.endpoint_id;
                    let contact = local.state.store.contact(&peer).unwrap();
                    assert!(matches!(
                        contact.confirmation,
                        ContactConfirmation::Confirmed { .. }
                    ));
                    assert_eq!(contact.hosts_sessions, can_execute);
                    assert_eq!(
                        local.read_state().unwrap().members[0].can_execute,
                        Some(can_execute)
                    );
                    assert!(!contact.locator.direct_addresses.is_empty());
                    assert_eq!(
                        contact.locator.direct_addresses,
                        descriptor.direct_addresses
                    );
                    assert!(local.state.store.active_member(&peer).unwrap());
                    local.set_device_enabled(&peer, false).unwrap();
                    assert!(local.state.store.is_member(&peer).unwrap());
                    assert!(!local.state.store.active_member(&peer).unwrap());
                    assert!(
                        !local
                            .state
                            .store
                            .allows_control(&local.state.identity.id(), &peer)
                            .unwrap()
                    );
                    assert_eq!(
                        local
                            .state
                            .store
                            .merge_trust_bundle(&peer, &TrustBundle::default()),
                        Err(RemoteError::Unauthorized)
                    );
                    local.set_device_enabled(&peer, true).unwrap();
                    assert!(local.state.store.active_member(&peer).unwrap());
                    assert_eq!(
                        local.state.store.contact(&peer).unwrap().hosts_sessions,
                        can_execute
                    );
                }
                host.set_controller_activity(&scanner_id, true, false)
                    .unwrap();
                host.forget_device(&scanner_id).unwrap();
                assert!(!host.state.store.is_member(&scanner_id).unwrap());
                assert!(!host.state.store.is_pinned(&scanner_id).unwrap());
                assert!(host.read_state().unwrap().incoming_pairings.is_empty());
                assert!(
                    host.approve_pairing(&pending.attempt_id, &scanner_id)
                        .is_err()
                );
                // Windows still let go of the forgotten device afterwards.
                host.set_controller_activity(&scanner_id, false, false)
                    .unwrap();
                assert_eq!(
                    host.set_controller_activity(&scanner_id, true, true),
                    Err(RemoteError::Unauthorized)
                );
                let host_id = host.state.identity.id();
                scanner
                    .set_controller_activity(&host_id, true, false)
                    .unwrap();
                scanner.close().await.unwrap();
                scanner
                    .set_controller_activity(&host_id, false, false)
                    .unwrap();
                host.close().await.unwrap();
            }
        });
}

#[test]
fn legacy_pairing_is_available_only_for_control_on_an_execution_host() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        for executable in [false, true] {
            let host = device_with_execution("host", executable).await;
            let scanner = device("scanner").await;
            let scanner_id = scanner.state.identity.id();
            let offer = host.create_invitation(Duration::from_secs(60)).unwrap();
            let raw = scanner
                .dial_locator(
                    &offer.issuer,
                    offer.name.clone(),
                    &offer.locator,
                    ClientSession::new().unwrap(),
                    false,
                )
                .await
                .unwrap();
            let begin = |permission| Request::PairBegin {
                invite_id: offer.invite_id.clone(),
                token: offer.token,
                name: scanner.state.identity.name.clone(),
                permission,
            };
            assert!(matches!(
                raw.rpc(begin(PairingPermission::TelemetryProfileRead))
                    .await,
                Err(RemoteError::IncompatibleVersion)
            ));
            assert!(host.read_state().unwrap().incoming_pairings.is_empty());
            let Reply::Pairing(challenge) =
                raw.rpc(begin(PairingPermission::Control)).await.unwrap()
            else {
                panic!("expected pairing challenge")
            };
            assert_eq!(challenge.can_execute, Some(executable));
            for (peer_id, can_execute) in [
                (offer.issuer.clone(), Some(true)),
                (scanner_id.clone(), None),
            ] {
                let invalid = TrustContact {
                    peer_id,
                    name: scanner.state.identity.name.clone(),
                    locator: DeviceLocator::default(),
                    can_execute,
                };
                assert!(matches!(
                    raw.rpc(Request::PairReady {
                        attempt_id: challenge.attempt_id.clone(),
                        contact: Some(invalid),
                    })
                    .await,
                    Err(RemoteError::Protocol)
                ));
            }
            let ready = Request::PairReady {
                attempt_id: challenge.attempt_id.clone(),
                contact: None,
            };
            assert_eq!(
                serde_json::to_value(&ready).unwrap(),
                serde_json::json!({
                    "operation": "pairReady", "attempt_id": challenge.attempt_id,
                })
            );
            let result = raw.rpc(ready).await;
            if executable {
                assert!(matches!(result,
                    Ok(Reply::Pairing(state)) if state.phase == PairingPhase::AwaitingApproval
                ));
                host.approve_pairing(&challenge.attempt_id, &scanner_id)
                    .unwrap();
                assert!(host.state.store.active_member(&scanner_id).unwrap());
                assert!(!host.state.store.is_pinned(&scanner_id).unwrap());
                host.forget_device(&scanner_id).unwrap();
                assert!(!host.state.store.is_member(&scanner_id).unwrap());
            } else {
                assert!(matches!(result, Err(RemoteError::IncompatibleVersion)));
                assert!(
                    host.approve_pairing(&challenge.attempt_id, &scanner_id)
                        .is_err()
                );
                assert!(!host.state.store.is_member(&scanner_id).unwrap());
            }
            host.set_control_ingress(false).unwrap();
            assert!(matches!(
                host.create_invitation(Duration::from_secs(60)),
                Err(RemoteError::Closed)
            ));
            scanner.close().await.unwrap();
            host.close().await.unwrap();
        }
    });
}

#[test]
fn rejected_repeat_pairing_keeps_confirmed_control_and_original_request_identity() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let host = device("host").await;
            let phone = device("phone").await;
            let host_id = host.descriptor().unwrap().endpoint_id;
            let phone_id = phone.descriptor().unwrap().endpoint_id;
            let control = phone
                .begin_pairing(&host.create_invitation(Duration::from_secs(60)).unwrap())
                .await
                .unwrap();
            host.approve_pairing(&control.attempt_id, &phone_id)
                .unwrap();
            phone.pairing_status(&host_id).await.unwrap();
            let controller = phone.controller(&host_id).unwrap();
            controller.connect().await.unwrap();
            let original = controller.client().unwrap().next_request_id().unwrap();
            let retry = phone
                .begin_pairing(&host.create_invitation(Duration::from_secs(60)).unwrap())
                .await
                .unwrap();
            assert!(matches!(
                phone.read_state().unwrap().contacts[0].confirmation,
                ContactConfirmation::Confirmed { .. }
            ));
            host.reject_pairing(&retry.attempt_id, &phone_id).unwrap();
            phone.pairing_status(&host_id).await.unwrap();
            controller.client().unwrap().close();
            controller.connect().await.unwrap();
            assert!(matches!(
                controller.query(original.clone()).await.unwrap(),
                RequestStatus::Unknown
            ));
            assert_eq!(original.incarnation, host.descriptor().unwrap().incarnation);
            assert!(phone.state.store.active_member(&host_id).unwrap());
            phone.close().await.unwrap();
            host.close().await.unwrap();
        });
}

#[test]
fn re_pairing_recovers_the_existing_controller() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let host = device("host").await;
            let phone = device("phone").await;
            let host_id = host.descriptor().unwrap().endpoint_id;
            let phone_id = phone.descriptor().unwrap().endpoint_id;
            let offer = host.create_invitation(Duration::from_secs(60)).unwrap();
            let first = phone.begin_pairing(&offer).await.unwrap();
            host.approve_pairing(&first.attempt_id, &phone_id).unwrap();
            phone.pairing_status(&host_id).await.unwrap();
            let controller = phone.controller(&host_id).unwrap();
            controller.connect().await.unwrap();
            let epoch = controller.status().unwrap().connection_epoch;

            host.revoke_control(&phone_id).unwrap();
            wait_phase(&controller, ControllerPhase::Blocked).await;
            let status = controller.status().unwrap();
            assert_eq!(status.error_code.as_deref(), Some("unauthorized"));
            assert_eq!(
                status.failure_class,
                Some(velune_application_api::FailureClass::NeedsAuth)
            );
            assert!(matches!(
                host.approve_pairing(&first.attempt_id, &phone_id),
                Err(RemoteError::PairingUnavailable)
            ));

            let offer = host.create_invitation(Duration::from_secs(60)).unwrap();
            let second = phone.begin_pairing(&offer).await.unwrap();
            assert_ne!(first.attempt_id, second.attempt_id);
            for phase in [
                PairingPhase::AwaitingReady,
                PairingPhase::AwaitingApproval,
                PairingPhase::Granted,
                PairingPhase::Rejected,
                PairingPhase::Expired,
                PairingPhase::Disconnected,
            ] {
                assert!(matches!(
                    phone.finish_pairing_status(
                        &host_id,
                        PairingWireState {
                            can_execute: Some(true),
                            permission: PairingPermission::Control,
                            attempt_id: first.attempt_id.clone(),
                            phase,
                            challenge: None,
                            expires_at_unix_seconds: 0,
                        }
                    ),
                    Err(RemoteError::PairingUnavailable)
                ));
            }
            let current = phone.read_state().unwrap();
            assert_eq!(current.outgoing_pairings[0].attempt_id, second.attempt_id);
            assert_eq!(
                current.outgoing_pairings[0].phase,
                PairingPhase::AwaitingApproval
            );
            assert!(matches!(
                controller.connect().await,
                Err(RemoteError::Unauthorized)
            ));
            wait_phase(&controller, ControllerPhase::Blocked).await;
            let revision = controller.status().unwrap().intent_revision;
            host.approve_pairing(&second.attempt_id, &phone_id).unwrap();
            phone.pairing_status(&host_id).await.unwrap();
            assert!(controller.status().unwrap().intent_revision > revision);
            wait_phase(&controller, ControllerPhase::Connected).await;
            assert!(controller.status().unwrap().connection_epoch > epoch);
            let paired = phone.controller(&host_id).unwrap();
            assert!(matches!(
                paired.query(controller.next_request_id().unwrap()).await,
                Ok(RequestStatus::Unknown)
            ));

            for (selected, foreground, paused) in [
                (true, true, true),
                (false, true, false),
                (true, false, false),
            ] {
                host.revoke_control(&phone_id).unwrap();
                wait_phase(&controller, ControllerPhase::Blocked).await;
                if paused {
                    controller.disconnect().unwrap();
                } else {
                    controller.set_activity(selected, foreground).unwrap();
                }
                let epoch = controller.status().unwrap().connection_epoch;
                let offer = host.create_invitation(Duration::from_secs(60)).unwrap();
                let attempt = phone.begin_pairing(&offer).await.unwrap();
                assert_eq!(phone.read_state().unwrap().contacts[0].paused, paused);
                host.approve_pairing(&attempt.attempt_id, &phone_id)
                    .unwrap();
                phone.pairing_status(&host_id).await.unwrap();
                let status = controller.status().unwrap();
                assert_eq!(
                    (status.selected, status.foreground, status.paused),
                    (selected, foreground, paused)
                );
                assert!(status.error_code.is_none());
                assert!(
                    status.phase
                        == if paused || !selected {
                            ControllerPhase::Disconnected
                        } else {
                            ControllerPhase::Suspended
                        }
                );
                phone.pairing_status(&host_id).await.unwrap();
                tokio::task::yield_now().await;
                assert_eq!(
                    controller.status().unwrap().intent_revision,
                    status.intent_revision
                );
                assert_eq!(controller.status().unwrap().connection_epoch, epoch);
                assert!(controller.connection_info().is_err());
                if paused {
                    phone.set_device_enabled(&host_id, true).unwrap();
                } else {
                    controller.set_activity(true, true).unwrap();
                }
                wait_phase(&controller, ControllerPhase::Connected).await;
            }
            phone.close().await.unwrap();
            host.close().await.unwrap();
        });
}

#[test]
fn device_enablement_is_independent_from_pairing() {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let host = device("host").await;
            let phone = device("phone").await;
            let host_id = host.descriptor().unwrap().endpoint_id;
            let phone_id = phone.descriptor().unwrap().endpoint_id;
            let pending = phone
                .begin_pairing(&host.create_invitation(Duration::from_secs(60)).unwrap())
                .await
                .unwrap();
            host.approve_pairing(&pending.attempt_id, &phone_id)
                .unwrap();
            phone.pairing_status(&host_id).await.unwrap();

            let controller = phone.controller(&host_id).unwrap();
            controller.connect().await.unwrap();
            phone.set_device_enabled(&host_id, false).unwrap();

            let disabled = phone.read_state().unwrap();
            assert!(disabled.contacts[0].paused);
            assert!(
                disabled
                    .members
                    .iter()
                    .any(|member| member.peer_id == host_id)
            );
            assert!(
                host.read_state()
                    .unwrap()
                    .members
                    .iter()
                    .any(|member| member.peer_id == phone_id)
            );
            let status = controller.status().unwrap();
            assert!(status.paused);
            assert!(status.phase == ControllerPhase::Disconnected);

            controller.set_activity(true, true).unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(controller.status().unwrap().phase == ControllerPhase::Disconnected);
            assert!(matches!(
                controller.connect().await,
                Err(RemoteError::Closed)
            ));
            assert!(phone.read_state().unwrap().contacts[0].paused);

            phone.set_device_enabled(&host_id, true).unwrap();
            assert!(!phone.read_state().unwrap().contacts[0].paused);
            wait_phase(&controller, ControllerPhase::Connected).await;

            phone.close().await.unwrap();
            host.close().await.unwrap();
        });
}

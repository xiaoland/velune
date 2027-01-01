use super::*;
use velune_telemetry::{ClientTelemetry, TelemetryIdentity, TelemetryPreference, TelemetryProfile};

fn attach(service: &RemoteAccessService, home: &std::path::Path) -> Arc<ClientTelemetry> {
    let owner = ClientTelemetry::open(
        home,
        TelemetryIdentity::new("test", "test").unwrap(),
        false,
        None,
    )
    .unwrap();
    service.attach_telemetry(owner.clone()).unwrap();
    owner
}

fn profile() -> TelemetryProfile {
    TelemetryProfile {
        endpoint: "http://127.0.0.1:1".into(),
        headers: [("authorization".into(), "synthetic-only".into())].into(),
        sample_ratio: 0.125,
    }
}

async fn apply_next(owner: &ClientTelemetry, revision: u64, success: bool) {
    eventually("committed telemetry revision", || {
        owner.pending_activation(revision).unwrap().is_some()
    })
    .await;
    owner.confirm_native(revision, success).unwrap();
}

#[test]
fn bidirectional_telemetry_follows_membership_not_agent_availability() {
    run(async {
        let a = full_device("operator", 1).await;
        let b = Phone::new("no handler").await;
        b.service.set_control_ingress(true).unwrap();
        let (home_a, home_b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let ta = attach(&a.service, home_a.path());
        let tb = attach(&b.service, home_b.path());
        assert!(matches!(
            a.service.read_telemetry_settings(&b.id).await,
            Err(RemoteError::Unauthorized)
        ));
        pair_services(&b.service, &a.service).await;
        assert!(!a.store.contact(&b.id).unwrap().hosts_sessions);
        let initial = a.service.read_telemetry_settings(&b.id).await.unwrap();
        assert!(initial.profile.is_none() && initial.preference == TelemetryPreference::Unset);
        let (pushed, ()) = tokio::join!(
            a.service.update_telemetry_settings(
                &b.id,
                initial.revision,
                TelemetryPreference::On,
                Some(profile())
            ),
            apply_next(&tb, initial.revision + 1, true),
        );
        let pushed = pushed.unwrap();
        assert!(pushed.applied && pushed.profile == Some(profile()));
        assert!(pushed == tb.saved_settings().unwrap());
        assert!(ta.saved_settings().unwrap().profile.is_none());
        assert!(matches!(
            a.service
                .update_telemetry_settings(&b.id, initial.revision, TelemetryPreference::Off, None)
                .await,
            Err(RemoteError::ConfigurationConflict)
        ));
        assert!(matches!(
            a.service
                .update_telemetry_settings(&b.id, pushed.revision, TelemetryPreference::On, None)
                .await,
            Err(RemoteError::Configuration)
        ));
        assert!(a.service.read_telemetry_settings(&b.id).await.unwrap() == pushed);
        let raw = a
            .service
            .connect_member_client(&b.id, ClientSession::new().unwrap())
            .await
            .unwrap();
        assert!(matches!(
            raw.submit(
                raw.next_request_id().unwrap(),
                view(),
                execution(),
                Command::ListAgentRuntimes
            )
            .await,
            Err(RemoteError::NoHandler)
        ));
        let (saved, ()) = tokio::join!(
            b.service.update_telemetry_settings(
                &a.id,
                0,
                TelemetryPreference::Off,
                Some(profile())
            ),
            apply_next(&ta, 1, false),
        );
        let saved = saved.unwrap();
        assert!(!saved.applied && saved.profile == pushed.profile);
        assert!(saved == b.service.read_telemetry_settings(&a.id).await.unwrap());
        a.service.set_device_enabled(&b.id, false).unwrap();
        assert!(a.service.read_telemetry_settings(&b.id).await.is_err());
        assert!(b.service.read_telemetry_settings(&a.id).await.is_err());
        a.service.set_device_enabled(&b.id, true).unwrap();
        assert!(a.service.read_telemetry_settings(&b.id).await.unwrap() == pushed);
        b.service.set_control_ingress(false).unwrap();
        assert!(matches!(
            a.service
                .update_telemetry_settings(&b.id, pushed.revision, TelemetryPreference::Off, None)
                .await,
            Err(RemoteError::IngressDisabled)
        ));
        assert!(matches!(
            a.service.read_telemetry_settings(&b.id).await,
            Err(RemoteError::IngressDisabled)
        ));
        assert!(pushed == tb.saved_settings().unwrap());
        b.service.set_control_ingress(true).unwrap();
        b.service.revoke_control(&a.id).unwrap();
        assert!(a.service.read_telemetry_settings(&b.id).await.is_err());
        assert!(b.service.read_telemetry_settings(&a.id).await.is_err());
        b.service.close().await.unwrap();
        a.service.close().await.unwrap();
    });
}

#[test]
fn settings_traverse_an_authenticated_tunnel_and_never_downgrade_a_write() {
    run(async {
        let chain = Chain::new(&["source", "relay", "target"]).await;
        chain.pair().await;
        chain.discover(0, 2).await;
        let [source, relay, target] = chain.devices.as_slice() else {
            unreachable!()
        };
        let home = tempfile::tempdir().unwrap();
        let owner = attach(&target.service, home.path());
        let network = target.service.network().unwrap();
        let local = source.service.network().unwrap().application_wire();
        let peer = local - 1;
        network.application_wire.store(peer, Ordering::Release);
        assert_eq!(
            source
                .service
                .update_telemetry_settings(&target.id, 0, TelemetryPreference::Off, Some(profile()))
                .await
                .err(),
            Some(RemoteError::ApplicationWireMismatch { local, peer })
        );
        assert_eq!(owner.saved_settings().unwrap().revision, 0);
        network.application_wire.store(local, Ordering::Release);
        let before = forwarded(&relay.service);
        let (saved, ()) = tokio::join!(
            source.service.update_telemetry_settings(
                &target.id,
                0,
                TelemetryPreference::Off,
                Some(profile())
            ),
            apply_next(&owner, 1, true),
        );
        let result = saved.unwrap();
        assert!(
            result.applied
                && result
                    == source
                        .service
                        .read_telemetry_settings(&target.id)
                        .await
                        .unwrap()
        );
        assert!(forwarded(&relay.service) > before);
        chain.close().await;
    });
}

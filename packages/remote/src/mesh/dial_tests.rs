use super::*;

#[test]
fn overlapping_adjacent_connections_use_one_physical_dial() {
    run(async {
        let a = mesh_device("Synthetic dialing device", None).await;
        let b = mesh_device("Synthetic receiving device", None).await;
        pair_members(&a, &b).await;
        let peer = b.descriptor().unwrap().endpoint_id;
        let network = a.network().unwrap();
        let probe = Arc::new(adjacent::DialProbe::default());
        *network.mesh.adjacent.dial_probe.lock().unwrap() = Some(probe.clone());

        let first = connection(&network, &peer);
        let second = connection(&network, &peer);
        let drive = async {
            tokio::time::timeout(Duration::from_secs(5), probe.arrivals.acquire())
                .await
                .expect("first native connection was established")
                .unwrap()
                .forget();
            let redundant =
                tokio::time::timeout(Duration::from_millis(650), probe.arrivals.acquire())
                    .await
                    .is_ok();
            probe.release.add_permits(SYNC_PARALLELISM);
            redundant
        };
        let (first, second, redundant) = tokio::join!(first, second, drive);
        let first = first.unwrap();
        let second = second.unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        a.close().await.unwrap();
        b.close().await.unwrap();
        assert!(
            !redundant,
            "a second native connection was established for the same peer"
        );
    });
}

#[test]
fn cancelled_adjacent_dial_hands_off_and_failed_attempt_can_retry() {
    run(async {
        tokio::time::timeout(Duration::from_secs(15), async {
            let a = mesh_device("Synthetic dialing device", None).await;
            let b = mesh_device("Synthetic receiving device", None).await;
            pair_members(&a, &b).await;
            let peer = b.descriptor().unwrap().endpoint_id;
            let network = a.network().unwrap();

            network.block_outgoing_for_test(&peer, true).unwrap();
            assert!(matches!(
                connection(&network, &peer).await,
                Err(RemoteError::Unavailable)
            ));
            network.block_outgoing_for_test(&peer, false).unwrap();

            let probe = Arc::new(adjacent::DialProbe::default());
            *network.mesh.adjacent.dial_probe.lock().unwrap() = Some(probe.clone());
            let owner = network.clone();
            let target = peer.clone();
            let leader = tokio::spawn(async move { connection(&owner, &target).await });
            probe.arrivals.acquire().await.unwrap().forget();
            let owner = network.clone();
            let waiter = tokio::spawn(async move { connection(&owner, &peer).await });
            leader.abort();
            assert!(matches!(leader.await, Err(error) if error.is_cancelled()));
            probe.arrivals.acquire().await.unwrap().forget();
            probe.release.add_permits(1);
            assert!(waiter.await.unwrap().is_ok());
            a.close().await.unwrap();
            b.close().await.unwrap();
        })
        .await
        .unwrap();
    });
}

#[test]
fn adjacent_dials_to_different_peers_can_overlap() {
    run(async {
        tokio::time::timeout(Duration::from_secs(15), async {
            let a = mesh_device("Synthetic dialing device", None).await;
            let b = mesh_device("Synthetic first peer", None).await;
            let c = mesh_device("Synthetic second peer", None).await;
            pair_members(&a, &b).await;
            pair_members(&a, &c).await;
            let first_peer = b.descriptor().unwrap().endpoint_id;
            let second_peer = c.descriptor().unwrap().endpoint_id;
            let network = a.network().unwrap();
            let probe = Arc::new(adjacent::DialProbe::default());
            *network.mesh.adjacent.dial_probe.lock().unwrap() = Some(probe.clone());
            let drive = async {
                probe.arrivals.acquire_many(2).await.unwrap().forget();
                probe.release.add_permits(2);
            };
            let (first, second, ()) = tokio::join!(
                connection(&network, &first_peer),
                connection(&network, &second_peer),
                drive,
            );
            assert_eq!(first.unwrap().slot.status().peer_id, first_peer);
            assert_eq!(second.unwrap().slot.status().peer_id, second_peer);
            a.close().await.unwrap();
            b.close().await.unwrap();
            c.close().await.unwrap();
        })
        .await
        .unwrap();
    });
}

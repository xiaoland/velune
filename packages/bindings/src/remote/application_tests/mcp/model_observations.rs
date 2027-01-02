use super::*;

#[test]
fn remote_first_model_read_settles_for_other_views() {
    use velune_application_api::{DataCursor, DataTopic};
    let root = TempRoot::new("remote-model-settlement");
    let local = Host::new(&root, "local");
    let host = Host::new(&root, "host");
    let proxy = local
        .endpoint
        .connect(pair(&local, &host), "reader".into())
        .unwrap();
    let watch = |cursor| {
        host.app
            .await_changes_with_data(
                None,
                None,
                vec![],
                vec![DataCursor {
                    topic: DataTopic::RuntimeModels,
                    cursor,
                }],
                2500,
            )
            .unwrap()
    };
    let cursor = watch(0).topics[0].cursor;
    let remote = proxy
        .runtime_model_observation("synthetic".into(), None, None, None, Default::default())
        .unwrap();
    assert!(!remote.retained_models().unwrap().is_empty());
    assert!(
        !watch(cursor).topics.is_empty(),
        "remote model read did not publish its settlement"
    );
    assert_eq!(
        host.app
            .runtime_model_observation(
                "synthetic".into(),
                None,
                None,
                None,
                velune_application_api::RuntimeModelReadMode::Observe
            )
            .unwrap(),
        remote
    );
}

#[test]
fn model_observation_installation_rejects_late_remote_results_and_connection_epochs() {
    use velune_application_api::{DataCursor, DataTopic, RuntimeModelReadMode::*};
    let root = TempRoot::new("remote-model-install");
    let local = Host::new(&root, "local");
    let host = Host::new(&root, "host");
    let proxy = local
        .endpoint
        .connect(pair(&local, &host), "picker".into())
        .unwrap();
    let read = |mode| proxy.runtime_model_observation("synthetic".into(), None, None, None, mode);
    let cursor = host
        .app
        .await_changes_with_data(
            None,
            None,
            vec![],
            vec![DataCursor {
                topic: DataTopic::RuntimeModels,
                cursor: 0,
            }],
            0,
        )
        .unwrap()
        .topics[0]
        .cursor;
    let target = ("synthetic".to_string(), None, None, None);
    let mut install = crate::composer::ModelCatalogInstall::default();
    let a = install.begin(Some("picker"), &target);
    let pending = read(Refresh).unwrap();
    assert!(pending.attempt.is_some() && pending.last_good.is_none());
    let alias = (
        "synthetic".to_string(),
        Some("synthetic:alias".into()),
        None,
        None,
    );
    let alias_attempt = install.begin(Some("another-view"), &alias);
    let notice = host
        .app
        .await_changes_with_data(
            None,
            None,
            vec![],
            vec![DataCursor {
                topic: DataTopic::RuntimeModels,
                cursor,
            }],
            5000,
        )
        .unwrap();
    assert!(!notice.topics.is_empty());
    let b = install.begin(Some("picker"), &target);
    let settled = read(Observe).unwrap();
    assert!(settled.attempt.is_none() && settled.failure.is_none() && settled.last_good.is_some());
    install
        .install(Some("picker"), target.clone(), b, &settled)
        .unwrap();
    assert!(
        install
            .install(Some("picker"), target.clone(), a, &pending)
            .is_err()
    );
    // Two views can use different conversation addresses for one observed source.
    assert!(
        install
            .install(Some("another-view"), alias, alias_attempt, &pending)
            .is_err()
    );
    let a = install.begin(Some("picker"), &target);
    let other = (
        "synthetic".to_string(),
        Some("other-space".into()),
        None,
        None,
    );
    install.begin(Some("picker"), &other);
    assert!(
        install
            .install(Some("picker"), target.clone(), a, &settled)
            .is_err()
    );
    install.begin(Some("picker"), &target);
    assert!(
        install
            .install(Some("picker"), target.clone(), a, &settled)
            .is_err()
    );

    let cursor = notice.topics[0].cursor;
    root.touch("host/block-models");
    let refreshing = read(Refresh).unwrap();
    assert!(refreshing.attempt.is_some());
    let remote = proxy.remote_backend().unwrap();
    let context = remote.context().unwrap();
    remote.controller.disconnect().unwrap();
    assert!(remote.check_catalog_connection(&context).is_err());
    assert_eq!(
        host.app
            .runtime_model_observation("synthetic".into(), None, None, None, Observe)
            .unwrap(),
        refreshing
    );
    root.touch("host/release-models");
    let notice = host
        .app
        .await_changes_with_data(
            None,
            None,
            vec![],
            vec![DataCursor {
                topic: DataTopic::RuntimeModels,
                cursor,
            }],
            5000,
        )
        .unwrap();
    assert_eq!(notice.topics[0].cursor, cursor.wrapping_add(1));
    let settled = host
        .app
        .runtime_model_observation("synthetic".into(), None, None, None, Observe)
        .unwrap();
    assert!(settled.attempt.is_none() && settled.failure.is_none());
    assert_eq!(settled.retained_models(), refreshing.retained_models());
    remote.controller.set_enabled(true).unwrap();
    local
        .endpoint
        .owner
        .runtime
        .block_on(remote.controller.connect())
        .unwrap();
    assert!(remote.check_catalog_connection(&context).is_err());
    assert_eq!(read(Observe).unwrap(), settled);

    let new_attempt = install.begin(Some("picker"), &target);
    let new_epoch = local
        .app
        .runtime_model_observation("synthetic".into(), None, None, None, Observe)
        .unwrap();
    assert_ne!(new_epoch.observation_epoch, settled.observation_epoch);
    install
        .install(Some("picker"), target.clone(), new_attempt, &new_epoch)
        .unwrap();
    let late = install.begin(Some("picker"), &target);
    assert!(
        install
            .install(Some("picker"), target, late, &settled)
            .is_err()
    );
}

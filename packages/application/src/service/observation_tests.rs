use super::*;
use crate::{
    Options,
    service::{history_workers::HistoryWorkers, runtime_catalog::CatalogWorker},
};
use std::sync::mpsc;

#[test]
fn observation_lease_expires_at_deadline_and_client_activity_renews_it() {
    let start = Instant::now();
    let mut observations = ViewObservations::default();
    observations.replace(
        BTreeSet::from([("runtime".into(), "conversation".into())]),
        start,
    );
    assert!(observations.active(start + Duration::from_secs(89)));

    let expiry = start + VIEW_OBSERVATION_LEASE;
    assert!(observations.expire(expiry));
    assert!(!observations.active(expiry));
    assert_eq!(observations.conversations.len(), 1);

    observations.renew(expiry);
    assert!(observations.active(expiry));
    assert!(observations.active(expiry + Duration::from_secs(89)));
    assert!(observations.expire(expiry + VIEW_OBSERVATION_LEASE));
}

#[test]
fn empty_observation_replacement_releases_the_view_immediately() {
    let now = Instant::now();
    let mut observations = ViewObservations::default();
    observations.replace(
        BTreeSet::from([("runtime".into(), "conversation".into())]),
        now,
    );
    observations.replace(BTreeSet::new(), now);
    assert!(!observations.active(now));
    assert!(observations.conversations.is_empty());
}

#[test]
fn recreated_client_view_rejects_replies_for_evicted_incarnation() {
    let root = velune_test_support::TempRoot::new("client-view-eviction");
    let application = Application::open(Options {
        home_directory: root.to_path_buf(),
        resources_directory: root.to_path_buf(),
    })
    .unwrap();
    let mut owner = Owner::new(
        application,
        mpsc::channel().0,
        Default::default(),
        HistoryWorkers::start().unwrap(),
        CatalogWorker::start().unwrap(),
    );
    let first = ClientViewId("first".into());
    let recent = ClientViewId("recent".into());
    owner.touch_client_view(&ClientView::Isolated(first.clone()));
    owner.touch_client_view(&ClientView::Isolated(recent.clone()));
    let first_incarnation = owner.views.incarnation(&first).unwrap();
    let recent_incarnation = owner.views.incarnation(&recent).unwrap();
    for i in 0..126 {
        owner.touch_client_view(&ClientView::Isolated(ClientViewId(format!("other-{i}"))));
    }
    owner.touch_client_view(&ClientView::Isolated(recent.clone()));
    owner.touch_client_view(&ClientView::Isolated(ClientViewId("overflow".into())));
    assert_eq!(owner.views.incarnation(&first), None);
    assert!(owner.views.is_current(&recent, recent_incarnation));

    owner.touch_client_view(&ClientView::Isolated(first.clone()));
    assert!(owner.views.incarnation(&first).is_some());
    assert!(!owner.views.is_current(&first, first_incarnation));
}

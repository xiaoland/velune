use super::*;
use velune_application_api::{ConversationGroupKey as Group, ConversationOrderItem as Item};

fn item(host: &str, id: &str, previous_position: Option<u32>) -> Item {
    Item {
        session: ProjectSessionAddress {
            host_id: host.into(),
            runtime_id: "codex".into(),
            conversation_id: id.into(),
        },
        previous_position,
    }
}

fn reorder(group: Group, ordered: Vec<Item>) -> ProjectLibraryOperation {
    ProjectLibraryOperation::SetConversationOrder { group, ordered }
}

fn pinned(app: &crate::Application, id: &str) -> Option<u32> {
    app.runtime.projects.positions("codex", id, None)?.pinned
}

#[test]
fn binding_restart_merge_and_partial_views_keep_each_hosts_slots() {
    let root = TempRoot::new("conversation-order");
    let mut a = open_node(&root.dir("a"), UNBOUND_HOST);
    let mut b = open_node(&root.dir("b"), "b");
    operation(
        &mut a,
        reorder(
            Group::Pinned,
            vec![
                item(UNBOUND_HOST, "same", None),
                item("b", "same", None),
                item(UNBOUND_HOST, "last", None),
            ],
        ),
    );
    a.runtime.bind_projects("a").unwrap();
    connect(&mut a, &mut b);
    assert_eq!(pinned(&a, "same"), Some(0));
    assert_eq!(pinned(&b, "same"), Some(1));
    assert_eq!(pinned(&b, "last"), None);
    // A filtered page on B includes only A. B's pinned entry must stay put.
    let previous = changes(&mut b);
    let swap = || {
        reorder(
            Group::Pinned,
            vec![item("a", "last", Some(2)), item("a", "same", Some(0))],
        )
    };
    operation(&mut b, swap());
    connect(&mut b, &mut a);
    drop(a);
    let mut a = open_node(&root.dir("a"), "a");
    assert_eq!(pinned(&a, "last"), Some(0));
    assert_eq!(pinned(&b, "same"), Some(1));
    assert_eq!(pinned(&a, "same"), Some(2));
    assert!(a.runtime.manage_project_library(swap()).is_err());
    assert_eq!(changes(&mut a), changes(&mut b));
    operation(&mut a, reorder(Group::Pinned, vec![]));
    connect(&mut a, &mut b);
    merge(&mut b, previous);
    assert_eq!(pinned(&b, "same"), None);
    assert_eq!(pinned(&a, "last"), None);
    assert_eq!(changes(&mut a), changes(&mut b));
}

#[test]
fn independent_groups_merge_and_concurrent_moves_converge() {
    let root = TempRoot::new("conversation-order-offline");
    let mut a = open_node(&root.dir("a"), "a");
    let mut b = open_node(&root.dir("b"), "b");
    let left = || vec![item("a", "s", None), item("b", "s", None)];
    let right = || vec![item("b", "s", None), item("a", "s", None)];
    operation(&mut a, reorder(Group::Project { path: None }, left()));
    operation(
        &mut b,
        reorder(
            Group::Runtime {
                runtime_id: "codex".into(),
            },
            right(),
        ),
    );
    operation(&mut a, reorder(Group::Pinned, left()));
    operation(&mut b, reorder(Group::Pinned, right()));
    connect(&mut a, &mut b);
    let pa = a.runtime.projects.positions("codex", "s", None).unwrap();
    let pb = b.runtime.projects.positions("codex", "s", None).unwrap();
    assert_eq!((pa.project, pb.project), (Some(0), Some(1)));
    assert_eq!((pa.runtime, pb.runtime), (Some(1), Some(0)));
    assert_eq!(
        a.runtime
            .projects
            .positions("codex", "s", Some("moved"))
            .unwrap()
            .project,
        None
    );
    let mut ranks = [pa.pinned, pb.pinned];
    ranks.sort();
    assert_eq!(ranks, [Some(0), Some(1)]);
    assert_eq!(changes(&mut a), changes(&mut b));
    let now = changes(&mut b);
    assert!(!merge(&mut a, now).1);
}

#[test]
fn invalid_moves_do_not_write_or_publish_an_order() {
    let root = TempRoot::new("conversation-order-invalid");
    let mut a = open_node(&root.dir("a"), "a");
    let before = changes(&mut a);
    let revision = a.runtime.project_library().revision;
    let x = item("a", "s", None);
    let y = item("b", "s", None);
    for op in [
        reorder(Group::All, vec![x.clone(), y.clone()]),
        reorder(
            Group::Runtime {
                runtime_id: "pi".into(),
            },
            vec![x.clone(), y.clone()],
        ),
        reorder(Group::Pinned, vec![x.clone(), x.clone()]),
        reorder(Group::Pinned, vec![x.clone(), item("b", " ", None)]),
        reorder(Group::Pinned, vec![x.clone(), item("", "id", None)]),
        reorder(Group::Pinned, vec![x.clone(), item("b", "s", Some(1))]),
        reorder(Group::Pinned, vec![x]),
    ] {
        assert!(a.runtime.manage_project_library(op).is_err());
    }
    assert_eq!(changes(&mut a), before);
    assert_eq!(a.runtime.project_library().revision, revision);
}

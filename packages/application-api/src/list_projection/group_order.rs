use crate::config::ConversationGroupKey;

/// Moves one shown group before another (or to the end) and returns the order to store.
/// Groups hidden by the current filter keep their slots. `None` means nothing changes.
#[uniffi::export]
pub fn conversation_group_order_after_move(
    stored: Vec<ConversationGroupKey>,
    shown: Vec<ConversationGroupKey>,
    sorted_manually: bool,
    moving: ConversationGroupKey,
    before: Option<ConversationGroupKey>,
) -> Option<Vec<ConversationGroupKey>> {
    let shown = shown.into_iter().filter(movable).collect();
    order_after_move(stored, shown, sorted_manually, &moving, before.as_ref())
}

/// The same rule for a list spanning devices, whose groups are addressed by opaque ids.
#[uniffi::export]
pub fn aggregated_group_order_after_move(
    stored: Vec<String>,
    shown: Vec<String>,
    moving: String,
    before: Option<String>,
) -> Option<Vec<String>> {
    order_after_move(stored, shown, true, &moving, before.as_ref())
}

/// The order to store when the user switches to manual sorting: what is on screen stays put.
#[uniffi::export]
pub fn conversation_group_order_for_manual_sort(
    stored: Vec<ConversationGroupKey>,
    shown: Vec<ConversationGroupKey>,
) -> Vec<ConversationGroupKey> {
    with_unregistered(
        stored,
        &shown.into_iter().filter(movable).collect::<Vec<_>>(),
    )
}

/// Pinned, status and ungrouped sections have fixed positions.
#[uniffi::export]
pub fn conversation_group_allows_move(group: ConversationGroupKey) -> bool {
    movable(&group)
}

fn movable(key: &ConversationGroupKey) -> bool {
    matches!(
        key,
        ConversationGroupKey::Project { .. } | ConversationGroupKey::Runtime { .. }
    )
}

fn with_unregistered<T: Clone + PartialEq>(mut stored: Vec<T>, shown: &[T]) -> Vec<T> {
    for key in shown {
        if !stored.contains(key) {
            stored.push(key.clone());
        }
    }
    stored
}

fn order_after_move<T: Clone + PartialEq>(
    stored: Vec<T>,
    shown: Vec<T>,
    sorted_manually: bool,
    moving: &T,
    before: Option<&T>,
) -> Option<Vec<T>> {
    if !shown.contains(moving) || before == Some(moving) {
        return None;
    }
    let mut moved: Vec<T> = shown.iter().filter(|key| *key != moving).cloned().collect();
    let target = before
        .and_then(|before| moved.iter().position(|key| key == before))
        .unwrap_or(moved.len());
    moved.insert(target, moving.clone());
    if moved == shown {
        return None;
    }
    if !sorted_manually {
        // The stored order was not on screen, so the shown order takes its place.
        moved.extend(stored.into_iter().filter(|key| !shown.contains(key)));
        return Some(moved);
    }
    let mut next = moved.into_iter();
    Some(
        with_unregistered(stored, &shown)
            .into_iter()
            .map(|key| {
                if shown.contains(&key) {
                    next.next().unwrap_or(key)
                } else {
                    key
                }
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(value: &str) -> Vec<String> {
        value.split_whitespace().map(str::to_owned).collect()
    }

    fn moved(
        stored: &str,
        shown: &str,
        manual: bool,
        key: &str,
        to: Option<&str>,
    ) -> Option<String> {
        let to = to.map(str::to_owned);
        order_after_move(
            ids(stored),
            ids(shown),
            manual,
            &key.to_owned(),
            to.as_ref(),
        )
        .map(|order| order.join(" "))
    }

    #[test]
    fn moving_a_shown_group_keeps_hidden_groups_in_their_slots() {
        assert_eq!(
            moved("a hidden b c", "a b c", true, "c", Some("a")).as_deref(),
            Some("c hidden a b")
        );
        assert_eq!(
            moved("a hidden b", "a b new", true, "a", None).as_deref(),
            Some("b hidden new a")
        );
    }

    #[test]
    fn first_manual_move_adopts_the_shown_order_without_losing_hidden_groups() {
        assert_eq!(
            moved("b hidden a", "a b c", false, "c", Some("b")).as_deref(),
            Some("a c b hidden")
        );
    }

    #[test]
    fn moves_that_change_nothing_are_not_stored() {
        assert_eq!(moved("a b", "a b", true, "a", Some("a")), None);
        assert_eq!(moved("a b", "a b", true, "a", Some("b")), None);
        assert_eq!(moved("a b", "a b", true, "b", None), None);
        assert_eq!(moved("a b", "a b", true, "gone", None), None);
    }

    #[test]
    fn fixed_sections_never_enter_the_stored_order() {
        let project = |id: &str| ConversationGroupKey::Project {
            path: Some(id.into()),
        };
        let shown = vec![ConversationGroupKey::Pinned, project("a"), project("b")];
        assert_eq!(
            conversation_group_order_for_manual_sort(vec![project("x")], shown.clone()),
            [project("x"), project("a"), project("b")]
        );
        assert_eq!(
            conversation_group_order_after_move(
                Vec::new(),
                shown.clone(),
                true,
                ConversationGroupKey::Pinned,
                None
            ),
            None
        );
        assert_eq!(
            conversation_group_order_after_move(
                Vec::new(),
                shown,
                true,
                project("b"),
                Some(project("a"))
            ),
            Some(vec![project("b"), project("a")])
        );
    }
}

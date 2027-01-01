use crate::config::ConversationGroupKey;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Clone)]
pub(in crate::local) struct BrowserWindow {
    extra_pages: RefCell<BTreeMap<ConversationGroupKey, u32>>,
    initial_loads: RefCell<BTreeMap<ConversationGroupKey, InitialWindow>>,
    archived: bool,
    pub(in crate::local) generation: u64,
    pub(in crate::local) failures: Vec<crate::ConversationListFailure>,
}

/// The rows a group was first given, and how many conversations it held since.
/// Conversations that arrive later widen the window, so a new one never pushes a
/// row the user has already seen behind "show remaining".
#[derive(Clone, Copy)]
struct InitialWindow {
    rows: usize,
    count: usize,
}

impl BrowserWindow {
    pub(super) fn is_archived(&self) -> bool {
        self.archived
    }

    pub(super) fn show_archived(&mut self, archived: bool) {
        if self.archived != archived {
            *self = Self {
                archived,
                generation: self.generation + 1,
                ..Self::default()
            };
        }
    }

    pub(super) fn load_more(&mut self, group: ConversationGroupKey) {
        if !self
            .failures
            .iter()
            .any(|failure| failure.group.as_ref() == Some(&group))
        {
            *self.extra_pages.get_mut().entry(group).or_default() += 1;
        }
    }

    pub(super) fn release_initial_capacity(&self, group: &ConversationGroupKey) {
        let mut initial = self.initial_loads.borrow_mut();
        if initial.remove(group).is_some_and(|window| window.rows > 0) {
            initial.retain(|_, window| window.rows > 0);
        }
    }

    pub(super) fn reset_initial_capacity(&self) {
        self.initial_loads.borrow_mut().clear();
    }

    pub(super) fn reset_pages(&mut self) {
        self.generation += 1;
        self.failures.clear();
        self.extra_pages.get_mut().clear();
        self.initial_loads.get_mut().clear();
    }

    pub(super) fn remaining_initial_capacity<'a>(
        &self,
        groups: impl Iterator<Item = &'a ConversationGroupKey>,
        total: usize,
    ) -> usize {
        let present: BTreeSet<_> = groups.collect();
        let mut initial = self.initial_loads.borrow_mut();
        initial.retain(|key, _| present.contains(key));
        total.saturating_sub(initial.values().map(|window| window.rows).sum())
    }

    pub(super) fn loaded_rows(
        &self,
        group: &ConversationGroupKey,
        count: usize,
        page: usize,
        remaining: &mut usize,
    ) -> usize {
        let extra = self.extra_pages.borrow().get(group).copied().unwrap_or(0) as usize;
        // All sources share this one group. An index arriving asynchronously
        // must not count as the user requesting more pages.
        if *group == ConversationGroupKey::All {
            return count.min(page.min(*remaining) + page * extra);
        }
        if matches!(
            group,
            ConversationGroupKey::Pinned | ConversationGroupKey::Status { .. }
        ) {
            return count.min(page * (1 + extra));
        }
        let mut initial = self.initial_loads.borrow_mut();
        let window = initial.entry(group.clone()).or_insert_with(|| {
            let rows = page.min(*remaining).min(count);
            *remaining -= rows;
            InitialWindow { rows, count }
        });
        window.rows += count.saturating_sub(window.count);
        window.count = count;
        count.min(window.rows + page * extra)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(window: &BrowserWindow, group: &ConversationGroupKey, count: usize) -> usize {
        let mut remaining = window.remaining_initial_capacity(std::iter::once(group), 50);
        window.loaded_rows(group, count, 10, &mut remaining)
    }

    #[test]
    fn ungrouped_sources_share_one_page_until_the_user_expands_it() {
        let mut window = BrowserWindow::default();
        let all = ConversationGroupKey::All;
        assert_eq!(rows(&window, &all, 3), 3);
        assert_eq!(rows(&window, &all, 29), 10);
        window.load_more(all.clone());
        assert_eq!(rows(&window, &all, 29), 20);
        window.load_more(all.clone());
        assert_eq!(rows(&window, &all, 29), 29);
    }

    #[test]
    fn a_large_pinned_group_has_its_own_page_and_does_not_expand_recent_rows() {
        let mut window = BrowserWindow::default();
        let pinned = ConversationGroupKey::Pinned;
        assert_eq!(rows(&window, &pinned, 700), 10);
        window.load_more(pinned.clone());
        assert_eq!(rows(&window, &pinned, 700), 20);
        assert_eq!(rows(&window, &ConversationGroupKey::All, 700), 10);
    }

    #[test]
    fn arriving_conversations_never_push_shown_rows_out_of_the_window() {
        let window = BrowserWindow::default();
        let all = ConversationGroupKey::All;
        assert_eq!(rows(&window, &all, 1), 1);
        assert_eq!(rows(&window, &all, 2), 2);

        let project = ConversationGroupKey::Project {
            path: Some("/p".into()),
        };
        assert_eq!(rows(&window, &project, 12), 10);
        assert_eq!(
            rows(&window, &project, 13),
            11,
            "the arrival is shown beside the ten seen rows"
        );
        assert_eq!(
            rows(&window, &project, 12),
            11,
            "removing a row reveals the next instead of shrinking"
        );
    }
}

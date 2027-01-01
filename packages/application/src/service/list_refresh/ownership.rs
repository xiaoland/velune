use super::*;

impl Owner {
    pub(super) fn finish_list_replies(
        &mut self,
        waiters: Vec<ListWaiter>,
        mut progress: WindowProgress,
        completion: mpsc::Sender<Job>,
    ) {
        let mut unfinished = Vec::new();
        for (index, waiter) in waiters.into_iter().enumerate() {
            let outcome = self.install_owned_list_outcome(index, &waiter, &mut progress);
            if waiter.reply.is_none() {
                continue;
            }
            let result = outcome.and_then(|failures| self.read_refreshed_list(&waiter, &failures));
            if let Ok(ApplicationReply {
                response: Response::SearchConversations(found),
                ..
            }) = &result
                && let crate::SearchCoverage::Partial { pending, .. } = &found.coverage
                && !pending.is_empty()
            {
                if waiter.retried {
                    let failure = unsettled_search_failure(pending);
                    self.reply_to_list(waiter, Err(failure));
                } else {
                    unfinished.push(waiter);
                }
            } else {
                self.reply_to_list(waiter, result);
            }
        }
        self.retry_list_waiters(unfinished, completion);
    }

    pub(super) fn list_window_for_waiters(
        &mut self,
        waiters: &[ListWaiter],
        source: Option<&str>,
        progress: &mut WindowProgress,
    ) -> Option<ListWindowRead> {
        let mut window: Option<ListWindowRead> = None;
        for (index, waiter) in waiters.iter().enumerate() {
            if !self.list_window_is_current(waiter) {
                continue;
            }
            let wanted = self.with_view(&waiter.view, waiter.remote, |application| {
                let core = &application.runtime;
                // Toggling a settled scope reuses its loaded rows. A changed
                // native directory can bring a new or edited row into the page.
                let keep_loaded = matches!(waiter.kind, ListReply::ShowArchived { index_generation }
                    if index_generation == core.list_index_generation());
                let group = match &waiter.kind {
                    ListReply::PageMore(group) => Some(group),
                    _ => None,
                };
                core.prepare_list_window(
                    source,
                    waiter.kind.want(),
                    progress,
                    index,
                    group,
                    keep_loaded,
                )
            });
            if let Some(window) = &mut window {
                window.merge(wanted);
            } else {
                window = Some(wanted);
            }
        }
        window.filter(|window| !window.is_empty())
    }

    pub(super) fn install_view_archives(&mut self, waiters: &[ListWaiter], source: &str) {
        let read = self.application.runtime.take_archive(source);
        let scan = (source.to_owned(), true);
        let mut views = BTreeSet::new();
        for waiter in waiters {
            if waiter.scans.contains(&scan)
                && self.list_window_is_current(waiter)
                && views.insert(&waiter.view)
            {
                self.with_view(&waiter.view, waiter.remote, |application| {
                    application.runtime.set_archive(source, read.clone());
                });
            }
        }
    }

    fn list_window_is_current(&mut self, waiter: &ListWaiter) -> bool {
        !self.list_view_expired(waiter)
            && self.with_view(&waiter.view, waiter.remote, |application| {
                application.runtime.list_window_generation() == waiter.window_generation
            })
    }

    fn install_owned_list_outcome(
        &mut self,
        index: usize,
        waiter: &ListWaiter,
        progress: &mut WindowProgress,
    ) -> Result<Vec<crate::HistoryFailure>, Failure> {
        if self.list_view_expired(waiter) {
            return Err(list_view_closed());
        }
        if !self.list_window_is_current(waiter) {
            return Err(Failure::new(
                FailureClass::Stale,
                "读取期间会话列表范围已改变",
            ));
        }
        let (demand, failures) = progress.outcome(index, &waiter.scans);
        match &waiter.kind {
            ListReply::Search(_) => return Ok(failures),
            ListReply::Configuration
            | ListReply::ShowArchived { .. }
            | ListReply::Preferences
            | ListReply::PageMore(_) => {
                let group = match &waiter.kind {
                    ListReply::PageMore(group) => Some(group),
                    _ => None,
                };
                self.with_view(&waiter.view, waiter.remote, |application| {
                    application
                        .runtime
                        .install_list_failures(group, &demand, failures);
                });
            }
            ListReply::ChangedSources(_) | ListReply::Renamed { .. } | ListReply::Organized(_) => {}
        }
        Ok(Vec::new())
    }
}

use super::*;

#[derive(Clone)]
pub(crate) struct ClientState {
    session: session::SessionKey,
    window: organization::BrowserWindow,
    pub(super) preferences: crate::config::ConversationBrowserPreferences,
    pub(super) limits: crate::ConversationBrowserLimits,
    pub(super) outline: crate::config::OutlinePresentation,
    pub(super) linked_opening: crate::config::LinkedConversationOpening,
    pub(super) usage_display: crate::config::UsageDisplay,
    pub(super) context_usage_display: crate::config::UsageDisplay,
    pub(super) status: Vec<crate::config::StatusLineItem>,
    choices: crate::config::ComposerChoices,
    runtime: Option<String>,
    listed: organization::ListedProjection,
    archived: BTreeMap<String, browsing::HistoryArchive>,
    archive_refresh_required: bool,
    read_generation: u64,
}
impl CoreRuntime {
    pub(crate) fn retain_private_runtime_settings(&self, runtime: &mut RuntimeInstance) {
        if !runtime.settings.contains_key("acpLaunch")
            && let Some(launch) = self
                .runtime_instances
                .iter()
                .find(|stored| stored.id == runtime.id && stored.type_id == runtime.type_id)
                .and_then(|stored| stored.settings.get("acpLaunch"))
        {
            runtime.settings.insert("acpLaunch".into(), launch.clone());
        }
    }

    pub(crate) fn client_state(&self) -> ClientState {
        ClientState {
            session: session::SessionKey::default(),
            window: Default::default(),
            preferences: self.conversation_browser_preferences.clone(),
            limits: self.conversation_browser_limits,
            outline: self.outline_presentation,
            linked_opening: self.linked_conversation_opening,
            usage_display: self.usage_display,
            context_usage_display: self.context_usage_display,
            status: self.status_line.clone(),
            choices: self.composer_choices.clone(),
            runtime: None,
            listed: Default::default(),
            archived: BTreeMap::new(),
            archive_refresh_required: false,
            read_generation: self.native_read_generation,
        }
    }
    pub(crate) fn enter_client_state(&mut self, state: &mut ClientState, isolated: bool) {
        self.local_presentation_commit.borrow_mut().take();
        self.device_usage_display_in_view = Some(self.usage_display);
        self.client_baseline = isolated.then(|| Box::new(self.client_state()));
        self.swap_view_fields(state);
        let current = self.session.key;
        self.focus_key(state.session);
        state.session = current;
    }
    pub(crate) fn leave_client_state(&mut self, state: &mut ClientState) {
        let current = self.session.key;
        self.focus_key(state.session);
        state.session = current;
        self.swap_view_fields(state);
        if let Some(committed) = self.local_presentation_commit.borrow_mut().take() {
            self.conversation_browser_preferences = committed.preferences;
            self.conversation_browser_limits = committed.limits;
            self.outline_presentation = committed.outline;
            self.linked_conversation_opening = committed.linked_opening;
            self.usage_display = committed.usage_display;
            self.context_usage_display = committed.context_usage_display;
            self.status_line = committed.status;
        }
        self.client_baseline = None;
        self.device_usage_display_in_view = None;
    }
    fn swap_view_fields(&mut self, state: &mut ClientState) {
        std::mem::swap(&mut self.browser_window, &mut state.window);
        std::mem::swap(
            &mut self.conversation_browser_preferences,
            &mut state.preferences,
        );
        std::mem::swap(&mut self.conversation_browser_limits, &mut state.limits);
        std::mem::swap(&mut self.outline_presentation, &mut state.outline);
        std::mem::swap(
            &mut self.linked_conversation_opening,
            &mut state.linked_opening,
        );
        std::mem::swap(&mut self.usage_display, &mut state.usage_display);
        std::mem::swap(
            &mut self.context_usage_display,
            &mut state.context_usage_display,
        );
        std::mem::swap(&mut self.status_line, &mut state.status);
        if self.client_baseline.is_some() {
            std::mem::swap(&mut self.composer_choices, &mut state.choices);
        }
        std::mem::swap(&mut self.next_turn_runtime_id, &mut state.runtime);
        std::mem::swap(self.last_listed.get_mut(), &mut state.listed);
        std::mem::swap(self.archived_listing.get_mut(), &mut state.archived);
        std::mem::swap(
            self.archive_refresh_required.get_mut(),
            &mut state.archive_refresh_required,
        );
        std::mem::swap(&mut self.view_read_generation, &mut state.read_generation);
        if self.view_read_generation != self.native_read_generation {
            *self.last_listed.get_mut() = Default::default();
            if !self.archived_listing.get_mut().is_empty() {
                self.archived_listing.get_mut().clear();
                self.archive_refresh_required.set(true);
            }
            self.view_read_generation = self.native_read_generation;
        }
    }
    #[cfg(test)]
    pub(crate) fn advance(&mut self) -> Result<(), RuntimeError> {
        if self.restart_shutdown.is_some() {
            return self.drain_sessions();
        }
        self.advance_detached_turns();
        self.advance_cohub_observations();
        let result = self.drain_sessions();
        self.finish_mcp_controls();
        self.serve_direct_collaboration();
        self.sync_due_resources();
        self.retire_gateway_configurations();
        self.advance_scheduled_tasks();
        self.deliver_mcp_wakes();
        self.advance_restart_resume();
        self.trim_sessions();
        result
    }
}

use super::*;
use crate::{Command, Response, repository::PresentationDefaults};

impl CoreRuntime {
    fn presentation_defaults(&self) -> PresentationDefaults {
        PresentationDefaults {
            preferences: self.conversation_browser_preferences.clone(),
            limits: self.conversation_browser_limits,
            outline: self.outline_presentation,
            linked_opening: self.linked_conversation_opening,
            usage_display: self.usage_display,
            context_usage_display: self.context_usage_display,
            status: self.status_line.clone(),
        }
    }

    pub(crate) fn prepare_presentation(
        &self,
        command: &Command,
    ) -> Result<(PresentationDefaults, Option<Response>), RuntimeError> {
        let mut defaults = self.presentation_defaults();
        let response = match command {
            Command::SetConversationBrowserPreferences { preferences } => {
                self.validate_browser_preferences(preferences)?;
                defaults.preferences = preferences.clone();
                None
            }
            Command::SetConversationBrowserLimits { limits } => {
                self.validate_browser_limits(*limits)?;
                defaults.limits = *limits;
                Some(Response::SetConversationBrowserLimits(*limits))
            }
            Command::SetOutlinePresentation { presentation } => {
                defaults.outline = *presentation;
                Some(Response::SetOutlinePresentation(*presentation))
            }
            Command::SetLinkedConversationOpening { opening } => {
                defaults.linked_opening = *opening;
                Some(Response::SetLinkedConversationOpening(*opening))
            }
            Command::SetUsageDisplay { display } => {
                defaults.usage_display = *display;
                Some(Response::SetUsageDisplay(*display))
            }
            Command::SetContextUsageDisplay { display } => {
                defaults.context_usage_display = *display;
                Some(Response::SetContextUsageDisplay(*display))
            }
            Command::SetStatusLine { items } => {
                defaults.status = crate::config::canonical_status_line(items.clone());
                Some(Response::SetStatusLine(defaults.status.clone()))
            }
            _ => unreachable!("presentation command"),
        };
        Ok((defaults, response))
    }

    pub(crate) fn install_presentation(&mut self, defaults: PresentationDefaults) {
        let previous = std::mem::replace(
            &mut self.conversation_browser_preferences,
            defaults.preferences,
        );
        let limits = std::mem::replace(&mut self.conversation_browser_limits, defaults.limits);
        self.outline_presentation = defaults.outline;
        self.linked_conversation_opening = defaults.linked_opening;
        self.usage_display = defaults.usage_display;
        self.context_usage_display = defaults.context_usage_display;
        self.status_line = defaults.status;
        self.update_browser_window(&previous);
        if limits != defaults.limits {
            self.reset_browser_pages();
        }
    }

    fn persist_presentation_defaults(&self) -> Result<(), RuntimeError> {
        if self.client_baseline.is_some() {
            return Ok(());
        }
        let defaults = self.presentation_defaults();
        defaults.store(&self.options.home_directory)?;
        *self.local_presentation_commit.borrow_mut() = Some(defaults);
        Ok(())
    }

    pub(crate) fn set_conversation_browser_preferences(
        &mut self,
        preferences: crate::config::ConversationBrowserPreferences,
    ) -> Result<crate::ConfigurationSnapshot, RuntimeError> {
        self.apply_conversation_browser_preferences(preferences)?;
        Ok(self.cached_list())
    }

    pub(crate) fn apply_conversation_browser_preferences(
        &mut self,
        preferences: crate::config::ConversationBrowserPreferences,
    ) -> Result<(), RuntimeError> {
        self.validate_browser_preferences(&preferences)?;
        let previous = std::mem::replace(&mut self.conversation_browser_preferences, preferences);
        if let Err(error) = self.persist_presentation_defaults() {
            self.conversation_browser_preferences = previous;
            return Err(error);
        }
        self.update_browser_window(&previous);
        Ok(())
    }

    fn validate_browser_preferences(
        &self,
        preferences: &crate::config::ConversationBrowserPreferences,
    ) -> Result<(), RuntimeError> {
        if let Some(error) = preferences
            .runtime_id
            .as_deref()
            .and_then(|id| self.unsupported_cohub_agent_operation(id))
        {
            return Err(error);
        }
        Ok(())
    }

    fn update_browser_window(&mut self, previous: &crate::config::ConversationBrowserPreferences) {
        let current = &self.conversation_browser_preferences;
        for group in &current.collapsed {
            if !previous.collapsed.contains(group) {
                self.release_collapsed_browser_capacity(group);
            }
        }
        if (
            current.grouping,
            &current.runtime_id,
            &current.project,
            current.initiator.unwrap_or_default(),
            current.attention_first,
        ) != (
            previous.grouping,
            &previous.runtime_id,
            &previous.project,
            previous.initiator.unwrap_or_default(),
            previous.attention_first,
        ) {
            self.reset_browser_pages();
        }
    }

    pub(crate) fn presentation_home(&self) -> std::path::PathBuf {
        self.options.home_directory.clone()
    }

    pub(crate) fn set_outline_presentation(
        &mut self,
        presentation: crate::config::OutlinePresentation,
    ) -> Result<crate::config::OutlinePresentation, RuntimeError> {
        let previous = self.outline_presentation;
        self.outline_presentation = presentation;
        if let Err(error) = self.persist_presentation_defaults() {
            self.outline_presentation = previous;
            return Err(error);
        }
        Ok(presentation)
    }

    pub(crate) fn set_linked_conversation_opening(
        &mut self,
        opening: crate::config::LinkedConversationOpening,
    ) -> Result<crate::config::LinkedConversationOpening, RuntimeError> {
        let previous = self.linked_conversation_opening;
        self.linked_conversation_opening = opening;
        if let Err(error) = self.persist_presentation_defaults() {
            self.linked_conversation_opening = previous;
            return Err(error);
        }
        Ok(opening)
    }

    pub(crate) fn set_usage_display(
        &mut self,
        display: crate::config::UsageDisplay,
    ) -> Result<crate::config::UsageDisplay, RuntimeError> {
        let previous = self.usage_display;
        self.usage_display = display;
        if let Err(error) = self.persist_presentation_defaults() {
            self.usage_display = previous;
            return Err(error);
        }
        Ok(display)
    }

    pub(crate) fn set_context_usage_display(
        &mut self,
        display: crate::config::UsageDisplay,
    ) -> Result<crate::config::UsageDisplay, RuntimeError> {
        let previous = self.context_usage_display;
        self.context_usage_display = display;
        if let Err(error) = self.persist_presentation_defaults() {
            self.context_usage_display = previous;
            return Err(error);
        }
        Ok(display)
    }

    pub(crate) fn set_status_line(
        &mut self,
        items: Vec<crate::config::StatusLineItem>,
    ) -> Result<Vec<crate::config::StatusLineItem>, RuntimeError> {
        let items = crate::config::canonical_status_line(items);
        let previous = std::mem::replace(&mut self.status_line, items);
        if let Err(error) = self.persist_presentation_defaults() {
            self.status_line = previous;
            return Err(error);
        }
        Ok(self.status_line.clone())
    }

    pub(crate) fn set_conversation_browser_limits(
        &mut self,
        limits: crate::ConversationBrowserLimits,
    ) -> Result<crate::ConversationBrowserLimits, RuntimeError> {
        self.validate_browser_limits(limits)?;
        let previous = self.conversation_browser_limits;
        self.conversation_browser_limits = limits;
        if let Err(error) = self.persist_presentation_defaults() {
            self.conversation_browser_limits = previous;
            return Err(error);
        }
        if limits != previous {
            self.reset_browser_pages();
        }
        Ok(limits)
    }

    fn validate_browser_limits(
        &self,
        limits: crate::ConversationBrowserLimits,
    ) -> Result<(), RuntimeError> {
        if limits.page == 0 || limits.total == 0 {
            return Err(RuntimeError::invalid("会话加载数量必须大于零"));
        }
        Ok(())
    }
}

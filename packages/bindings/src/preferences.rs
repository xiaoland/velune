use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn set_outline_presentation(
        &self,
        presentation: OutlinePresentation,
    ) -> Result<OutlinePresentation, BindingError> {
        request!(
            self,
            "set_outline_presentation",
            SetOutlinePresentation { presentation }
        )
    }
    pub fn set_linked_conversation_opening(
        &self,
        opening: LinkedConversationOpening,
    ) -> Result<LinkedConversationOpening, BindingError> {
        request!(
            self,
            "set_linked_conversation_opening",
            SetLinkedConversationOpening { opening }
        )
    }
    pub fn set_usage_display(&self, display: UsageDisplay) -> Result<UsageDisplay, BindingError> {
        request!(self, "set_usage_display", SetUsageDisplay { display })
    }
    pub fn set_context_usage_display(
        &self,
        display: UsageDisplay,
    ) -> Result<UsageDisplay, BindingError> {
        request!(
            self,
            "set_context_usage_display",
            SetContextUsageDisplay { display }
        )
    }
    pub fn set_status_line(
        &self,
        items: Vec<StatusLineItem>,
    ) -> Result<Vec<StatusLineItem>, BindingError> {
        request!(self, "set_status_line", SetStatusLine { items })
    }
    pub fn set_conversation_browser_preferences(
        &self,
        preferences: ConversationBrowserPreferences,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "set_conversation_browser_preferences",
            SetConversationBrowserPreferences { preferences }
        )
    }
}

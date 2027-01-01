use super::*;
use command_groups::Preferences;

impl Application {
    pub(super) fn dispatch_preferences(&mut self, command: Preferences) -> Result<Response, Error> {
        Ok(match command {
            Preferences::ReadConfiguration => {
                Response::ReadConfiguration(self.allowed_during_login(|core| core.list())?)
            }
            Preferences::SetOutlinePresentation { presentation } => {
                Response::SetOutlinePresentation(
                    self.standard(|core| core.set_outline_presentation(presentation))?,
                )
            }
            Preferences::SetLinkedConversationOpening { opening } => {
                Response::SetLinkedConversationOpening(
                    self.standard(|core| core.set_linked_conversation_opening(opening))?,
                )
            }
            Preferences::SetUsageDisplay { display } => {
                Response::SetUsageDisplay(self.standard(|core| core.set_usage_display(display))?)
            }
            Preferences::SetContextUsageDisplay { display } => Response::SetContextUsageDisplay(
                self.standard(|core| core.set_context_usage_display(display))?,
            ),
            Preferences::SetStatusLine { items } => {
                Response::SetStatusLine(self.standard(|core| core.set_status_line(items))?)
            }
            Preferences::SetConversationBrowserPreferences { preferences } => {
                Response::SetConversationBrowserPreferences(
                    self.standard(|core| core.set_conversation_browser_preferences(preferences))?,
                )
            }
            Preferences::ReadComposerDrafts => {
                Response::ReadComposerDrafts(self.composer.legacy_drafts())
            }
            Preferences::SetComposerDraft {
                conversation_id,
                text,
            } => {
                self.composer
                    .legacy_edit(conversation_id, Some(text), None)?;
                Response::SetComposerDraft
            }
            Preferences::ReadComposerChoices => {
                let mut choices = self.standard(|core| core.composer_choices())?;
                choices.conversations = self.composer.legacy_intents();
                Response::ReadComposerChoices(choices)
            }
            Preferences::SetNextTurnIntent { intent } => {
                self.composer
                    .legacy_edit(intent.conversation_id.clone(), None, Some(intent))?;
                Response::SetNextTurnIntent
            }
            Preferences::SetRuntimeComposerChoices { choices } => {
                self.standard(|runtime| runtime.set_runtime_composer_choices(choices))?;
                Response::SetRuntimeComposerChoices
            }
        })
    }
}

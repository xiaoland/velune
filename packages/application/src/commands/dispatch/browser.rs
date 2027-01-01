use super::*;
use command_groups::Browser;

impl Application {
    pub(super) fn dispatch_browser(&mut self, command: Browser) -> Result<Response, Error> {
        Ok(match command {
            Browser::ManageProjectLibrary { operation } => Response::ManageProjectLibrary(
                self.standard(|core| core.manage_project_library(operation))?,
            ),
            Browser::SetConversationBrowserLimits { limits } => {
                Response::SetConversationBrowserLimits(
                    self.standard(|core| core.set_conversation_browser_limits(limits))?,
                )
            }
            Browser::OrganizeConversations {
                conversations,
                change,
            } => Response::OrganizeConversations(
                self.standard(|core| core.organize_conversations(conversations, change))?,
            ),
            Browser::DismissConversationFailure {
                runtime_id,
                conversation_id,
                failure_id,
            } => {
                self.standard(|core| {
                    core.dismiss_conversation_failure(&runtime_id, &conversation_id, &failure_id)
                })?;
                Response::DismissConversationFailure
            }
            Browser::LoadMoreConversations { group } => Response::LoadMoreConversations(
                self.standard(|core| core.load_more_conversations(group))?,
            ),
            Browser::ShowArchivedConversations { .. } | Browser::SearchConversations { .. } => {
                return Err(Error::from(crate::Failure::new(
                    crate::FailureClass::Unsupported,
                    "归档视图与搜索只能经应用所有者的历史读取发出",
                )));
            }
            Browser::ResolveAgentUri { uri, runtime_id } => {
                Response::ResolveAgentUri(self.allowed_during_login(|core| {
                    core.resolve_agent_uri(&uri, runtime_id.as_deref())
                })?)
            }
            Browser::FindConversation { conversation_id } => Response::FindConversation(
                self.allowed_during_login(|core| core.find_conversation(conversation_id))?,
            ),
        })
    }
}

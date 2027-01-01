use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn list(&self) -> Result<ConfigurationSnapshot, BindingError> {
        request!(self, "list", ReadConfiguration)
    }
    pub fn manage_project_library(
        &self,
        operation: ProjectLibraryOperation,
    ) -> Result<ProjectLibraryResult, BindingError> {
        request!(
            self,
            "manage_project_library",
            ManageProjectLibrary { operation }
        )
    }
    pub fn read_indexed_conversation_directory(&self) -> Result<IndexedDirectory, BindingError> {
        request!(
            self,
            "read_indexed_conversation_directory",
            ReadIndexedConversationDirectory
        )
    }

    pub fn set_conversation_browser_limits(
        &self,
        limits: ConversationBrowserLimits,
    ) -> Result<ConversationBrowserLimits, BindingError> {
        request!(
            self,
            "set_conversation_browser_limits",
            SetConversationBrowserLimits { limits }
        )
    }
    pub fn organize_conversations(
        &self,
        conversations: Vec<ConversationReference>,
        change: ConversationOrganizationChange,
    ) -> Result<velune_application_api::OrganizationReceipt, BindingError> {
        request!(
            self,
            "organize_conversations",
            OrganizeConversations {
                conversations,
                change
            }
        )
    }
    pub fn dismiss_conversation_failure(
        &self,
        runtime_id: String,
        conversation_id: String,
        failure_id: String,
    ) -> Result<(), BindingError> {
        request!(self, "dismiss_conversation_failure", DismissConversationFailure { runtime_id, conversation_id, failure_id }; unit)
    }
    pub fn load_more_conversations(
        &self,
        group: ConversationGroupKey,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "load_more_conversations",
            LoadMoreConversations { group }
        )
    }
    pub fn show_archived_conversations(
        &self,
        archived: bool,
    ) -> Result<ConfigurationSnapshot, BindingError> {
        request!(
            self,
            "show_archived_conversations",
            ShowArchivedConversations { archived }
        )
    }
    pub fn search_conversations(&self, text: String) -> Result<ConversationSearch, BindingError> {
        request!(self, "search_conversations", SearchConversations { text })
    }
    pub fn resolve_agent_uri(
        &self,
        uri: String,
        runtime_id: Option<String>,
    ) -> Result<AgentUriResolution, BindingError> {
        request!(
            self,
            "resolve_agent_uri",
            ResolveAgentUri { uri, runtime_id }
        )
    }
    pub fn find_conversation(
        &self,
        conversation_id: String,
    ) -> Result<Option<ListedConversation>, BindingError> {
        request!(
            self,
            "find_conversation",
            FindConversation { conversation_id }
        )
    }

    pub fn rename_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
        title: String,
    ) -> Result<velune_application_api::ConversationRenameReceipt, BindingError> {
        request!(
            self,
            "rename_conversation",
            RenameConversation {
                runtime_id,
                conversation_id,
                title
            }
        )
    }
    pub fn delete_conversation(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<velune_application_api::ConversationDeletionReceipt, BindingError> {
        request!(
            self,
            "delete_conversation",
            DeleteConversation {
                runtime_id,
                conversation_id
            }
        )
    }
}

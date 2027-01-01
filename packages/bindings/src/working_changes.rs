use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn working_changes(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<WorkingChanges, BindingError> {
        request!(
            self,
            "working_changes",
            ReadWorkingChanges {
                runtime_id,
                conversation_id
            }
        )
    }

    pub fn working_branch(
        &self,
        runtime_id: String,
        conversation_id: String,
    ) -> Result<Option<String>, BindingError> {
        request!(
            self,
            "working_branch",
            ReadWorkingBranch {
                runtime_id,
                conversation_id
            }
        )
    }

    pub fn file_diff(
        &self,
        runtime_id: String,
        conversation_id: String,
        path: String,
    ) -> Result<FileDiff, BindingError> {
        let context = None;
        request!(
            self,
            "file_diff",
            ReadFileDiff {
                runtime_id,
                conversation_id,
                path,
                context
            }
        )
    }

    pub fn file_diff_context(
        &self,
        runtime_id: String,
        conversation_id: String,
        path: String,
        range: DiffContextRange,
    ) -> Result<FileDiff, BindingError> {
        let context = Some(range);
        request!(
            self,
            "file_diff_context",
            ReadFileDiff {
                runtime_id,
                conversation_id,
                path,
                context
            }
        )
    }
}

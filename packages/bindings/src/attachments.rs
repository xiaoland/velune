use super::*;

#[uniffi::export]
impl VeluneApplication {
    pub fn upload_attachment(
        &self,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<AttachmentReference, BindingError> {
        request!(self, "upload_attachment", UploadAttachment { name, bytes })
    }

    pub fn read_transcript_file(
        &self,
        runtime_id: String,
        conversation_id: String,
        message: HistoryPageMessageReference,
        source: velune_application_api::TranscriptFileSource,
        range: Option<AttachmentRange>,
    ) -> Result<velune_application_api::TranscriptFile, BindingError> {
        request!(
            self,
            "read_transcript_file",
            ReadTranscriptFile {
                runtime_id,
                conversation_id,
                message,
                source,
                range
            }
        )
    }

    pub fn open_transcript_file(
        &self,
        runtime_id: String,
        conversation_id: String,
        message: HistoryPageMessageReference,
        source: TranscriptFileSource,
        cache_directory: String,
    ) -> Result<String, BindingError> {
        self.materialize_transcript_file(
            runtime_id,
            conversation_id,
            message,
            source,
            std::path::Path::new(&cache_directory),
        )
        .map(|(path, _)| path)
    }

    pub fn complete_agent_files(
        &self,
        runtime_id: String,
        conversation_id: Option<String>,
        directory: Option<String>,
    ) -> Result<Vec<String>, BindingError> {
        request!(
            self,
            "complete_agent_files",
            CompleteAgentFiles {
                runtime_id,
                conversation_id,
                directory
            }
        )
    }

    pub fn read_attachment(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
        block_index: u32,
    ) -> Result<AttachmentContent, BindingError> {
        let message_stamp = None;
        let range = None;
        request!(
            self,
            "read_attachment",
            ReadAttachment {
                runtime_id,
                conversation_id,
                message_id,
                block_index,
                message_stamp,
                range
            }
        )
    }

    pub fn read_delivered_attachment(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
        block_index: u32,
        stamp: u64,
    ) -> Result<AttachmentContent, BindingError> {
        let message_stamp = Some(stamp);
        let range = None;
        request!(
            self,
            "read_delivered_attachment",
            ReadAttachment {
                runtime_id,
                conversation_id,
                message_id,
                block_index,
                message_stamp,
                range
            }
        )
    }

    pub fn read_delivered_attachment_range(
        &self,
        runtime_id: String,
        conversation_id: String,
        message_id: String,
        block_index: u32,
        stamp: u64,
        range: AttachmentRange,
    ) -> Result<AttachmentContent, BindingError> {
        let message_stamp = Some(stamp);
        let range = Some(range);
        request!(
            self,
            "read_delivered_attachment_range",
            ReadAttachment {
                runtime_id,
                conversation_id,
                message_id,
                block_index,
                message_stamp,
                range
            }
        )
    }
}

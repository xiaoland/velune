use super::*;
use command_groups::Files;

impl Application {
    pub(super) fn dispatch_files(
        &mut self,
        command: Files,
        view: &ClientViewId,
    ) -> Result<Response, Error> {
        Ok(match command {
            Files::UploadAttachment { name, bytes } => {
                Response::UploadAttachment(self.store_attachment(view, name, bytes)?)
            }
            Files::ReadTranscriptFile { .. }
            | Files::ReadAttachment { .. }
            | Files::CompleteAgentFiles { .. } => {
                return Err(Error::invalid("代理文件读取由工作区后台任务执行"));
            }
        })
    }
}

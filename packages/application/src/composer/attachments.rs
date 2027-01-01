use super::*;

impl ComposerInputs {
    pub(crate) fn upload(
        &mut self,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<ComposerAttachment, Error> {
        let attachment = self.write_attachment(name, bytes)?;
        let mut next = self.stored.as_ref().clone();
        next.attachments.push(attachment.clone());
        if let Err(error) = self.publish(next) {
            let _ = fs::remove_dir_all(self.attachments.join(&attachment.id));
            return Err(error);
        }
        Ok(attachment)
    }

    pub(crate) fn declare_oversized(
        &mut self,
        name: String,
        bytes: u64,
    ) -> Result<ComposerAttachment, Error> {
        validate_name(&name)?;
        let issue = composer_attachment_size_issue(bytes)
            .ok_or_else(|| Error::invalid("附件大小未超过限制，请上传内容"))?;
        let attachment = ComposerAttachment {
            id: identity(),
            name,
            bytes,
            delivery_issue: Some(issue),
        };
        let mut next = self.stored.as_ref().clone();
        next.attachments.push(attachment.clone());
        self.publish(next)?;
        Ok(attachment)
    }

    pub(super) fn write_attachment(
        &self,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<ComposerAttachment, Error> {
        validate_name(&name)?;
        if let Some(issue) = composer_attachment_size_issue(bytes.len() as u64) {
            return Err(Error::invalid_message(issue));
        }
        let attachment = ComposerAttachment {
            id: identity(),
            name,
            bytes: bytes.len() as u64,
            delivery_issue: None,
        };
        let directory = self.attachments.join(&attachment.id);
        fs::create_dir_all(&self.attachments)?;
        fs::create_dir(&directory)?;
        if let Err(error) = commit(&directory.join(&attachment.name), &bytes) {
            let _ = fs::remove_dir_all(directory);
            return Err(error);
        }
        Ok(attachment)
    }

    pub(crate) fn read_attachment(&self, id: &str) -> Result<ComposerAttachmentContent, Error> {
        let path = self.attachment_path(id)?;
        let attachment = self
            .stored
            .attachments
            .iter()
            .find(|attachment| attachment.id == id)
            .unwrap()
            .clone();
        Ok(ComposerAttachmentContent {
            attachment,
            bytes: fs::read(path)?,
        })
    }
    pub(crate) fn attachment_path(&self, id: &str) -> Result<PathBuf, Error> {
        let attachment = self
            .stored
            .attachments
            .iter()
            .find(|attachment| attachment.id == id)
            .ok_or_else(|| Error::invalid("composer attachment does not exist"))?;
        if let Some(issue) = &attachment.delivery_issue {
            return Err(Error::invalid_message(issue.clone()));
        }
        Ok(self.attachments.join(id).join(&attachment.name))
    }
}

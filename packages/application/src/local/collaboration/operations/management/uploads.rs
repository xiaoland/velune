use super::*;
use crate::conversation::ImageSource;

fn file_id_valid(id: &str) -> Result<()> {
    if id.trim().is_empty() || id.len() > 512 || id.chars().any(char::is_control) {
        return Err(invalid("无效的文件 ID"));
    }
    Ok(())
}

fn attachment_fact(device: &str, attachment: &ledger::Attachment) -> Value {
    json!({
        "attachment_ref": reference(device, Object::Attachment(attachment.id.clone())),
        "name": attachment.name, "media_type": attachment.media_type, "size": attachment.size,
    })
}

fn decode_bytes(bytes: &str) -> Result<Vec<u8>> {
    if bytes.len() > api::MAX_ATTACHMENT_BASE64 {
        return Err(invalid("单个附件最多 20 MiB"));
    }
    let bytes = STANDARD
        .decode(bytes)
        .map_err(|_| invalid("附件须为标准 base64"))?;
    if bytes.len() > api::MAX_ATTACHMENT_BYTES {
        return Err(invalid("单个附件最多 20 MiB"));
    }
    Ok(bytes)
}

impl CoreRuntime {
    fn mcp_attachment_directory(&self) -> PathBuf {
        self.options.home_directory.join("mcp-attachments")
    }

    fn mcp_attachment_target(
        &self,
        caller: &McpCaller,
        device: &str,
        conversation: Option<&str>,
    ) -> Result<Option<String>> {
        let Some(raw) = conversation else {
            caller.device_scope()?;
            return Ok(None);
        };
        let parsed = self.mcp_read_ref(caller, device, raw, Action::Send)?;
        let Object::Conversation(id) = target_on(device, &parsed.to_string())? else {
            return Err(invalid("附件目标需要 conversation_ref"));
        };
        caller.authorize(&id, Action::Send)?;
        Ok(Some(id))
    }

    pub(in super::super) fn mcp_attach(
        &mut self,
        caller: &McpCaller,
        device: &str,
        upload: api::Attach,
        file_id: Option<String>,
    ) -> Result {
        let conversation =
            self.mcp_attachment_target(caller, device, upload.conversation_ref.as_deref())?;
        if let Some(id) = &file_id {
            file_id_valid(id)?;
            if let Some(existing) =
                self.ledger()
                    .attachment_receipt(&caller.principal, conversation.as_deref(), id)?
            {
                return Ok(attachment_fact(device, &existing));
            }
        }
        if let Some(id) = &conversation
            && self.mcp_indexed_conversation(id)?.is_none()
        {
            return Err(missing());
        }
        let bytes = decode_bytes(&upload.bytes)?;
        let attachment = ledger::Attachment {
            id: ledger::identity()?,
            conversation,
            media_type: attachment_media_type(&upload.name).into(),
            name: upload.name,
            size: bytes.len() as u64,
        };
        let path = crate::commands::publish_attachment(
            &self.mcp_attachment_directory(),
            &attachment.id,
            &attachment.name,
            &bytes,
        )
        .map_err(failure)?;
        if let Err(error) =
            self.ledger()
                .store_attachment(&caller.principal, file_id.as_deref(), &attachment)
        {
            let _ = fs::remove_file(&path);
            if let Some(parent) = path.parent() {
                let _ = fs::remove_dir(parent);
            }
            return Err(error);
        }
        Ok(attachment_fact(device, &attachment))
    }

    pub(in super::super) fn mcp_attachment_receipt(
        &self,
        caller: &McpCaller,
        device: &str,
        request: api::AttachmentReceipt,
    ) -> Result {
        let conversation =
            self.mcp_attachment_target(caller, device, request.conversation_ref.as_deref())?;
        file_id_valid(&request.file_id)?;
        Ok(self
            .ledger()
            .attachment_receipt(&caller.principal, conversation.as_deref(), &request.file_id)?
            .map_or_else(
                || json!({"state": "missing"}),
                |entry| attachment_fact(device, &entry),
            ))
    }

    pub(in super::super) fn mcp_read_attachment(
        &self,
        caller: &McpCaller,
        device: &str,
        id: &str,
    ) -> Result {
        let attachment = self.authorized_attachment(caller, id, Action::Read)?;
        let path = self
            .mcp_attachment_directory()
            .join(&attachment.id)
            .join(&attachment.name);
        let bytes = crate::commands::read_content(path).map_err(failure)?;
        let mut fact = attachment_fact(device, &attachment);
        fact["bytes"] = json!(STANDARD.encode(bytes));
        Ok(fact)
    }

    fn authorized_attachment(
        &self,
        caller: &McpCaller,
        id: &str,
        action: Action,
    ) -> Result<ledger::Attachment> {
        let attachment = self
            .ledger()
            .attachment(&caller.principal, id)?
            .ok_or_else(|| Error::new(Code::NotFound, "当前调用方没有此附件"))?;
        if let Some(id) = &attachment.conversation {
            caller.authorize(id, action)?;
        } else {
            caller.device_scope()?;
        }
        Ok(attachment)
    }

    pub(in super::super) fn mcp_attachment_paths(
        &self,
        caller: &McpCaller,
        device: &str,
        conversation: Option<&str>,
        references: &[String],
    ) -> Result<Vec<String>> {
        references
            .iter()
            .map(|raw| {
                let Object::Attachment(id) = target_on(device, raw)? else {
                    return Err(invalid("需要 attachment_ref"));
                };
                let attachment = self.authorized_attachment(caller, &id, Action::Send)?;
                if attachment
                    .conversation
                    .as_deref()
                    .is_some_and(|owner| Some(owner) != conversation)
                {
                    return Err(unauthorized());
                }
                Ok(self
                    .mcp_attachment_directory()
                    .join(attachment.id)
                    .join(attachment.name)
                    .to_string_lossy()
                    .into_owned())
            })
            .collect()
    }

    pub(super) fn mcp_retained_attachments(&self, message: &Message) -> Result<Vec<String>> {
        let mut attachments = Vec::new();
        for (index, block) in message.blocks.iter().enumerate() {
            match block {
                MessageBlock::Text { text } => {
                    let (_, paths) = velune_conversation::attachment_list::split(text);
                    attachments.extend(paths.into_iter().map(std::borrow::Cow::into_owned));
                }
                MessageBlock::Image {
                    source: ImageSource::Path { path, .. },
                    ..
                } => attachments.push(path.clone()),
                MessageBlock::Image {
                    media_type,
                    source: ImageSource::Data { data },
                } => {
                    let extension = match media_type.as_deref() {
                        Some("image/jpeg") => "jpg",
                        Some("image/gif") => "gif",
                        Some("image/webp") => "webp",
                        Some("image/png") => "png",
                        _ => return Err(Error::new(Code::Unsupported, "无法保留原消息的图片格式")),
                    };
                    let bytes = decode_bytes(data)?;
                    let path = crate::commands::publish_attachment(
                        &self.mcp_attachment_directory(),
                        &ledger::identity()?,
                        &format!("original-{}.{}", index + 1, extension),
                        &bytes,
                    )
                    .map_err(failure)?;
                    attachments.push(path.to_string_lossy().into_owned());
                }
                _ => {}
            }
        }
        Ok(attachments)
    }
}

fn attachment_media_type(name: &str) -> &'static str {
    if let Some(image) = pi::ImageType::from_path(Path::new(name)) {
        return image.media_type();
    }
    match Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("csv") => "text/csv",
        Some("txt") => "text/plain",
        Some("md") => "text/markdown",
        _ => "application/octet-stream",
    }
}

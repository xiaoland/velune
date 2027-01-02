mod links;

use super::*;
use crate::local::agent_files::{MAX_AGENT_FILE_BYTES, NativeAgentFiles};
use base64::Engine;
use links::resolve_file_link;
use std::io::Read;
use velune_agent_runtime::probe::ProbeBudget;
use velune_application_api::{
    AttachmentRange, MAX_ATTACHMENT_RANGE_BYTES, TurnAttachment, composer_attachment_size_issue,
};
use velune_application_api::{HistoryPageMessageReference, TranscriptFile, TranscriptFileSource};

const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;

impl Application {
    pub(super) fn store_attachment(
        &mut self,
        view: &ClientViewId,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<AttachmentReference, Error> {
        let (reference, path) = publish_upload(&self.attachment_directory, name, bytes)?;
        self.install_upload(view.clone(), &reference, path);
        Ok(reference)
    }

    pub(crate) fn install_upload(
        &mut self,
        view: ClientViewId,
        reference: &AttachmentReference,
        path: PathBuf,
    ) {
        self.uploaded_attachments
            .insert(reference.reference.clone(), (view, path));
    }

    pub(crate) fn resolve_input_attachments(
        &self,
        command: &mut Command,
        view: &ClientViewId,
        remote: bool,
    ) -> Result<(), Failure> {
        let Some(turn) = command.composed_turn_mut() else {
            return Ok(());
        };
        for entry in &mut turn.attachments {
            let invalid = || Failure::invalid("远程附件必须使用当前视图上传取得的内容引用");
            let path = match TurnAttachment::parse(entry) {
                TurnAttachment::Composer { id } => {
                    self.composer.attachment_path(id).map_err(Failure::from)?
                }
                TurnAttachment::Uploaded { reference } => self
                    .uploaded_attachments
                    .get(reference)
                    .filter(|(owner, _)| owner == view)
                    .map(|(_, path)| path.clone())
                    .ok_or_else(invalid)?,
                TurnAttachment::LocalPath(_) if remote => return Err(invalid()),
                TurnAttachment::LocalPath(_) => continue,
            };
            *entry = path.to_string_lossy().into_owned();
        }
        Ok(())
    }

    fn delivered_message(
        &mut self,
        runtime: &str,
        conversation: &str,
        id: &str,
        stamp: Option<u64>,
    ) -> Result<DeliveredMessage, Error> {
        self.runtime.serve(Focus::None, Login::Allows, |core| {
            let current = core
                .message_payloads(runtime, conversation, &[id.to_owned()])
                .into_iter()
                .find(|message| stamp.is_none_or(|stamp| message.stamp == stamp));
            if let Some(message) = current {
                return Ok(message);
            }
            stamp
                .and_then(|stamp| {
                    core.history_page_payloads(
                        runtime,
                        conversation,
                        &[HistoryPageMessageReference {
                            id: id.to_owned(),
                            stamp,
                        }],
                    )
                    .into_iter()
                    .next()
                })
                .ok_or_else(|| Error::invalid("未找到该版本的会话消息"))
        })
    }

    pub(crate) fn prepare_transcript_read(
        &mut self,
        command: Command,
        remote: bool,
    ) -> Result<TranscriptRead, Error> {
        let (runtime, conversation, id, stamp, source, range, legacy) = match command {
            Command::ReadAttachment {
                runtime_id,
                conversation_id,
                message_id,
                message_stamp,
                block_index,
                range,
            } => (
                runtime_id,
                conversation_id,
                message_id,
                message_stamp,
                TranscriptFileSource::Attachment { block_index },
                range,
                true,
            ),
            Command::ReadTranscriptFile {
                runtime_id,
                conversation_id,
                message,
                source,
                range,
            } => (
                runtime_id,
                conversation_id,
                message.id,
                Some(message.stamp),
                source,
                range,
                false,
            ),
            _ => unreachable!("transcript read route"),
        };
        let runtime = self
            .runtime
            .conversation_operation_runtime_id(&runtime, &conversation)?;
        let message = self.delivered_message(&runtime, &conversation, &id, stamp)?;
        let link;
        let (media_type, source) = match &source {
            TranscriptFileSource::Attachment { block_index } => {
                attachment_source(message.blocks.get(*block_index as usize))?
            }
            TranscriptFileSource::Link { href } => {
                link = links::message_link(&message, href, remote)?;
                (None, Source::Link(&link))
            }
        };
        let source = match source {
            Source::Path(path) | Source::Link(path) => {
                let (files, cwd) = self.runtime.serve(Focus::None, Login::Allows, |core| {
                    core.message_file_location(&runtime, &conversation, &message.id, message.stamp)
                })?;
                ReadSource::File {
                    files: Box::new(files.native()?.clone()),
                    cwd,
                    path: path.to_owned(),
                    link: matches!(source, Source::Link(_)),
                }
            }
            Source::Inline(text) => ReadSource::Inline(text.to_owned()),
        };
        Ok(TranscriptRead {
            source,
            media_type,
            range,
            legacy,
            remote,
            attachment_directory: self.attachment_directory.clone(),
        })
    }

    pub(crate) fn remote_response(&mut self, mut response: Response) -> Result<Response, Failure> {
        let snapshots = match &mut response {
            Response::CreateConversation(result)
            | Response::OpenConversation(result)
            | Response::ReadConversation(result)
            | Response::ReadSnapshot(result)
            | Response::SendTurn(result)
            | Response::EditSendQueue(result)
            | Response::SteerTurn(result)
            | Response::ResumeTurn(result)
            | Response::CompactConversation(result)
            | Response::EditMessage(result)
            | Response::ForkConversation(result)
            | Response::Cancel(result)
            | Response::StopSubAgents(result)
            | Response::TakeoverConversation(result)
            | Response::SetConversationHandoff(result)
            | Response::OpenSideChat(result)
            | Response::SendSideChat(result)
            | Response::ReplyRuntimeInteraction(result) => result.snapshot.as_mut(),
            Response::ReadSnapshotUpdate(SnapshotUpdate::Changed { snapshot }) => Some(snapshot),
            Response::ReadConversationHistoryPage(Some(page)) => Some(&mut page.snapshot),
            _ => None,
        };
        if let Some(snapshot) = snapshots {
            snapshot.can_read_working_changes =
                self.runtime.serve(Focus::None, Login::Allows, |core| {
                    Ok(core
                        .working_directory(
                            &snapshot.conversation.runtime_id,
                            &snapshot.conversation.id,
                        )
                        .is_ok())
                })?;
        }
        Ok(response)
    }
}
pub(crate) struct TranscriptRead {
    source: ReadSource,
    media_type: Option<String>,
    range: Option<AttachmentRange>,
    remote: bool,
    legacy: bool,
    attachment_directory: std::path::PathBuf,
}

enum ReadSource {
    File {
        files: Box<NativeAgentFiles>,
        cwd: Option<String>,
        path: String,
        link: bool,
    },
    Inline(String),
}

impl TranscriptRead {
    pub(crate) fn run(self, budget: &ProbeBudget) -> Result<Response, Error> {
        let legacy = self.legacy;
        match self.read(budget)? {
            TranscriptFile::Content { content, .. } if legacy => {
                Ok(Response::ReadAttachment(content))
            }
            file => Ok(Response::ReadTranscriptFile(file)),
        }
    }

    fn read(self, budget: &ProbeBudget) -> Result<TranscriptFile, Error> {
        let Self {
            source,
            media_type,
            range,
            remote,
            legacy,
            attachment_directory,
        } = self;
        let remote = remote || legacy;
        let (name, bytes, total_bytes) = match source {
            ReadSource::File {
                files,
                cwd,
                path,
                link,
            } => {
                let path = if link {
                    resolve_file_link(&files, cwd.as_deref(), &path, budget)?
                } else {
                    files.path_with_budget(&path, cwd.as_deref(), budget)?
                };
                if !remote && files.is_host() && range.is_none() {
                    if !files.exists(&path, budget)? {
                        return Err(Error::invalid("此文件已不可用"));
                    }
                    return Ok(TranscriptFile::Path {
                        path: path.to_string_lossy().into_owned(),
                    });
                }
                let (offset, length) = match range {
                    None => (0, MAX_AGENT_FILE_BYTES),
                    Some(range) if (1..=MAX_ATTACHMENT_RANGE_BYTES).contains(&range.length) => {
                        (range.offset, u64::from(range.length))
                    }
                    Some(_) => return Err(Error::invalid("附件读取范围无效")),
                };
                let (bytes, total) = files.read(&path, offset, length, budget)?;
                (files.file_name(&path), bytes, range.map(|_| total))
            }
            ReadSource::Inline(text) => {
                let mut bytes = base64::engine::general_purpose::STANDARD
                    .decode(&text)
                    .map_err(|_| Error::invalid("图片内容编码无效"))?;
                let total = bytes.len() as u64;
                if total > MAX_AGENT_FILE_BYTES {
                    return Err(Error::invalid("附件超过 20 MiB 内容传递上限"));
                }
                if let Some(range) = range {
                    let (start, end) = range_bounds(range, total)?;
                    bytes.truncate(end as usize);
                    bytes.drain(..start as usize);
                }
                let extension = match media_type.as_deref() {
                    Some("image/jpeg") => "jpg",
                    Some("image/gif") => "gif",
                    Some("image/webp") => "webp",
                    _ => "png",
                };
                (format!("图片.{extension}"), bytes, range.map(|_| total))
            }
        };
        if !remote && range.is_none() {
            let path = publish_attachment(&attachment_directory, &new_record_key(), &name, &bytes)?;
            return Ok(TranscriptFile::Path {
                path: path.to_string_lossy().into_owned(),
            });
        }
        Ok(TranscriptFile::Content {
            name,
            content: AttachmentContent {
                media_type,
                bytes,
                total_bytes,
            },
        })
    }
}

pub(crate) fn publish_upload(
    directory: &std::path::Path,
    name: String,
    bytes: Vec<u8>,
) -> Result<(AttachmentReference, PathBuf), Error> {
    let id = new_record_key();
    let path = publish_attachment(directory, &id, &name, &bytes)?;
    Ok((
        AttachmentReference {
            reference: TurnAttachment::upload_reference(&id),
            name,
            bytes: bytes.len() as u64,
        },
        path,
    ))
}

pub(crate) fn publish_attachment(
    directory: &std::path::Path,
    id: &str,
    name: &str,
    bytes: &[u8],
) -> Result<PathBuf, Error> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 240
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
        || (cfg!(windows) && name.contains([':', '<', '>', '"', '|', '?', '*']))
    {
        return Err(Error::invalid("附件名称无效"));
    }
    if let Some(issue) = composer_attachment_size_issue(bytes.len() as u64) {
        return Err(Error::invalid_message(issue));
    }
    let root = directory.join(id);
    std::fs::create_dir_all(&root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))?;
    }
    let path = root.join(name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let pending = root.join(".upload");
    let publish = (|| -> Result<(), std::io::Error> {
        let mut file = options.open(&pending)?;
        std::io::Write::write_all(&mut file, bytes)?;
        file.sync_all()?;
        std::fs::rename(&pending, &path)
    })();
    if let Err(error) = publish {
        let _ = std::fs::remove_file(&pending);
        let _ = std::fs::remove_dir(&root);
        return Err(error.into());
    }

    Ok(path)
}

enum Source<'a> {
    Path(&'a str),
    Link(&'a str),
    Inline(&'a str),
}

fn attachment_source(
    block: Option<&DeliveredBlock>,
) -> Result<(Option<String>, Source<'_>), Error> {
    Ok(match block {
        Some(DeliveredBlock::Image {
            media_type,
            source: DeliveredImageSource::Path { path },
        }) => (media_type.clone(), Source::Path(path)),
        Some(DeliveredBlock::Image {
            media_type,
            source:
                DeliveredImageSource::Data {
                    data: MessagePayload::Inline { text },
                },
        }) => (media_type.clone(), Source::Inline(text)),
        Some(DeliveredBlock::File { path, .. }) => (None, Source::Path(path)),
        _ => return Err(Error::invalid("此消息块不包含可读取的附件")),
    })
}

fn range_bounds(range: AttachmentRange, total: u64) -> Result<(u64, u64), Error> {
    if total > MAX_ATTACHMENT_BYTES as u64 {
        return Err(Error::invalid("附件超过 20 MiB 内容传递上限"));
    }
    if range.length == 0 || range.length > MAX_ATTACHMENT_RANGE_BYTES || range.offset > total {
        return Err(Error::invalid("附件读取范围无效"));
    }
    Ok((
        range.offset,
        total.min(range.offset + u64::from(range.length)),
    ))
}

pub(crate) fn read_content(path: impl AsRef<std::path::Path>) -> Result<Vec<u8>, Error> {
    read_attachment(std::fs::File::open(path)?)
}

fn read_attachment(file: std::fs::File) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    file.take((MAX_ATTACHMENT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ATTACHMENT_BYTES {
        return Err(Error::invalid("附件超过 20 MiB 内容传递上限"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod range_tests {
    use super::*;

    fn range(offset: u64, length: u32) -> AttachmentRange {
        AttachmentRange { offset, length }
    }

    #[test]
    fn ranges_clip_at_the_end_and_reject_what_a_whole_read_would() {
        assert_eq!(range_bounds(range(0, 4), 10).unwrap(), (0, 4));
        assert_eq!(range_bounds(range(8, 4), 10).unwrap(), (8, 10));
        assert_eq!(range_bounds(range(10, 4), 10).unwrap(), (10, 10));
        assert!(range_bounds(range(11, 4), 10).is_err());
        assert!(range_bounds(range(0, 0), 10).is_err());
        assert!(range_bounds(range(0, MAX_ATTACHMENT_RANGE_BYTES + 1), 10).is_err());
        assert!(range_bounds(range(0, 4), MAX_ATTACHMENT_BYTES as u64 + 1).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_test_support::TempRoot;

    #[test]
    fn remote_turns_accept_only_the_uploading_views_reference() {
        let home = TempRoot::new("turn-attachment");
        let mut app = Application::open(Options {
            home_directory: home.dir("state"),
            resources_directory: home.dir("resources"),
        })
        .unwrap();
        let owner = ClientViewId("owner".into());
        let other = ClientViewId("other".into());
        let upload = app
            .store_attachment(&owner, "file.txt".into(), b"attachment".to_vec())
            .unwrap();
        let resolve = |view, remote, entry| {
            let mut command = Command::SendCurrentTurn {
                source_runtime_id: "runtime".into(),
                conversation_id: "conversation".into(),
                turn: ComposedTurn {
                    ignore_daily_limit: false,
                    text: String::new(),
                    effort: None,
                    permission_mode: None,
                    attachments: vec![entry],
                },
            };
            app.resolve_input_attachments(&mut command, view, remote)?;
            Ok::<_, Failure>(
                command
                    .composed_turn_mut()
                    .unwrap()
                    .attachments
                    .pop()
                    .unwrap(),
            )
        };
        assert!(resolve(&other, true, upload.reference.clone()).is_err());
        assert!(resolve(&other, false, upload.reference.clone()).is_err());
        let path = resolve(&owner, true, upload.reference).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"attachment");
        assert!(resolve(&owner, true, path.clone()).is_err());
        assert_eq!(resolve(&owner, false, path.clone()).unwrap(), path);
    }
}

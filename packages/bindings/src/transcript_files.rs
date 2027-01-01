use crate::*;
use std::{
    fs,
    io::Write,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

impl VeluneApplication {
    pub(crate) fn materialize_transcript_file(
        &self,
        runtime_id: String,
        conversation_id: String,
        message: HistoryPageMessageReference,
        source: TranscriptFileSource,
        cache_directory: &Path,
    ) -> Result<(String, Option<Vec<u8>>), BindingError> {
        let remote = self
            .lock()?
            .as_ref()
            .ok_or_else(BindingError::closed)?
            .is_remote();
        let read = |offset| {
            self.read_transcript_file(
                runtime_id.clone(),
                conversation_id.clone(),
                message.clone(),
                source.clone(),
                remote.then_some(AttachmentRange {
                    offset,
                    length: MAX_ATTACHMENT_RANGE_BYTES,
                }),
            )
        };
        match read(0)? {
            // A host path has meaning only inside a local application.
            TranscriptFile::Path { .. } if remote => Err(invalid_reply()),
            TranscriptFile::Path { path } => Ok((path, None)),
            TranscriptFile::Content { name, mut content } => {
                let total = content.total_bytes.unwrap_or(content.bytes.len() as u64);
                if total > 20 * 1024 * 1024 {
                    return Err(invalid_reply());
                }
                while (content.bytes.len() as u64) < total {
                    let TranscriptFile::Content {
                        name: next_name,
                        content: next,
                    } = read(content.bytes.len() as u64)?
                    else {
                        return Err(invalid_reply());
                    };
                    if next_name != name
                        || next.total_bytes != Some(total)
                        || next.bytes.is_empty()
                        || content.bytes.len() as u64 + next.bytes.len() as u64 > total
                    {
                        return Err(invalid_reply());
                    }
                    content.bytes.extend(next.bytes);
                }
                if content.bytes.len() as u64 != total {
                    return Err(invalid_reply());
                }
                let path = publish(cache_directory, &name, &content.bytes)?;
                Ok((path, Some(content.bytes)))
            }
        }
    }
}

fn invalid_reply() -> BindingError {
    BindingError::contract("文件内容在读取期间发生变化，无法打开")
}

fn publish(cache: &Path, name: &str, bytes: &[u8]) -> Result<String, BindingError> {
    fn io_error(error: std::io::Error) -> BindingError {
        BindingError::new(
            FailureClass::Io,
            "io_failed",
            format!("无法缓存文件：{error}"),
        )
    }
    let name: String = name
        .chars()
        .map(|char| {
            if char.is_control() || "/\\:<>|*?\"".contains(char) {
                '_'
            } else {
                char
            }
        })
        .collect();
    let name = if name.is_empty() || matches!(name.as_str(), "." | "..") {
        "附件"
    } else {
        &name
    };
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(cache).map_err(io_error)?;
    let now = std::time::SystemTime::now();
    for entry in fs::read_dir(cache).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with("opened-")
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age > Duration::from_secs(7 * 24 * 60 * 60))
        {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let key = NEXT.fetch_add(1, Ordering::Relaxed);
    let time = now
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let directory = cache.join(format!("opened-{}-{time:x}-{key:x}", std::process::id()));
    builder
        .recursive(false)
        .create(&directory)
        .map_err(io_error)?;
    let path = directory.join(name);
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if let Err(error) = options
        .open(&path)
        .and_then(|mut file| file.write_all(bytes))
    {
        let _ = fs::remove_dir_all(directory);
        return Err(io_error(error));
    }
    Ok(path.to_string_lossy().into_owned())
}

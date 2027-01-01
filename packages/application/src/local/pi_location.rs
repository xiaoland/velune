use super::*;

pub(super) struct PiLocation {
    path: PathBuf,
    sdk_id: Option<String>,
    listing: Option<history::PiListing>,
}

impl PiLocation {
    pub(super) fn resolve_reference(
        config: &PiConfig,
        runtime_id: &str,
        reference: &str,
    ) -> Result<Self, RuntimeError> {
        let native_id = reference
            .strip_prefix(&format!("{runtime_id}:"))
            .ok_or_else(|| RuntimeError::invalid_conversation_id(reference, runtime_id))?;
        Self::resolve(config, runtime_id, native_id)
    }

    pub(super) fn resolve(
        config: &PiConfig,
        runtime_id: &str,
        native_id: &str,
    ) -> Result<Self, RuntimeError> {
        let Some(sdk_id) = history::pi_session_id(native_id) else {
            let path = PathBuf::from(native_id);
            config.execution.validate_path(&path).map_err(|_| {
                RuntimeError::invalid_conversation_id(
                    &format!("{runtime_id}:{native_id}"),
                    runtime_id,
                )
            })?;
            return Ok(Self {
                path,
                sdk_id: None,
                listing: None,
            });
        };
        Self::find_by_sdk_id(config, runtime_id, sdk_id)?
            .ok_or_else(|| RuntimeError::not_found("Pi 会话", &format!("{runtime_id}:{native_id}")))
    }

    pub(super) fn find_by_sdk_id(
        config: &PiConfig,
        runtime_id: &str,
        sdk_id: &str,
    ) -> Result<Option<Self>, RuntimeError> {
        let listing = history::list_pi(config, &[])
            .map_err(|error| RuntimeError::context("读取 Pi 会话来源目录", error))?;
        let paths = listing
            .files
            .iter()
            .filter(|file| file.session_id.as_deref() == Some(sdk_id))
            .map(|file| file.path.as_str())
            .collect::<BTreeSet<_>>();
        let path = match paths.len() {
            0 => return Ok(None),
            1 => PathBuf::from(paths.first().expect("the unique path")),
            _ => {
                let reference = history::pi_reference(runtime_id, Some(sdk_id), "");
                let candidates = paths
                    .into_iter()
                    .map(|path| format!("{runtime_id}:{path}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let failure = crate::Failure::new(
                    crate::FailureClass::Stale,
                    format!(
                        "Pi 会话 {reference} 在同一来源有多个文件。可在 Velune 的 OpenConversation 中填写来源 {runtime_id}，用以下任一完整引用打开指定文件。也可在原生 Pi 中用 --session 指定相应的绝对路径：\n{candidates}"
                    ),
                ).with_code("pi_session_ambiguous");
                return Err(RuntimeError::from(failure));
            }
        };
        config
            .execution
            .validate_path(&path)
            .map_err(|error| RuntimeError::context("Pi 返回无效的会话路径", error))?;
        Ok(Some(Self {
            path,
            sdk_id: Some(sdk_id.into()),
            listing: Some(listing),
        }))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn check_sdk_id(&self, actual: Option<&str>) -> Result<(), RuntimeError> {
        if self.sdk_id.as_deref().is_some_and(|id| Some(id) != actual) {
            return Err(browsing::history_read_changed());
        }
        Ok(())
    }

    pub(super) fn references(&self, runtime_id: &str) -> BTreeMap<String, String> {
        self.listing
            .as_ref()
            .map(|listing| listing.references(runtime_id))
            .unwrap_or_default()
    }
}

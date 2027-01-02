use super::*;

impl NativeSession {
    pub(super) fn launch_version(
        config: &NativeConfig,
        observed: Option<String>,
    ) -> Result<String> {
        if let Some(version) = observed {
            let adapter = crate::version::variant(config.kind.runtime_kind());
            if adapter.versions.contains(&version) {
                return Ok(version);
            }
            return Err(Error::new("已确认的运行时版本与当前运行时类型不兼容"));
        }
        // The `--version` process is a launch of its own. The answer holds until the
        // executable changes, which a new modification time or an expiry shows.
        static KNOWN: std::sync::Mutex<
            Option<std::collections::HashMap<String, (std::time::Instant, String)>>,
        > = std::sync::Mutex::new(None);
        const KNOWN_FOR: std::time::Duration = std::time::Duration::from_secs(600);
        let modified = config
            .execution
            .is_local()
            .then(|| {
                std::fs::metadata(&config.binary)
                    .and_then(|meta| meta.modified())
                    .ok()
            })
            .flatten();
        let key = format!(
            "{:?}",
            (
                config.kind.runtime_kind(),
                &config.binary,
                &config.node_binary,
                &config.execution,
                &config.os_home,
                &config.environment_settings,
                modified,
            )
        );
        if let Some((at, version)) = KNOWN
            .lock()
            .expect("version memo")
            .get_or_insert_default()
            .get(&key)
            && at.elapsed() < KNOWN_FOR
        {
            return Ok(version.clone());
        }
        let version = crate::version::check_version_at(
            config.kind.runtime_kind(),
            &config.binary,
            config.node_binary.as_deref(),
            &config.execution,
            config.os_home.as_deref(),
            &config.environment_settings,
        )?;
        KNOWN
            .lock()
            .expect("version memo")
            .get_or_insert_default()
            .insert(key, (std::time::Instant::now(), version.clone()));
        Ok(version)
    }
}

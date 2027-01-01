use super::*;

impl CoreRuntime {
    pub(super) fn xurl_invocation(&self, runtime: &RuntimeInstance) -> Option<Value> {
        use super::super::agent_uri::UriFamily;
        let family = UriFamily::of(runtime.type_id)?;
        let (target, home) = self.runtime_location(runtime).ok()?;
        if !target.is_local()
            || (family == UriFamily::Pi
                && runtime
                    .settings
                    .get("sessionDir")
                    .is_some_and(|path| !path.is_empty()))
        {
            return None;
        }
        let binary = self
            .options
            .resources_directory
            .join("xurl/bin")
            .join(if cfg!(windows) { "xurl.exe" } else { "xurl" });
        if !binary.is_file() {
            return None;
        }
        let directory = self
            .native_agent_directory(runtime, &target, home.as_deref())
            .ok()??;
        let home = home.or_else(std::env::home_dir)?;
        let (root_key, binary_key) = match family {
            UriFamily::Codex => ("CODEX_HOME", "XURL_CODEX_BIN"),
            UriFamily::Claude => ("CLAUDE_CONFIG_DIR", "XURL_CLAUDE_BIN"),
            UriFamily::Pi => ("PI_CODING_AGENT_DIR", "XURL_PI_BIN"),
        };
        let resolved = self.checked_runtime(runtime).ok()?;
        let mut environment = BTreeMap::from([
            ("HOME", home.to_string_lossy().into_owned()),
            (root_key, directory.to_string_lossy().into_owned()),
            (binary_key, resolved.settings.get("binary")?.clone()),
        ]);
        if let Some(node) = resolved.settings.get("nodeBinary") {
            let directory = Path::new(node).parent()?;
            let inherited = std::env::var_os("PATH").unwrap_or_default();
            let paths =
                std::iter::once(directory.to_path_buf()).chain(std::env::split_paths(&inherited));
            environment.insert(
                "PATH",
                std::env::join_paths(paths)
                    .ok()?
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        Some(
            json!({"executable":binary,"environment":environment,"provider":family.name(),
            "write_mode":"independent_native_cli","instructions":"调用 xurl_instructions；Velune 管理会话优先用 velune_submit 继续"}),
        )
    }
}

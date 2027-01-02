use super::*;

impl ExecutionTarget {
    pub fn create_dir_all_with_budget(&self, path: &Path, budget: &ProbeBudget) -> Result<()> {
        self.validate_path(path)?;
        if self.is_local() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(path)?;
        } else {
            self.remote_request_with_budget(&json!({"operation":"mkdir", "path":path}), budget)?;
        }
        Ok(())
    }

    pub fn remove_dir_all(&self, path: &Path) -> Result<()> {
        self.validate_path(path)?;
        if self.is_local() {
            match fs::remove_dir_all(path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            }
        } else {
            self.remote_request(&json!({"operation":"remove_directory", "path":path}))
                .map(|_| ())
        }
    }

    pub(crate) fn claude_code_mode(&self, home: &Path) -> Result<bool> {
        let path = self.join_path(home, Path::new("settings.json"));
        self.validate_path(&path)?;
        if !self.is_local() {
            let reply =
                self.remote_request(&json!({"operation":"claude_code_mode","path":path}))?;
            return serde_json::from_slice(&reply)
                .map_err(|_| Error::new("无法确认 Claude Code 的 Code Mode 设置".into()));
        }
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        let settings: serde_json::Value =
            serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
                .map_err(|_| Error::new("无法解析 Claude Code 的 settings.json".into()))?;
        Ok(settings["env"]["CLAUDE_CODE_EXPERIMENTAL_CODE_MODE"] == "1")
    }

    pub fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        self.read_file_up_to(path, None)
    }

    pub(crate) fn read_file_up_to(&self, path: &Path, limit: Option<u64>) -> Result<Vec<u8>> {
        self.validate_path(path)?;
        if self.is_local() {
            let Some(limit) = limit else {
                return fs::read(path).map_err(Into::into);
            };
            let mut bytes = Vec::new();
            fs::File::open(path)?.take(limit).read_to_end(&mut bytes)?;
            Ok(bytes)
        } else {
            self.remote_request(&json!({"operation":"read", "path":path, "limit":limit}))
        }
    }

    pub fn file_home(&self, budget: &ProbeBudget) -> Result<PathBuf> {
        let home = if self.is_local() {
            std::env::home_dir().ok_or_else(|| Error::new("本机主目录不可用".into()))?
        } else {
            let reply =
                self.remote_request_with_budget(&json!({"operation": "file_home"}), budget)?;
            serde_json::from_slice::<String>(&reply)
                .map(PathBuf::from)
                .map_err(|error| Error::new(error.to_string()))?
        };
        self.validate_path(&home)?;
        Ok(home)
    }

    pub fn read_file_slice(
        &self,
        path: &Path,
        limit: u64,
        offset: u64,
        length: u64,
        budget: &ProbeBudget,
    ) -> Result<(Vec<u8>, u64)> {
        self.validate_path(path)?;
        if offset > limit || length > limit || limit > 20 * 1024 * 1024 {
            return Err(Error::new("文件读取范围无效".into()));
        }
        if self.is_local() {
            let mut options = OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NONBLOCK);
            }
            let mut file = options.open(path).map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
                    Error::Execution {
                        code: "not_found",
                        detail: "此文件已不可用".into(),
                    }
                }
                _ => Error::from(error),
            })?;
            let info = file.metadata()?;
            let total = info.len();
            if !info.is_file() || !(offset..=limit).contains(&total) {
                return Err(Error::new("文件不可读取或超过内容传递上限".into()));
            }
            let length = length.min(total - offset);
            file.seek(SeekFrom::Start(offset))?;
            let mut bytes = Vec::with_capacity(length as usize);
            file.take(length).read_to_end(&mut bytes)?;
            if bytes.len() as u64 != length {
                return Err(Error::new("文件在读取期间发生变化".into()));
            }
            return Ok((bytes, total));
        }
        let mut reply = self.remote_request_with_budget(
            &json!({
                "operation":"read_file_slice", "path":path, "limit":limit,
                "offset":offset, "length":length,
            }),
            budget,
        )?;
        let total = reply
            .first_chunk::<8>()
            .copied()
            .map(u64::from_be_bytes)
            .ok_or_else(|| Error::new("运行环境返回的文件大小无效".into()))?;
        if !(offset..=limit).contains(&total)
            || reply.len() as u64 != 8 + length.min(total - offset)
        {
            return Err(Error::new("运行环境返回的文件长度无效".into()));
        }
        Ok((reply.split_off(8), total))
    }

    pub fn list_agent_files(&self, directory: &Path, budget: &ProbeBudget) -> Result<Vec<String>> {
        self.validate_path(directory)?;
        const SKIP: &[&str] = &[
            "node_modules",
            "target",
            "build",
            "dist",
            "DerivedData",
            "Pods",
            "vendor",
            "bin",
            "obj",
        ];
        const COUNT: usize = 20_000;
        const BYTES: usize = 2 * 1024 * 1024;
        if !self.is_local() {
            let reply = self.remote_request_with_budget(
                &json!({
                    "operation":"list_agent_files", "path":directory, "skip":SKIP,
                    "count":COUNT, "bytes":BYTES,
                }),
                budget,
            )?;
            return serde_json::from_slice(&reply).map_err(|error| Error::new(error.to_string()));
        }
        let mut queue = vec![directory.to_owned()];
        let mut paths = Vec::new();
        let mut bytes = 0;
        while let Some(folder) = queue.pop() {
            for entry in fs::read_dir(folder)? {
                if budget.finished() {
                    return Ok(paths);
                }
                let entry = entry?;
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with('.') {
                    continue;
                }
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    if !SKIP.contains(&name.as_ref()) {
                        queue.push(entry.path());
                    }
                } else if kind.is_file() {
                    let path = entry.path();
                    let relative = path.strip_prefix(directory).expect("descendant");
                    let name = relative
                        .components()
                        .map(|part| part.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    bytes += name.len();
                    if paths.len() >= COUNT || bytes > BYTES {
                        paths.sort_unstable();
                        return Ok(paths);
                    }
                    paths.push(name);
                }
            }
        }
        paths.sort_unstable();
        Ok(paths)
    }

    pub fn prune_file_batches(
        &self,
        directory: &Path,
        age: std::time::Duration,
        budget: &ProbeBudget,
    ) -> Result<()> {
        self.validate_path(directory)?;
        self.remote_request_with_budget(
            &json!({
                "operation":"prune_file_batches", "path":directory, "age":age.as_secs()
            }),
            budget,
        )
        .map(|_| ())
    }

    pub(crate) fn claude_other_owner(
        &self,
        agent_dir: &Path,
        native_id: &str,
        own_pid: u32,
    ) -> Result<bool> {
        if self.is_local() {
            let store = crate::activity::SessionStore {
                format: crate::activity::SessionFormat::ClaudeCode,
                agent_dir: agent_dir.to_owned(),
                sessions: agent_dir.join("projects"),
            };
            return Ok(store.claude_other_owner(native_id, own_pid));
        }
        let reply = self.remote_request(&json!({"operation":"claude_other_owner","path":agent_dir,"session_id":native_id,"pid":own_pid}))?;
        serde_json::from_slice(&reply).map_err(|error| Error::new(error.to_string()))
    }

    pub(crate) fn remote_file_revision(&self, path: &Path) -> Result<Option<String>> {
        self.validate_path(path)?;
        let reply = self.remote_request(&json!({"operation":"file_revision", "path":path}))?;
        serde_json::from_slice(&reply).map_err(|error| Error::new(error.to_string()))
    }

    pub(crate) fn read_jsonl_tail(&self, path: &Path, limit: u64) -> Result<Vec<u8>> {
        self.validate_path(path)?;
        if !self.is_local() {
            return self.remote_request(
                &json!({"operation":"read_jsonl_tail", "path":path, "limit":limit}),
            );
        }
        let mut file = fs::File::open(path)?;
        let offset = file.metadata()?.len().saturating_sub(limit);
        let boundary = u64::from(offset != 0);
        file.seek(SeekFrom::Start(offset - boundary))?;
        let mut bytes = Vec::new();
        file.take(limit + boundary).read_to_end(&mut bytes)?;
        if offset != 0 {
            let first_line = bytes
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(bytes.len(), |end| end + 1);
            bytes.drain(..first_line);
        }
        Ok(bytes)
    }

    pub fn write_file_atomic(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        self.write_file_atomic_with_budget(path, bytes, &helper_budget())
    }

    pub fn write_file_atomic_with_budget(
        &self,
        path: &Path,
        bytes: &[u8],
        budget: &ProbeBudget,
    ) -> Result<()> {
        self.validate_path(path)?;
        if self.is_local() {
            write_local(path, bytes)
        } else {
            self.remote_request_with_budget(
                &json!({"operation":"write", "files":[{"path":path,"content":hex(bytes)}]}),
                budget,
            )
            .map(|_| ())
        }
    }

    pub fn is_directory(&self, path: &Path) -> Result<bool> {
        self.is_directory_with_budget(path, &helper_budget())
    }

    pub fn is_directory_with_budget(&self, path: &Path, budget: &ProbeBudget) -> Result<bool> {
        self.path_query(path, "is_directory", budget)
    }

    pub fn path_exists(&self, path: &Path) -> Result<bool> {
        self.path_exists_with_budget(path, &helper_budget())
    }

    pub fn path_exists_with_budget(&self, path: &Path, budget: &ProbeBudget) -> Result<bool> {
        self.path_query(path, "exists", budget)
    }

    fn path_query(&self, path: &Path, operation: &str, budget: &ProbeBudget) -> Result<bool> {
        self.validate_path(path)?;
        if self.is_local() {
            match fs::metadata(path) {
                Ok(metadata) => Ok(operation == "exists" || metadata.is_dir()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error.into()),
            }
        } else {
            serde_json::from_slice(
                &self.remote_request_with_budget(
                    &json!({"operation":operation,"path":path}),
                    budget,
                )?,
            )
            .map_err(|_| Error::new("远程路径检查返回无效结果".into()))
        }
    }
}

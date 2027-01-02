use super::*;
use crate::{RuntimeAuthenticationProgress, RuntimeAuthenticationStatus};
use std::time::{Duration, Instant};
use velune_agent_runtime::cohub::{self, CohubLogin};
use velune_conversation::authentication::AuthenticationEvent;

pub(super) struct PendingRuntimeAuth {
    login: CohubLogin,
    api_base_url: String,
    user_code: Option<String>,
    verification_uri: Option<String>,
    verification_uri_complete: Option<String>,
    instructions: Option<String>,
    poll_interval_seconds: Option<u32>,
    expires_at_unix_ms: Option<i64>,
}

impl PendingRuntimeAuth {
    pub(super) fn is_running(&self) -> bool {
        self.login.is_running()
    }

    fn progress(
        &self,
        runtime_id: &str,
        completed: bool,
        authenticated: bool,
        account_label: Option<String>,
        user_id: Option<String>,
        message: Option<String>,
    ) -> RuntimeAuthenticationProgress {
        RuntimeAuthenticationProgress {
            runtime_id: runtime_id.to_owned(),
            completed,
            authenticated,
            account_label,
            user_id,
            user_code: self.user_code.clone(),
            verification_uri: self.verification_uri.clone(),
            verification_uri_complete: self.verification_uri_complete.clone(),
            instructions: self.instructions.clone(),
            poll_interval_seconds: self.poll_interval_seconds,
            expires_at_unix_ms: self.expires_at_unix_ms,
            message,
        }
    }
}

fn require_cohub_runtime(runtime: &RuntimeInstance) -> Result<(), RuntimeError> {
    if runtime.type_id != RuntimeKind::Cohub {
        return Err(RuntimeError::unsupported(
            "此运行时不支持应用内账号登录".into(),
        ));
    }
    Ok(())
}

fn status_from_cohub(
    runtime_id: &str,
    status: cohub::RuntimeAuthStatus,
) -> RuntimeAuthenticationStatus {
    RuntimeAuthenticationStatus {
        runtime_id: runtime_id.to_owned(),
        authenticated: status.configured,
        can_logout: status.can_logout,
        account_label: status.account_label,
        user_id: status.username,
        api_base_url: status.endpoint,
        detail: status.detail,
    }
}

impl CoreRuntime {
    pub(super) fn invalidate_runtime_caches(&self, runtime_id: &str) {
        self.native_projects_mut().remove(runtime_id);
        self.history_listings.borrow_mut().remove(runtime_id);
        self.forget_history_failure(runtime_id);
        self.archived_listing.borrow_mut().remove(runtime_id);
        self.forget_acp_list_backoff(runtime_id);
        self.advance_history_index_generation();
    }

    pub(crate) fn inspect_runtime_authentication(
        &mut self,
        runtime_id: String,
    ) -> Result<RuntimeAuthenticationStatus, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance()
            .clone();
        require_cohub_runtime(&runtime)?;
        let config = self.ensure_cohub_prepared(&runtime)?;
        let status = cohub::inspect_auth(&config)
            .map_err(|error| RuntimeError::context("检查 Cohub 登录状态", error))?;
        Ok(status_from_cohub(&runtime_id, status))
    }

    pub(crate) fn start_runtime_authentication(
        &mut self,
        runtime_id: String,
    ) -> Result<RuntimeAuthenticationProgress, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance()
            .clone();
        require_cohub_runtime(&runtime)?;
        let config = self.ensure_cohub_prepared(&runtime)?;
        if let Some(mut existing) = self.pending_runtime_auth.remove(&runtime_id) {
            let _ = existing.login.cancel();
        }
        let login = CohubLogin::start(&config)
            .map_err(|error| RuntimeError::context("启动 Cohub 登录", error))?;
        self.pending_runtime_auth.insert(
            runtime_id.clone(),
            PendingRuntimeAuth {
                login,
                api_base_url: config
                    .endpoint
                    .api_base_url
                    .clone()
                    .unwrap_or_else(|| "https://api.cohub.live".into()),
                user_code: None,
                verification_uri: None,
                verification_uri_complete: None,
                instructions: None,
                poll_interval_seconds: None,
                expires_at_unix_ms: None,
            },
        );
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let progress = self.poll_runtime_authentication(runtime_id.clone())?;
            if progress.completed || progress.user_code.is_some() || Instant::now() >= deadline {
                return Ok(progress);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub(crate) fn poll_runtime_authentication(
        &mut self,
        runtime_id: String,
    ) -> Result<RuntimeAuthenticationProgress, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance()
            .clone();
        require_cohub_runtime(&runtime)?;
        let config = self.ensure_cohub_prepared(&runtime)?;
        let Some(pending) = self.pending_runtime_auth.get_mut(&runtime_id) else {
            return Ok(RuntimeAuthenticationProgress {
                runtime_id,
                completed: true,
                authenticated: false,
                account_label: None,
                user_id: None,
                user_code: None,
                verification_uri: None,
                verification_uri_complete: None,
                instructions: None,
                poll_interval_seconds: None,
                expires_at_unix_ms: None,
                message: Some("没有进行中的 Cohub 登录会话".into()),
            });
        };

        let poll = pending.login.poll().map_err(|error| {
            RuntimeError::invalid_message(format!("Cohub 登录状态检查失败：{error}"))
        })?;
        let mut finished: Option<(bool, Option<String>, bool)> = None;
        for event in poll.events {
            match event {
                AuthenticationEvent::Notified { notification } => {
                    if let Some(code) = notification.user_code {
                        pending.user_code = Some(code);
                    }
                    if let Some(uri) = notification.verification_uri {
                        pending.verification_uri = Some(uri);
                    }
                    if let Some(url) = notification.url {
                        pending.verification_uri_complete = Some(url);
                    }
                    if let Some(instructions) = notification.instructions {
                        pending.instructions = Some(instructions);
                    }
                    pending.poll_interval_seconds = notification.poll_interval_seconds;
                    pending.expires_at_unix_ms = notification.expires_at_unix_ms;
                }
                AuthenticationEvent::Finished {
                    ok,
                    error,
                    cancelled,
                } => {
                    finished = Some((ok, error, cancelled));
                }
                _ => {}
            }
        }

        if let Some((ok, error, cancelled)) = finished {
            let snapshot = self
                .pending_runtime_auth
                .remove(&runtime_id)
                .expect("checked pending");
            if ok {
                self.invalidate_model_catalog(&runtime_id);
                self.invalidate_runtime_caches(&runtime_id);
                self.invalidate_resource_sources(&runtime_id);
                let status = cohub::inspect_auth(&config).ok();
                return Ok(snapshot.progress(
                    &runtime_id,
                    true,
                    true,
                    status.as_ref().and_then(|s| s.account_label.clone()),
                    status.as_ref().and_then(|s| s.username.clone()),
                    Some("Cohub 登录成功".into()),
                ));
            }
            let message = error.unwrap_or_else(|| {
                if cancelled {
                    "已取消 Cohub 登录".into()
                } else {
                    "Cohub 登录未完成".into()
                }
            });
            return Ok(snapshot.progress(&runtime_id, true, false, None, None, Some(message)));
        }

        let still_running = pending.login.is_running();
        let message = Some(format!(
            "等待在浏览器中完成授权（{}）",
            pending.api_base_url
        ));
        Ok(pending.progress(&runtime_id, !still_running, false, None, None, message))
    }

    pub(crate) fn cancel_runtime_authentication(
        &mut self,
        runtime_id: String,
    ) -> Result<(), RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance();
        require_cohub_runtime(runtime)?;
        if let Some(mut pending) = self.pending_runtime_auth.remove(&runtime_id) {
            pending.login.cancel().map_err(|error| {
                RuntimeError::invalid_message(format!("取消 Cohub 登录失败：{error}"))
            })?;
        }
        Ok(())
    }

    pub(crate) fn logout_runtime_authentication(
        &mut self,
        runtime_id: String,
    ) -> Result<RuntimeAuthenticationStatus, RuntimeError> {
        let runtime = self
            .resolve_runtime_address(&runtime_id)
            .require_configured()?
            .instance()
            .clone();
        require_cohub_runtime(&runtime)?;
        if let Some(mut pending) = self.pending_runtime_auth.remove(&runtime_id) {
            let _ = pending.login.cancel();
        }
        let config = self.ensure_cohub_prepared(&runtime)?;
        let status = cohub::logout_auth(&config)
            .map_err(|error| RuntimeError::context("Cohub 退出登录", error))?;
        self.invalidate_model_catalog(&runtime_id);
        self.invalidate_runtime_caches(&runtime_id);
        self.invalidate_resource_sources(&runtime_id);
        Ok(status_from_cohub(&runtime_id, status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_agent_runtime::{
        creation::{DataRetention, Retained},
        projects::{
            CohubSpaceRuntime, NativeProject, NativeProjectKind, ProjectListing, ProjectRoot,
        },
    };
    use velune_test_support::TempRoot;

    fn cohub_runtime(id: &str, agent_dir: Option<&str>) -> RuntimeInstance {
        let mut settings = BTreeMap::from([
            ("binary".into(), "/synthetic/cohub".into()),
            ("nodeBinary".into(), "/synthetic/node".into()),
        ]);
        if let Some(dir) = agent_dir {
            settings.insert("agentDir".into(), dir.into());
        }
        RuntimeInstance {
            enabled: true,
            id: id.into(),
            name: "Cohub".into(),
            type_id: RuntimeKind::Cohub,
            gateway_id: "default".into(),
            settings,
        }
    }

    #[test]
    fn cohub_validation_allows_optional_agent_dir_and_validates_endpoints() {
        assert!(cohub_runtime("c1", None).validate_execution_paths().is_ok());
        assert!(
            cohub_runtime("c2", Some("/synthetic/cohub-account-2"))
                .validate_execution_paths()
                .is_ok()
        );

        let mut bad_url = cohub_runtime("c3", None);
        bad_url
            .settings
            .insert("apiBaseUrl".into(), "ftp://invalid".into());
        assert!(bad_url.validate_execution_paths().is_err());

        let mut valid_url = cohub_runtime("c4", None);
        valid_url
            .settings
            .insert("apiBaseUrl".into(), "https://cohub.example.com".into());
        valid_url
            .settings
            .insert("wsUrl".into(), "wss://cohub.example.com/ws".into());
        valid_url
            .settings
            .insert("authIssuer".into(), "https://auth.example.com".into());
        assert!(valid_url.validate_execution_paths().is_ok());

        let types = runtime_types();
        let desc = types
            .iter()
            .find(|t| t.id == RuntimeKind::Cohub)
            .expect("cohub descriptor");
        assert!(desc.runtime_authentication);
        let node_field = desc
            .fields
            .iter()
            .find(|f| f.key == "nodeBinary")
            .expect("nodeBinary");
        assert_eq!(
            node_field
                .executable_discovery
                .as_ref()
                .map(|d| d.minimum_version.as_str()),
            Some("24.0.0")
        );
        assert!(
            !desc
                .fields
                .iter()
                .find(|f| f.key == "agentDir")
                .unwrap()
                .required
        );
    }

    #[test]
    fn cohub_spaces_and_rootless_codex_projects_keep_native_creation_rules() {
        let root = TempRoot::new("cohub-spaces");
        let mut app = crate::Application::open(crate::Options {
            home_directory: root.to_path_buf(),
            resources_directory: root.to_path_buf(),
        })
        .unwrap();
        let cohub = cohub_runtime("cohub-1", None);
        let codex = RuntimeInstance {
            enabled: true,
            id: "codex-1".into(),
            name: "Codex".into(),
            type_id: RuntimeKind::Codex166,
            gateway_id: "default".into(),
            settings: BTreeMap::from([
                ("binary".into(), "/synthetic/codex".into()),
                ("nodeBinary".into(), "/synthetic/node".into()),
                ("agentDir".into(), "/synthetic/codex-home".into()),
            ]),
        };
        app.runtime.runtime_instances = vec![cohub.clone(), codex.clone()];

        let cohub_source = app.runtime.runtime_source_key(&cohub).unwrap();
        let cohub_listing = Retained::from_parts(
            ProjectListing {
                cohub_account: None,
                default_project_id: Some("space-home".into()),
                active_conversation_ids: Vec::new(),
                projects: vec![NativeProject {
                    id: "space-home".into(),
                    name: "Home".into(),
                    roots: Vec::new(),
                    kind: NativeProjectKind::CohubSpace {
                        slug: Some("home".into()),
                        is_default: true,
                        runtime: Some(CohubSpaceRuntime::Cloud),
                    },
                }],
                assignments: BTreeMap::from([(
                    "cohub-1:space-home/sess-1".into(),
                    "space-home".into(),
                )]),
                conversations: vec![],
            },
            DataRetention::default(),
        );
        app.runtime
            .store_native_projects(cohub_source, cohub_listing, false)
            .unwrap();

        let codex_source = app.runtime.runtime_source_key(&codex).unwrap();
        let codex_listing = Retained::from_parts(
            ProjectListing {
                cohub_account: None,
                default_project_id: None,
                active_conversation_ids: Vec::new(),
                projects: vec![
                    NativeProject {
                        id: "proj-1".into(),
                        name: "Codex Proj".into(),
                        roots: vec![ProjectRoot {
                            path: "/synthetic/proj".into(),
                        }],
                        kind: NativeProjectKind::Codex,
                    },
                    NativeProject {
                        id: "empty-project".into(),
                        name: "Codex Empty".into(),
                        roots: Vec::new(),
                        kind: NativeProjectKind::Codex,
                    },
                ],
                assignments: BTreeMap::new(),
                conversations: vec![],
            },
            DataRetention::default(),
        );
        app.runtime
            .store_native_projects(codex_source, codex_listing, false)
            .unwrap();

        let page = app.runtime.browse_window(Vec::new(), None, true, true);
        assert!(page.projects.is_empty(), "the library holds no projects");
        assert!(
            page.working_directory_projects["cohub-1"].is_empty(),
            "a native Space is offered only once the user adds it to the library"
        );
        let cohub_key = app.runtime.cohub_space_key(&cohub, "space-home");
        let created = app.runtime.creation_project(&cohub, &cohub_key).unwrap();
        assert_eq!(created.id, "space-home");
        let codex_key =
            super::projects::native_key(RuntimeKind::Codex166, "codex-1", "empty-project");
        assert!(app.runtime.creation_project(&codex, &codex_key).is_err());
    }
}

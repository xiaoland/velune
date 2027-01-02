use crate::{Error as RuntimeError, config::GatewayConfig};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions, TryLockError},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use velune_application_api::{AgentHarness, AgentRuntime};
mod assembly_overrides;
mod assembly_rules;
mod migration;
mod strict_json;
mod turn_requests;
pub(crate) use assembly_overrides::SessionOverrides;
pub(crate) use migration::prepare_migrations;
pub(crate) use turn_requests::CommittedTurnRequests;

pub(crate) const CURRENT_SCHEMA_VERSION: u32 = 13;
const COMPOSER_CHOICES_SCHEMA: u64 = 2;
const ORGANIZATION_SCHEMA_VERSION: u64 = 6;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PersistedConfig {
    pub(crate) schema_version: u32,
    pub(crate) gateways: Vec<GatewayConfig>,
    pub(crate) agent_runtimes: Vec<AgentRuntime>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) workspace_target_generations: BTreeMap<String, String>,
    pub(crate) agent_harnesses: Vec<AgentHarness>,
    pub(crate) model_templates: Vec<crate::config::ModelTemplate>,
    #[serde(default = "default_conversation_browser_group_limit")]
    pub(crate) conversation_browser_group_limit: u32,
    #[serde(default = "default_conversation_browser_total_limit")]
    pub(crate) conversation_browser_total_limit: u32,
    #[serde(default)]
    pub(crate) outline_presentation: crate::config::OutlinePresentation,
    #[serde(default)]
    pub(crate) linked_conversation_opening: crate::config::LinkedConversationOpening,
    #[serde(default)]
    pub(crate) usage_display: crate::config::UsageDisplay,
    #[serde(default)]
    pub(crate) context_usage_display: crate::config::UsageDisplay,
    #[serde(default)]
    pub(crate) conversation_browser_preferences: crate::config::ConversationBrowserPreferences,
    #[serde(default = "crate::config::default_status_line")]
    pub(crate) status_line: Vec<crate::config::StatusLineItem>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PresentationDefaults {
    pub(crate) preferences: crate::config::ConversationBrowserPreferences,
    pub(crate) limits: crate::ConversationBrowserLimits,
    pub(crate) outline: crate::config::OutlinePresentation,
    pub(crate) linked_opening: crate::config::LinkedConversationOpening,
    pub(crate) usage_display: crate::config::UsageDisplay,
    pub(crate) context_usage_display: crate::config::UsageDisplay,
    pub(crate) status: Vec<crate::config::StatusLineItem>,
}

impl PresentationDefaults {
    pub(crate) fn store(&self, home: &Path) -> Result<(), RuntimeError> {
        commit(
            &home.join("presentation-defaults.json"),
            &serde_json::to_vec(self)?,
        )
    }

    fn load(home: &Path, config: &mut PersistedConfig) -> Result<(), RuntimeError> {
        let bytes = match fs::read(home.join("presentation-defaults.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let value: Self = serde_json::from_value(strict_json::from_slice(&bytes)?)?;
        if value.limits.page == 0 || value.limits.total == 0 {
            return Err(RuntimeError::invalid("会话加载数量必须大于零"));
        }
        config.conversation_browser_preferences = value.preferences;
        config.conversation_browser_group_limit = value.limits.page;
        config.conversation_browser_total_limit = value.limits.total;
        config.outline_presentation = value.outline;
        config.linked_conversation_opening = value.linked_opening;
        config.usage_display = value.usage_display;
        config.context_usage_display = value.context_usage_display;
        config.status_line = value.status;
        Ok(())
    }
}
pub(crate) fn default_conversation_browser_group_limit() -> u32 {
    20
}
pub(crate) fn default_conversation_browser_total_limit() -> u32 {
    200
}

impl Default for PersistedConfig {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            gateways: Vec::new(),
            agent_runtimes: Vec::new(),
            workspace_target_generations: BTreeMap::new(),
            agent_harnesses: Vec::new(),
            model_templates: Vec::new(),
            conversation_browser_group_limit: default_conversation_browser_group_limit(),
            conversation_browser_total_limit: default_conversation_browser_total_limit(),
            outline_presentation: Default::default(),
            linked_conversation_opening: Default::default(),
            usage_display: Default::default(),
            context_usage_display: Default::default(),
            conversation_browser_preferences: Default::default(),
            status_line: crate::config::default_status_line(),
        }
    }
}

fn decode_config(raw: serde_json::Value) -> Result<PersistedConfig, RuntimeError> {
    let version = raw["schemaVersion"]
        .as_u64()
        .ok_or_else(|| RuntimeError::invalid("configuration schema version is required"))?;
    if version != u64::from(CURRENT_SCHEMA_VERSION) {
        return Err(RuntimeError::invalid_message(format!(
            "普通配置 schema {version} 不受支持；请先执行适用的显式迁移或使用支持该格式的版本。原文件已保留。"
        )));
    }
    if raw["agentHarnesses"].as_array().is_some_and(|instances| {
        instances
            .iter()
            .any(|runtime| runtime["typeId"].as_str() == Some("codex-0.159"))
    }) {
        return Err(retired_codex());
    }
    let mut value: PersistedConfig = serde_json::from_value(raw.clone())?;
    if serde_json::to_value(&value)? != raw {
        return Err(RuntimeError::invalid(
            "普通配置含当前 schema 未知字段；原文件保留",
        ));
    }
    for harness in &mut value.agent_harnesses {
        harness.discard_obsolete_settings();
    }
    if value.conversation_browser_group_limit == 0 {
        return Err(RuntimeError::invalid("每组会话加载数量必须大于零"));
    }
    for gateway in &value.gateways {
        gateway
            .validate()
            .map_err(|error| RuntimeError::invalid(error))?;
    }
    crate::runtime_catalog::validate_runtime_catalog(
        &value.agent_runtimes,
        &value.agent_harnesses,
    )?;
    for runtime in &value.agent_harnesses {
        runtime.new_conversation_choice()?;
        runtime.default_permission()?;
        if runtime.id.is_empty()
            || runtime.name.is_empty()
            || !value
                .gateways
                .iter()
                .any(|item| item.id == runtime.gateway_id)
        {
            return Err(RuntimeError::invalid("invalid persisted runtime instance"));
        }
    }
    let mut template_ids = std::collections::BTreeSet::new();
    for template in &value.model_templates {
        if template.id.is_empty()
            || template.name.trim().is_empty()
            || !template_ids.insert(&template.id)
        {
            return Err(RuntimeError::invalid("invalid model template identity"));
        }
        crate::provider_configuration::validate_template(template)?;
    }
    Ok(value)
}

fn retired_codex() -> RuntimeError {
    RuntimeError::invalid(
        "检测到 codex-0.159 实例或会话关联；原文件保留。请退出 Velune，参照数据迁移说明运行 scripts/migrations/codex-166.py",
    )
}

fn decode_composer_choices(
    value: serde_json::Value,
) -> Result<crate::config::ComposerChoices, RuntimeError> {
    if value["schemaVersion"].as_u64() != Some(COMPOSER_CHOICES_SCHEMA) {
        return Err(RuntimeError::invalid(
            "composer-choices.json schema 不受支持；原文件保留",
        ));
    }
    reject_unknown_envelope_fields("composer-choices.json", &value, &["choices"])?;
    serde_json::from_value(value["choices"].clone())
        .map_err(|error| RuntimeError::context("无法读取 composer-choices.json；原文件保留", error))
}

fn decode_conversation_organization(
    value: serde_json::Value,
) -> Result<crate::config::ConversationOrganization, RuntimeError> {
    match value["schemaVersion"].as_u64() {
        Some(ORGANIZATION_SCHEMA_VERSION) => {}
        Some(version) => {
            return Err(RuntimeError::invalid_message(format!(
                "conversation-organization.json schema {version} 不受支持；请先执行适用的显式迁移或使用支持该格式的版本。原文件已保留。"
            )));
        }
        None => {
            return Err(RuntimeError::invalid(
                "conversation-organization.json 缺少有效 schema 版本；原文件已保留。",
            ));
        }
    }
    reject_unknown_envelope_fields("conversation-organization.json", &value, &["organization"])?;
    let organization: crate::config::ConversationOrganization =
        serde_json::from_value(value["organization"].clone())?;
    let mut ids = std::collections::BTreeSet::new();
    let mut folders = std::collections::BTreeSet::new();
    if organization.conversations.iter().any(|marks| {
        marks.conversation_id.is_empty() || marks.is_empty() || !ids.insert(&marks.conversation_id)
    }) || organization.projects.iter().any(|project| {
        (project.name.is_none() && project.folders.is_empty())
            || project
                .name
                .as_ref()
                .is_some_and(|name| name.trim().is_empty())
            || project
                .all_folders()
                .any(|folder| !Path::new(folder).is_absolute() || !folders.insert(folder))
    }) {
        return Err(RuntimeError::invalid("会话组织记录的会话或项目身份无效"));
    }
    Ok(organization)
}

pub(crate) struct Repository {
    home: PathBuf,
    home_lock: HomeLock,
}

pub(crate) struct HomeLock {
    file: File,
    unlocked: std::sync::atomic::AtomicBool,
}
impl HomeLock {
    fn unlock(&self) -> Result<(), RuntimeError> {
        if !self.unlocked.load(std::sync::atomic::Ordering::Acquire) {
            self.file.unlock()?;
            self.unlocked
                .store(true, std::sync::atomic::Ordering::Release);
        }
        Ok(())
    }
}
impl Drop for HomeLock {
    fn drop(&mut self) {
        if let Err(error) = self.unlock() {
            tracing::warn!(target: "velune_application", event = "application_home_unlock_failed", detail = %error);
        }
    }
}
impl Repository {
    #[cfg(test)]
    pub(crate) fn open(home: &Path) -> Result<(Self, PersistedConfig), RuntimeError> {
        let home_lock = Self::lock_home(home)?;
        super::persistence_migrations::prepare(home)?;
        Self::open_with_lock(home, home_lock)
    }

    pub(crate) fn lock_home(home: &Path) -> Result<HomeLock, RuntimeError> {
        let lock_path = home.join("runtime.lock");
        let home_lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            home_lock.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        // A killed instance's half-spawned child can hold the inherited lock until it execs,
        // so reopening right after a crash must outwait it before blaming another instance.
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match home_lock.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(TryLockError::WouldBlock) => {
                    return Err(RuntimeError::invalid(
                        "另一个 Velune 实例正在使用此状态目录；请退出它后重试",
                    ));
                }
                Err(TryLockError::Error(error)) => return Err(error.into()),
            }
        }
        Ok(HomeLock {
            file: home_lock,
            unlocked: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(crate) fn open_with_lock(
        home: &Path,
        home_lock: HomeLock,
    ) -> Result<(Self, PersistedConfig), RuntimeError> {
        let persisted_path = home.join("generic-config.json");

        let mut persisted = match fs::read(&persisted_path) {
            Ok(bytes) => {
                let value = decode_config(strict_json::from_slice(&bytes)?)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&persisted_path, fs::Permissions::from_mode(0o600))?;
                }
                value
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                PersistedConfig::default()
            }
            Err(error) => return Err(error.into()),
        };
        PresentationDefaults::load(home, &mut persisted)?;
        let repository = Self {
            home: home.to_owned(),
            home_lock,
        };
        Ok((repository, persisted))
    }
    pub(crate) fn unlock(&self) -> Result<(), RuntimeError> {
        self.home_lock.unlock()
    }
    pub(crate) fn store(&self, config: &PersistedConfig) -> Result<(), RuntimeError> {
        commit(
            &self.home.join("generic-config.json"),
            &serde_json::to_vec_pretty(config)?,
        )
    }

    pub(crate) fn load_composer_choices(
        &self,
    ) -> Result<crate::config::ComposerChoices, RuntimeError> {
        let bytes = match fs::read(self.home.join("composer-choices.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Default::default());
            }
            Err(error) => return Err(error.into()),
        };
        decode_composer_choices(serde_json::from_slice(&bytes)?)
    }

    pub(crate) fn store_composer_choices(
        &self,
        choices: &crate::config::ComposerChoices,
    ) -> Result<(), RuntimeError> {
        let value = serde_json::json!({"schemaVersion":COMPOSER_CHOICES_SCHEMA,"choices":choices});
        commit(
            &self.home.join("composer-choices.json"),
            &serde_json::to_vec_pretty(&value)?,
        )
    }

    pub(crate) fn load_resource_library(
        &self,
    ) -> Result<(Vec<crate::ResourceTemplate>, Vec<crate::ResourceBinding>), RuntimeError> {
        let read = |name: &str, field: &str| -> Result<serde_json::Value, RuntimeError> {
            let bytes = match fs::read(self.home.join(name)) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(serde_json::Value::Array(Vec::new()));
                }
                Err(error) => return Err(error.into()),
            };
            let value: serde_json::Value = serde_json::from_slice(&bytes)?;
            if value["schemaVersion"].as_u64() != Some(1) {
                return Err(RuntimeError::invalid(
                    "当前版本的 Velune 无法读取此资源库的格式",
                ));
            }
            reject_unknown_envelope_fields(name, &value, &[field])?;
            Ok(value[field].clone())
        };
        let mut stored_templates = read("resource-templates.json", "templates")?;
        resource_bytes_to_api(&mut stored_templates)?;
        let templates: Vec<crate::ResourceTemplate> = serde_json::from_value(stored_templates)?;
        let bindings: Vec<crate::ResourceBinding> =
            serde_json::from_value(read("resource-bindings.json", "bindings")?)?;
        let mut ids = std::collections::BTreeSet::new();
        if templates
            .iter()
            .any(|template| template.id.is_empty() || !ids.insert(template.id.as_str()))
        {
            return Err(RuntimeError::invalid("资源模板的标识为空或重复"));
        }
        if bindings
            .iter()
            .any(|binding| !ids.contains(binding.template_id.as_str()))
        {
            return Err(RuntimeError::invalid("找不到已绑定资源所用的模板"));
        }
        Ok((templates, bindings))
    }

    pub(crate) fn store_resource_templates(
        &self,
        templates: &[crate::ResourceTemplate],
    ) -> Result<(), RuntimeError> {
        let mut stored_templates = serde_json::to_value(templates)?;
        resource_bytes_to_storage(&mut stored_templates)?;
        let value = serde_json::json!({"schemaVersion":1,"templates":stored_templates});
        commit(
            &self.home.join("resource-templates.json"),
            &serde_json::to_vec_pretty(&value)?,
        )
    }

    pub(crate) fn store_resource_bindings(
        &self,
        bindings: &[crate::ResourceBinding],
    ) -> Result<(), RuntimeError> {
        let value = serde_json::json!({"schemaVersion":1,"bindings":bindings});
        commit(
            &self.home.join("resource-bindings.json"),
            &serde_json::to_vec_pretty(&value)?,
        )
    }

    pub(crate) fn load_conversation_organization(
        &self,
    ) -> Result<crate::config::ConversationOrganization, RuntimeError> {
        let fresh = || {
            let now = crate::local::unix_ms_now();
            crate::config::ConversationOrganization {
                read_baseline_unix_ms: now,
                attention_baseline_unix_ms: Some(now),
                ..Default::default()
            }
        };
        let bytes = match fs::read(self.home.join("conversation-organization.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(fresh()),
            Err(error) => return Err(error.into()),
        };
        decode_conversation_organization(serde_json::from_slice(&bytes)?)
    }

    pub(crate) fn store_conversation_organization(
        &self,
        organization: &crate::config::ConversationOrganization,
    ) -> Result<(), RuntimeError> {
        let value = serde_json::json!({"schemaVersion":ORGANIZATION_SCHEMA_VERSION,"organization":organization});
        commit(
            &self.home.join("conversation-organization.json"),
            &serde_json::to_vec_pretty(&value)?,
        )
    }

    pub(crate) fn load_conversation_links(
        &self,
    ) -> Result<Vec<crate::config::ConversationLink>, RuntimeError> {
        let path = self.home.join("conversation-links.json");
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        decode_conversation_links(serde_json::from_slice(&bytes)?)
    }

    pub(crate) fn store_conversation_links(
        &self,
        links: &[crate::config::ConversationLink],
    ) -> Result<(), RuntimeError> {
        self.load_conversation_links()?;
        if let Some(bytes) = crate::persistence_migrations::read_optional(
            &self.home.join("conversation-links.json"),
        )? && serde_json::from_slice::<serde_json::Value>(&bytes)?["schemaVersion"].as_u64()
            != Some(3)
        {
            return Err(RuntimeError::invalid(
                "会话关联需要先重新打开应用完成可恢复迁移；原文件保留",
            ));
        }
        let schema = 3;
        let value = serde_json::json!({"schemaVersion":schema,"links":links});
        commit(
            &self.home.join("conversation-links.json"),
            &serde_json::to_vec_pretty(&value)?,
        )
    }
}

pub(crate) fn commit(path: &Path, bytes: &[u8]) -> Result<(), RuntimeError> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    staged.write_all(bytes)?;
    staged.as_file().sync_all()?;
    #[cfg(test)]
    if commit_failure_path(path).is_dir() {
        return Err(std::io::Error::other("synthetic repository commit failure").into());
    }
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
pub(crate) fn commit_failure_path(path: &Path) -> PathBuf {
    path.with_extension("commit-failure")
}

fn resource_bytes_to_api(templates: &mut serde_json::Value) -> Result<(), RuntimeError> {
    use base64::Engine;
    for template in templates
        .as_array_mut()
        .ok_or_else(|| RuntimeError::invalid("资源库缺少有效的资源模板列表"))?
    {
        if template["content"]["kind"] == "skill"
            && let Some(files) = template["content"]["files"].as_array_mut()
        {
            for file in files {
                let bytes: Vec<u8> = serde_json::from_value(file["bytes"].clone())?;
                file["bytes"] =
                    serde_json::json!(base64::engine::general_purpose::STANDARD.encode(bytes));
            }
        }
    }
    Ok(())
}
fn resource_bytes_to_storage(templates: &mut serde_json::Value) -> Result<(), RuntimeError> {
    use base64::Engine;
    for template in templates
        .as_array_mut()
        .ok_or_else(|| RuntimeError::invalid("资源库缺少有效的资源模板列表"))?
    {
        if template["content"]["kind"] == "skill"
            && let Some(files) = template["content"]["files"].as_array_mut()
        {
            for file in files {
                let encoded = file["bytes"]
                    .as_str()
                    .ok_or_else(|| RuntimeError::invalid("资源库中的内容编码无效"))?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|_| RuntimeError::invalid("资源库中的内容编码无效"))?;
                file["bytes"] = serde_json::json!(bytes);
            }
        }
    }
    Ok(())
}

fn reject_unknown_envelope_fields(
    name: &str,
    value: &serde_json::Value,
    payload_fields: &[&str],
) -> Result<(), RuntimeError> {
    let Some(fields) = value.as_object() else {
        return Err(RuntimeError::invalid_message(format!(
            "{name} 外层格式无效；原文件已保留。"
        )));
    };
    if fields.keys().any(|field| {
        field != "schemaVersion" && !payload_fields.iter().any(|allowed| field == allowed)
    }) {
        return Err(RuntimeError::invalid_message(format!(
            "{name} 含当前版本无法识别的字段；原文件已保留。"
        )));
    }
    Ok(())
}

pub(crate) fn decode_conversation_links(
    value: serde_json::Value,
) -> Result<Vec<crate::config::ConversationLink>, RuntimeError> {
    if !matches!(value["schemaVersion"].as_u64(), Some(1..=3)) {
        return Err(RuntimeError::invalid(
            "当前版本的 Velune 无法读取会话关联记录的格式",
        ));
    }
    reject_unknown_envelope_fields("conversation-links.json", &value, &["links"])?;
    if value["links"].as_array().is_some_and(|links| {
        links.iter().any(|link| {
            link["segments"].as_array().is_some_and(|segments| {
                segments
                    .iter()
                    .any(|segment| segment["runtimeTypeId"].as_str() == Some("codex-0.159"))
            })
        })
    }) {
        return Err(retired_codex());
    }
    let links: Vec<crate::config::ConversationLink> =
        serde_json::from_value(value["links"].clone())?;
    let mut ids = std::collections::BTreeSet::new();
    let mut native_ids = std::collections::BTreeSet::new();
    let valid_digest =
        |digest: &str| digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit());
    if value["schemaVersion"].as_u64() == Some(1)
        && links.iter().any(|link| {
            link.segments.iter().any(|segment| {
                !segment.excluded_message_ids.is_empty() || !segment.message_origins.is_empty()
            })
        })
    {
        return Err(RuntimeError::invalid(
            "消息删除关联需要 schema 2；原文件保留",
        ));
    }
    if value["schemaVersion"].as_u64() != Some(3)
        && value["links"].as_array().is_some_and(|links| {
            links.iter().any(|link| {
                link["segments"].as_array().is_some_and(|segments| {
                    segments.iter().any(|segment| {
                        segment["imported"]
                            .as_object()
                            .is_some_and(|import| import.contains_key("summaryWorkId"))
                    })
                })
            })
        })
    {
        return Err(RuntimeError::invalid(
            "接续压缩记录需要 schema 3；原文件保留",
        ));
    }
    for link in &links {
        if link.id.is_empty()
            || !ids.insert(&link.id)
            || link.segments.is_empty()
            || link.segments.first().is_none_or(|s| {
                (s.handoff.is_some() && s.native_conversation_id == link.id)
                    || (link.segments.len() == 1 && s.native_conversation_id == link.id)
            })
        {
            return Err(RuntimeError::invalid("关联会话身份或段顺序无效"));
        }
        for (index, segment) in link.segments.iter().enumerate() {
            if segment.runtime_instance_id.is_empty()
                || !segment
                    .native_conversation_id
                    .starts_with(&format!("{}:", segment.runtime_instance_id))
                || !native_ids.insert(&segment.native_conversation_id)
                || (index + 1 == link.segments.len()) != segment.cutoff.is_none()
                || segment
                    .cutoff
                    .as_ref()
                    .is_some_and(|c| !valid_digest(&c.prefix_digest))
                || segment.excluded_message_ids.iter().any(|id| id.is_empty())
                || (!segment.excluded_message_ids.is_empty() && segment.cutoff.is_none())
                || segment.message_origins.iter().any(|(id, targets)| {
                    id.is_empty() || targets.iter().any(|target| target.is_empty())
                })
                || segment
                    .imported
                    .as_ref()
                    .and_then(|import| import.summary_work_id.as_ref())
                    .is_some_and(|id| {
                        id.is_empty()
                            || id.len() > 128
                            || !id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    })
                || segment
                    .handoff
                    .as_ref()
                    .is_some_and(|h| !valid_digest(&h.marker) || !valid_digest(&h.payload_digest))
            {
                return Err(RuntimeError::invalid(
                    "关联会话原生引用、截止位置或交接定位无效",
                ));
            }
        }
    }
    Ok(links)
}

#[cfg(test)]
mod persistence_version_tests;

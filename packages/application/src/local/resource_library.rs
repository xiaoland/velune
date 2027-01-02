use super::*;

mod application;
mod assembly;
mod distribution;
mod git;
mod observations;
mod overlay;
pub(super) use observations::ResourceObservations;
mod sync;
mod templates;
use crate::{
    BoundEntry, ResourceBinding, ResourceBindingResolution, ResourceSaveResult, ResourceSyncState,
    ResourceSyncStatus, ResourceTemplate, ResourceTemplateContent, ResourceTemplateSummary,
    RuntimeResourceKey, RuntimeResourceKind, RuntimeResourceScope, TemplateApplyOutcome,
    TemplateApplyReport, TemplateApplyTarget, UnmanagedRuntimeResource,
};
use management::{ExpectedRevision, Rendering};
use std::collections::BTreeMap;
use velune_agent_runtime::management;
use velune_application_api::VELUNE_MCP_RESOURCE_ID;

struct ImportedResource {
    imported: crate::ResourceTemplateImport,
    revisions: BTreeMap<String, Option<String>>,
}

fn check_imported_revision(
    revisions: Option<&BTreeMap<String, Option<String>>>,
    key: &management::ResourceKey,
    current: &Native,
) -> Result<(), RuntimeError> {
    let Some(revisions) = revisions else {
        return Ok(());
    };
    let matches = match (revisions.get(&key.path), current) {
        (
            Some(Some(revision)),
            Native::Present {
                revision: current, ..
            },
        ) => revision == current,
        (None, Native::Absent) => true,
        _ => false,
    };
    if matches {
        Ok(())
    } else {
        Err(crate::Failure::new(
            crate::FailureClass::Stale,
            "采纳期间原生内容已改变，请重新读取核对",
        )
        .into())
    }
}

enum Native {
    Absent,
    Present {
        revision: String,
        fingerprint: String,
    },
}

fn user_key(kind: RuntimeResourceKind, path: &str) -> management::ResourceKey {
    management::ResourceKey {
        kind,
        scope: management::ResourceScope::User,
        path: path.into(),
    }
}

// The persisted template and the native renderer have different contracts
// (notably per-turn models and binary skill files). Make new variants a compile error.
pub(super) fn canonical(content: &ResourceTemplateContent) -> management::Canonical {
    use ResourceTemplateContent as Template;
    use management::Canonical as Native;
    match content.clone() {
        Template::Skill { files } => Native::Skill {
            files: files
                .into_iter()
                .map(|file| management::SkillFile {
                    path: file.path,
                    bytes: file.bytes,
                    executable: file.executable,
                })
                .collect(),
        },
        Template::Subagent {
            description,
            instructions,
            model,
            velune_model,
            tools,
            effort,
            skills,
        } => Native::Subagent {
            description,
            instructions,
            model: model.filter(|_| velune_model.is_none()),
            tools,
            effort,
            skills,
            per_turn: velune_model.is_some(),
        },
        Template::Mcp {
            transport,
            timeout_seconds,
        } => Native::Mcp {
            transport: transport.into(),
            timeout_seconds,
        },
        Template::Instructions { body } => Native::Instructions { body },
        Template::Command {
            description,
            argument_hint,
            body,
        } => Native::Command {
            description,
            argument_hint,
            body,
        },
        Template::PathRule { pattern, body } => Native::PathRule { pattern, body },
        Template::OutputStyle { body } => Native::OutputStyle { body },
        Template::CommandPolicy { body } => Native::CommandPolicy { body },
        Template::Hook { config } => Native::Hook { config },
    }
}

fn template_content(content: management::Canonical) -> ResourceTemplateContent {
    use ResourceTemplateContent as Template;
    use management::Canonical as Native;
    match content {
        Native::Skill { files } => Template::Skill {
            files: files
                .into_iter()
                .map(|file| crate::TemplateSkillFile {
                    path: file.path,
                    bytes: file.bytes,
                    executable: file.executable,
                })
                .collect(),
        },
        Native::Subagent {
            description,
            instructions,
            model,
            tools,
            effort,
            skills,
            per_turn: _,
        } => Template::Subagent {
            description,
            instructions,
            model,
            tools,
            effort,
            skills,
            velune_model: None,
        },
        Native::Mcp {
            transport,
            timeout_seconds,
        } => Template::Mcp {
            transport: transport.into(),
            timeout_seconds,
        },
        Native::Instructions { body } => Template::Instructions { body },
        Native::Command {
            description,
            argument_hint,
            body,
        } => Template::Command {
            description,
            argument_hint,
            body,
        },
        Native::PathRule { pattern, body } => Template::PathRule { pattern, body },
        Native::OutputStyle { body } => Template::OutputStyle { body },
        Native::CommandPolicy { body } => Template::CommandPolicy { body },
        Native::Hook { config } => Template::Hook { config },
    }
}

/// None means a binding needs a fresh endpoint in the agent's environment. Catalog and
/// drift reads must never start a process or issue a credential.
fn render_for_agent(
    config: &management::Config,
    template: &ResourceTemplate,
    bridge: Option<&collaboration::McpBridge>,
) -> Result<Option<Rendering>, RuntimeError> {
    let mut content = canonical(&template.content);
    if template.id == VELUNE_MCP_RESOURCE_ID && !config.execution.is_local() {
        if !runtime_execution::allows_host_loopback(&config.execution) {
            return Ok(Some(Rendering::Skipped {
                reason: "此环境未启用到执行设备的回连。请检查环境的连接设置。".into(),
            }));
        }
        let Some(bridge) = bridge else {
            return match management::render(config.runtime, &template.name, &content)? {
                skipped @ Rendering::Skipped { .. } => Ok(Some(skipped)),
                Rendering::Files { .. } => Ok(None),
            };
        };
        content = bridge.definition();
    }
    Ok(Some(management::render(
        config.runtime,
        &template.name,
        &content,
    )?))
}

fn read_native(
    config: &management::Config,
    key: &management::ResourceKey,
) -> Result<Native, RuntimeError> {
    match management::read(config, key) {
        Ok(document) => Ok(Native::Present {
            revision: document.entry.revision.clone().unwrap_or_default(),
            fingerprint: management::fingerprint(key.kind, &document.bytes),
        }),
        Err(error) if error.code() == management::ErrorCode::Missing => Ok(Native::Absent),
        Err(error) => Err(error.into()),
    }
}

fn random_id() -> Result<String, RuntimeError> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| RuntimeError::invalid("无法生成资源标识"))?;
    Ok(random.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl CoreRuntime {
    fn require_idle_for_resources(&self, runtime_id: &str) -> Result<(), RuntimeError> {
        if self.runtime_in_use(runtime_id) {
            return Err(RuntimeError::invalid(
                "此运行时仍有会话或后台任务正在运行，请停止后再修改其原生资源",
            ));
        }
        Ok(())
    }

    fn binding_index(&self, runtime_id: &str, template_id: &str) -> Option<usize> {
        self.resource_bindings
            .iter()
            .position(|item| item.runtime_id == runtime_id && item.template_id == template_id)
    }

    fn save_bindings(&mut self, bindings: Vec<ResourceBinding>) -> Result<(), RuntimeError> {
        // Persist the concrete stdio declaration before its first binding.
        let removing = bindings.len() < self.resource_bindings.len();
        if bindings
            .iter()
            .any(|b| b.template_id == VELUNE_MCP_RESOURCE_ID)
            && !self
                .resource_bindings
                .iter()
                .any(|b| b.template_id == VELUNE_MCP_RESOURCE_ID)
        {
            self.repository
                .store_resource_templates(&self.resource_templates)?;
        }
        self.repository.store_resource_bindings(&bindings)?;
        self.resource_bindings = bindings;
        self.reconcile_mcp_bridges();
        if removing {
            self.release_unused_copies()?;
        }
        Ok(())
    }

    pub(super) fn discard_runtime_bindings(&mut self, runtime_id: &str) {
        self.resource_sync_due.remove(runtime_id);
        let bindings: Vec<_> = self
            .resource_bindings
            .iter()
            .filter(|binding| binding.runtime_id != runtime_id)
            .cloned()
            .collect();
        if bindings.len() != self.resource_bindings.len() {
            let _ = self.save_bindings(bindings);
        }
    }
}

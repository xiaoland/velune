use crate::execution::ExecutionTarget;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use velune_conversation::RuntimeKind;

pub use canonical::{
    Canonical, McpTransport, RenderedFile, Rendering, SkillFile, fingerprint, parse, render,
    validate_name,
};

mod canonical;
pub(crate) use canonical::{CLAUDE_EFFORTS, CODEX_EFFORTS, codex_agent};
#[cfg(test)]
mod command_tests;
mod fs;
mod overlay;
pub mod session_home;
pub use overlay::{Overlay, OverlayInput, build as build_overlay, session_resource_limitation};
mod layout;
pub use layout::unsupported_variant as native_resource_limitation;
mod hooks;
use velune_conversation::resources::CommandHook;
mod mcp_definition;
#[cfg(test)]
mod overlay_tests;
mod validation;

#[derive(Clone, Debug)]
pub struct Config {
    pub runtime: RuntimeKind,
    pub execution: ExecutionTarget,
    pub os_home: Option<PathBuf>,
    pub agent_dir: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
}

pub use velune_conversation::resources::{
    RuntimeResourceAccess as Access, RuntimeResourceCatalog as Catalog,
    RuntimeResourceDocument as Document, RuntimeResourceEntry as Entry,
    RuntimeResourceKey as ResourceKey, RuntimeResourceKind as ResourceKind,
    RuntimeResourceNode as Node, RuntimeResourceRevision as ExpectedRevision,
    RuntimeResourceScope as ResourceScope, RuntimeResourceState as EntryState,
    RuntimeResourceSupport as Support,
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    Conflict,
    Missing,
    Invalid,
    Unsupported,
    Unavailable,
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct Error {
    code: ErrorCode,
    message: String,
}
impl Error {
    pub(crate) fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    pub fn code(&self) -> ErrorCode {
        self.code
    }
}
pub type Result<T> = std::result::Result<T, Error>;

pub fn catalog(config: &Config, kind: ResourceKind, scope: ResourceScope) -> Result<Catalog> {
    if let Some(reason) = layout::unsupported(config, kind) {
        return Ok(Catalog {
            support: Support::Unsupported {
                reason: reason.into(),
            },
            entries: vec![],
        });
    }
    let layout = layout::resolve(config, kind, scope)?;
    if matches!(layout.format, layout::Format::Hooks) {
        return hooks::catalog(config, &layout, scope);
    }
    if layout.is_mcp() {
        return mcp_definition::catalog(config, &layout, scope);
    }
    let nodes = if matches!(layout.format, layout::Format::Instructions) {
        let mut nodes: Vec<fs::NodeInfo> = Vec::new();
        for candidate in &layout.candidates {
            let node = fs::inspect(&config.execution, &layout.root, candidate)?;
            // Pi probes both .md and .MD. Equal content alone does not make them aliases.
            if node.identity.is_some()
                && nodes.iter().any(|prior| {
                    prior.identity == node.identity && prior.path.eq_ignore_ascii_case(candidate)
                })
            {
                continue;
            }
            if !matches!(node.state, EntryState::Missing) || *candidate == layout.candidates[0] {
                nodes.push(node);
            }
        }
        nodes
    } else {
        fs::list(&config.execution, &layout.root, &layout.prefix, true)?
    };
    let mut entries = Vec::new();
    for node in nodes {
        let key = ResourceKey {
            kind,
            scope,
            path: layout.relative_path(&node.path).into(),
        };
        // Finder sidecars may have the same extension as a real declaration.
        // Apply this to discovered files only, including nested skill attachments.
        if key
            .path
            .split('/')
            .any(|part| part == ".DS_Store" || part.starts_with("._"))
        {
            continue;
        }
        let mut entry = entry(config, &layout, key, node);
        if entry.node == Node::Directory
            && !matches!(layout.format, layout::Format::SkillTree { .. })
        {
            entry.access = Access::ReadOnly {
                reason: "此类别只管理声明文件，不管理目录".into(),
            };
        }
        if entry.node == Node::File {
            if layout::validate_path(&layout, &entry.key).is_err() {
                continue;
            }
            if matches!(entry.state, EntryState::Present)
                && validation::needs_text(&layout, &entry.key)
            {
                match fs::read(
                    &config.execution,
                    &layout.root,
                    &layout.source_path(&entry.key.path),
                ) {
                    Ok((_, bytes)) => {
                        if let Err(error) = validation::content(&layout, &entry.key, &bytes) {
                            entry.state = EntryState::Invalid {
                                reason: error.to_string(),
                            };
                        }
                    }
                    Err(error) => {
                        entry.state = EntryState::Invalid {
                            reason: error.to_string(),
                        };
                        entry.access = Access::ReadOnly {
                            reason: "无法读取此资源，不能安全修改".into(),
                        };
                    }
                }
            }
        }
        entries.push(entry);
    }
    Ok(Catalog {
        support: Support::Supported,
        entries,
    })
}

pub fn read(config: &Config, key: &ResourceKey) -> Result<Document> {
    let layout = layout::resolve(config, key.kind, key.scope)?;
    if matches!(layout.format, layout::Format::Hooks) {
        return hooks::read(config, &layout, key);
    }
    if layout.is_mcp() {
        return mcp_definition::read(config, &layout, key);
    }
    layout::validate_path(&layout, key)?;
    let (node, bytes) = fs::read(
        &config.execution,
        &layout.root,
        &layout.source_path(&key.path),
    )?;
    let executable = node.executable;
    let mut entry = entry(config, &layout, key.clone(), node);
    if let Err(error) = validation::content(&layout, key, &bytes) {
        entry.state = EntryState::Invalid {
            reason: error.to_string(),
        };
    }
    Ok(Document {
        entry,
        bytes,
        executable,
    })
}

pub fn write(
    config: &Config,
    key: &ResourceKey,
    expected: &ExpectedRevision,
    bytes: &[u8],
    executable: Option<bool>,
) -> Result<Document> {
    let layout = layout::resolve(config, key.kind, key.scope)?;
    if matches!(layout.format, layout::Format::Hooks) {
        return hooks::write(config, &layout, key, expected, bytes, executable);
    }
    if layout.is_mcp() {
        if executable == Some(true) {
            return Err(Error::new(ErrorCode::Invalid, "MCP 声明不是可执行文件"));
        }
        return mcp_definition::write(config, &layout, key, expected, bytes);
    }
    layout::validate_path(&layout, key)?;
    validation::content(&layout, key, bytes)?;
    let node = fs::write(
        &config.execution,
        &layout.root,
        &layout.source_path(&key.path),
        expected,
        bytes,
        executable,
    )?;
    let executable = node.executable;
    Ok(Document {
        entry: entry(config, &layout, key.clone(), node),
        bytes: bytes.to_vec(),
        executable,
    })
}

pub fn delete(config: &Config, key: &ResourceKey, expected: &ExpectedRevision) -> Result<()> {
    let layout = layout::resolve(config, key.kind, key.scope)?;
    if matches!(layout.format, layout::Format::Hooks) {
        return hooks::delete(config, &layout, key, expected);
    }
    if layout.is_mcp() {
        return mcp_definition::delete(config, &layout, key, expected);
    }
    layout::validate_path(&layout, key)?;
    fs::delete(
        &config.execution,
        &layout.root,
        &layout.source_path(&key.path),
        expected,
    )
}

fn entry(config: &Config, layout: &layout::Layout, key: ResourceKey, node: fs::NodeInfo) -> Entry {
    Entry {
        key,
        absolute_path: config
            .execution
            .join_path(&layout.root, Path::new(&node.path))
            .to_string_lossy()
            .into_owned(),
        node: node.node,
        revision: node.revision,
        state: node.state,
        access: node.access,
        size: node.size,
    }
}

#[test]
fn pi_catalog_distinguishes_case_aliases_from_identical_copies() {
    let home = velune_test_support::TempRoot::new("pi-instructions");
    let config = Config {
        runtime: RuntimeKind::Pi,
        execution: Default::default(),
        os_home: None,
        agent_dir: Some(home.path().into()),
        cwd: None,
    };
    let paths = || {
        catalog(&config, ResourceKind::UserInstructions, ResourceScope::User)
            .unwrap()
            .entries
            .into_iter()
            .map(|entry| entry.key.path)
            .collect::<Vec<_>>()
    };
    let primary = home.path().join("AGENTS.md");
    let alternate = home.path().join("AGENTS.MD");
    std::fs::write(&primary, "review").unwrap();
    std::fs::write(home.path().join("CLAUDE.md"), "review").unwrap();
    assert_eq!(paths(), ["AGENTS.md", "CLAUDE.md"]);
    if !alternate.try_exists().unwrap() {
        std::fs::hard_link(&primary, &alternate).unwrap();
        assert_eq!(paths(), ["AGENTS.md", "CLAUDE.md"]);
        std::fs::remove_file(&alternate).unwrap();
        std::fs::write(&alternate, "review").unwrap();
        assert_eq!(paths(), ["AGENTS.md", "AGENTS.MD", "CLAUDE.md"]);
    }
}

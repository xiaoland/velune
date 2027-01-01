//! 会话级叠加层：把「应加载」的资源翻译成某次启动自带的参数和文件，只落在会话目录里。
//!
//! 与资源同步（写入用户的原生配置）不同，叠加层不碰全局原生配置：关掉会话，叠加层随会话目录一起消失。

use super::{Canonical, Error, ErrorCode, Rendering, Result, render};
use std::path::{Path, PathBuf};
use velune_conversation::RuntimeKind;

pub struct OverlayInput<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub canonical: &'a Canonical,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overlay {
    /// 追加到代理启动命令上的参数，引用的文件都在会话目录内。
    pub args: Vec<String>,
    pub acp_servers: Vec<serde_json::Value>,
    pub output_style: Option<String>,
    pub home: super::session_home::Layer,
    pub files: Vec<(PathBuf, Vec<u8>)>,
    /// 实际放进叠加层的资源标识。
    pub included: Vec<String>,
    /// 该代理放不下的资源及原因，供「应加载」与「实际加载」的差异说明使用。
    pub skipped: Vec<(String, String)>,
}

impl Overlay {
    pub fn write(&self) -> std::io::Result<()> {
        for (path, bytes) in &self.files {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(path, bytes)?;
        }
        Ok(())
    }
}

/// Shared by the preflight UI and the session writer. The renderer can still reject a specific file.
pub fn session_resource_limitation(
    runtime: RuntimeKind,
    kind: super::ResourceKind,
) -> Option<&'static str> {
    if matches!(
        runtime,
        RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::DeepSeek
    ) && kind == super::ResourceKind::McpServers
    {
        return None;
    }
    super::layout::unsupported_variant(runtime, kind)
}

pub fn build(runtime: RuntimeKind, items: &[OverlayInput<'_>], dir: &Path) -> Result<Overlay> {
    let mut skipped = Vec::new();
    let supported: Vec<_> = items
        .iter()
        .filter(|item| {
            if let Some(reason) = session_resource_limitation(runtime, item.canonical.kind()) {
                skipped.push((item.id.to_owned(), reason.to_owned()));
                return false;
            }
            true
        })
        .collect();
    let (local, supported): (Vec<_>, Vec<_>) =
        supported.into_iter().partition(|item| match runtime {
            RuntimeKind::Codex166 => !matches!(
                item.canonical,
                Canonical::Instructions { .. } | Canonical::Mcp { .. }
            ),
            RuntimeKind::Devin | RuntimeKind::DeepSeek => {
                !matches!(item.canonical, Canonical::Mcp { .. })
            }
            RuntimeKind::ClaudeCode => matches!(item.canonical, Canonical::PathRule { .. }),
            _ => false,
        });
    let mut overlay = match runtime {
        RuntimeKind::ClaudeCode => claude(&supported, dir)?,
        RuntimeKind::Codex166 => codex(&supported)?,
        RuntimeKind::Pi => pi(&supported, dir)?,
        RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::DeepSeek => acp(&supported)?,

        _ => Overlay::default(),
    };
    for item in local {
        match rendered(runtime, item)? {
            Err(reason) => overlay.skipped.push((item.id.into(), reason)),
            Ok(files) => {
                overlay.home.add(runtime, item.canonical, files)?;
                overlay.included.push(item.id.into());
            }
        }
    }
    let mut names = std::collections::BTreeSet::new();
    if overlay
        .files
        .iter()
        .any(|(path, _)| !names.insert(path.to_string_lossy().to_lowercase()))
    {
        return Err(Error::new(ErrorCode::Invalid, "会话资源文件重名"));
    }
    overlay.skipped.extend(skipped);
    Ok(overlay)
}

fn rendered(
    runtime: RuntimeKind,
    item: &OverlayInput<'_>,
) -> Result<std::result::Result<Vec<super::RenderedFile>, String>> {
    Ok(match render(runtime, item.name, item.canonical)? {
        Rendering::Files { files, .. } => Ok(files),
        Rendering::Skipped { reason } => Err(reason),
    })
}

fn claude(items: &[&OverlayInput<'_>], dir: &Path) -> Result<Overlay> {
    let mut overlay = Overlay::default();
    let mut instructions = Vec::new();
    let mut servers = serde_json::Map::new();
    let mut hooks = std::collections::BTreeMap::<String, Vec<serde_json::Value>>::new();
    let mut plugin: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    for item in items {
        if let Canonical::Hook { config } = item.canonical {
            hooks
                .entry(config.event.clone())
                .or_default()
                .push(super::hooks::group(config)?);
            overlay.included.push(item.id.into());
            continue;
        }
        let files = match rendered(RuntimeKind::ClaudeCode, item)? {
            Ok(files) => files,
            Err(reason) => {
                overlay.skipped.push((item.id.to_owned(), reason));
                continue;
            }
        };
        match item.canonical {
            Canonical::Instructions { body } => instructions.push(body.clone()),
            Canonical::Mcp { .. } => {
                for file in files {
                    let object = serde_json::from_slice(&file.bytes)
                        .map_err(|_| Error::new(ErrorCode::Invalid, "MCP 声明无法写入叠加层"))?;
                    servers.insert(file.key.path, object);
                }
            }
            Canonical::OutputStyle { body } => {
                if overlay.output_style.is_some() {
                    return Err(Error::new(
                        ErrorCode::Invalid,
                        "同一会话只能启用一种输出风格",
                    ));
                }
                overlay.output_style = Some(format!("velune-session:{}", item.name));
                plugin.push((
                    Path::new("output-styles").join(&files[0].key.path),
                    super::canonical::style_document(body, Some(item.name))?,
                ));
            }
            other => {
                let prefix = match other {
                    Canonical::Skill { .. } => "skills",
                    Canonical::Command { .. } => "commands",
                    _ => "agents",
                };
                for file in files {
                    plugin.push((Path::new(prefix).join(file.key.path), file.bytes));
                }
            }
        }
        overlay.included.push(item.id.to_owned());
    }
    if !instructions.is_empty() {
        let path = dir.join("instructions.md");
        overlay.args.extend([
            "--append-system-prompt-file".into(),
            path.to_string_lossy().into_owned(),
        ]);
        overlay
            .files
            .push((path, instructions.join("\n\n").into_bytes()));
    }
    if !servers.is_empty() {
        let path = dir.join("mcp.json");
        overlay
            .args
            .extend(["--mcp-config".into(), path.to_string_lossy().into_owned()]);
        let bytes = serde_json::to_vec_pretty(&serde_json::json!({ "mcpServers": servers }))
            .map_err(|_| Error::new(ErrorCode::Invalid, "MCP 声明无法写入叠加层"))?;
        overlay.files.push((path, bytes));
    }
    if !hooks.is_empty() {
        let bytes = serde_json::to_vec_pretty(&serde_json::json!({"hooks": hooks}))
            .map_err(|_| Error::new(ErrorCode::Invalid, "无法生成会话 Hook 配置"))?;
        plugin.push(("hooks/hooks.json".into(), bytes));
    }
    if !plugin.is_empty() {
        let root = dir.join("plugin");
        overlay
            .args
            .extend(["--plugin-dir".into(), root.to_string_lossy().into_owned()]);
        overlay.files.push((
            root.join(".claude-plugin/plugin.json"),
            r#"{"name":"velune-session","version":"0.0.0","description":"Velune 为本次会话装配的资源"}"#
                .as_bytes()
                .to_vec(),
        ));
        for (relative, bytes) in plugin {
            overlay.files.push((root.join(relative), bytes));
        }
    }
    Ok(overlay)
}

fn codex(items: &[&OverlayInput<'_>]) -> Result<Overlay> {
    let mut overlay = Overlay::default();
    let mut instructions = Vec::new();
    for item in items {
        match item.canonical {
            Canonical::Instructions { body } => instructions.push(body.clone()),
            Canonical::Mcp { .. } => {
                let files = match rendered(RuntimeKind::Codex166, item)? {
                    Ok(files) => files,
                    Err(reason) => {
                        overlay.skipped.push((item.id.to_owned(), reason));
                        continue;
                    }
                };
                for file in files {
                    let value: serde_json::Value = serde_json::from_slice(&file.bytes)
                        .map_err(|_| Error::new(ErrorCode::Invalid, "MCP 声明无法写入叠加层"))?;
                    let table = toml_edit::ser::to_document(&value)
                        .map_err(|_| Error::new(ErrorCode::Invalid, "MCP 声明无法写入叠加层"))?
                        .as_table()
                        .clone()
                        .into_inline_table();
                    overlay.args.extend([
                        "-c".into(),
                        format!("mcp_servers.{}={}", file.key.path, table),
                    ]);
                }
            }
            _ => unreachable!("only supported Codex resources reach the renderer"),
        }
        overlay.included.push(item.id.to_owned());
    }
    if !instructions.is_empty() {
        overlay.args.extend([
            "-c".into(),
            format!(
                "developer_instructions={}",
                toml_edit::Value::from(instructions.join("\n\n"))
            ),
        ]);
    }
    Ok(overlay)
}

fn acp(items: &[&OverlayInput<'_>]) -> Result<Overlay> {
    use super::McpTransport;
    use serde_json::json;
    let mut overlay = Overlay::default();
    let pairs = |entries: &std::collections::BTreeMap<String, String>| {
        entries
            .iter()
            .map(|(name, value)| json!({"name":name,"value":value}))
            .collect::<Vec<_>>()
    };
    for item in items {
        let Canonical::Mcp {
            transport,
            timeout_seconds,
        } = item.canonical
        else {
            continue;
        };
        if timeout_seconds.is_some() {
            return Err(Error::new(
                ErrorCode::Unsupported,
                "ACP 不支持按会话设置 MCP 超时，请先移除超时设置",
            ));
        }
        let name = item.name;
        if name == crate::mcp::LOCAL_SERVER_NAME {
            return Err(Error::new(ErrorCode::Invalid, "会话 MCP 与内置服务重名"));
        }
        let server = match transport {
            McpTransport::Stdio {
                command,
                args,
                env,
                cwd: None,
            } => {
                json!({"name":name,"command":command,"args":args,"env":pairs(env)})
            }
            McpTransport::Stdio { cwd: Some(_), .. } => {
                return Err(Error::new(
                    ErrorCode::Unsupported,
                    "ACP 不支持按会话指定 MCP 工作目录",
                ));
            }
            McpTransport::Http { url, headers } => {
                json!({"name":name,"type":"http","url":url,"headers":pairs(headers)})
            }
        };
        overlay.acp_servers.push(server);
        overlay.included.push(item.id.to_owned());
    }
    Ok(overlay)
}

// The launcher only receives a path. Keep instruction text and MCP secrets out of argv.
fn pi(items: &[&OverlayInput<'_>], dir: &Path) -> Result<Overlay> {
    let mut overlay = Overlay::default();
    let mut instructions = Vec::new();
    let mut prompts = Vec::new();
    let mut skills = Vec::new();
    let mut servers = serde_json::Map::new();
    for item in items {
        match item.canonical {
            Canonical::Instructions { body } => instructions.push(body),
            Canonical::Command { .. } => {
                for file in rendered(RuntimeKind::Pi, item)?
                    .map_err(|reason| Error::new(ErrorCode::Invalid, reason))?
                {
                    overlay
                        .files
                        .push((dir.join("prompts").join(file.key.path), file.bytes));
                }
                prompts.push(item.name);
            }
            Canonical::Skill { .. } | Canonical::Mcp { .. } => {
                let files = match rendered(RuntimeKind::Pi, item)? {
                    Ok(files) => files,
                    Err(reason) => {
                        overlay.skipped.push((item.id.to_owned(), reason));
                        continue;
                    }
                };
                if matches!(item.canonical, Canonical::Skill { .. }) {
                    skills.push(item.name);
                    for file in files {
                        overlay
                            .files
                            .push((dir.join("skills").join(file.key.path), file.bytes));
                    }
                } else {
                    for file in files {
                        let server = serde_json::from_slice(&file.bytes).map_err(|_| {
                            Error::new(ErrorCode::Invalid, "MCP 声明无法写入叠加层")
                        })?;
                        servers.insert(file.key.path, server);
                    }
                }
            }
            _ => continue,
        }
        overlay.included.push(item.id.to_owned());
    }
    if !overlay.included.is_empty() {
        let path = dir.join("pi-resources.json");
        let manifest = serde_json::json!({"instructions":instructions, "skills":skills, "prompts":prompts, "servers":servers});
        overlay.files.push((
            path.clone(),
            serde_json::to_vec(&manifest)
                .map_err(|_| Error::new(ErrorCode::Invalid, "无法生成 Pi 会话资源"))?,
        ));
        overlay.args.extend([
            "--session-resources".into(),
            path.to_string_lossy().into_owned(),
        ]);
    }
    Ok(overlay)
}

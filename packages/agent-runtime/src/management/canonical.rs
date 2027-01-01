use super::{layout, *};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt, path::Path, time::Duration};
use velune_conversation::RuntimeKind;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Canonical {
    Instructions {
        body: String,
    },
    Skill {
        files: Vec<SkillFile>,
    },
    Mcp {
        transport: McpTransport,
        timeout_seconds: Option<u32>,
    },
    Subagent {
        description: String,
        instructions: String,
        model: Option<String>,
        tools: Vec<String>,
        #[serde(default)]
        effort: Option<String>,
        #[serde(default)]
        skills: Vec<String>,
        #[serde(default)]
        per_turn: bool,
    },
    Command {
        #[serde(default)]
        description: String,
        #[serde(default)]
        argument_hint: Option<String>,
        body: String,
    },
    PathRule {
        pattern: String,
        body: String,
    },
    OutputStyle {
        body: String,
    },
    CommandPolicy {
        body: String,
    },
    Hook {
        config: CommandHook,
    },
}

pub(crate) const CODEX_EFFORTS: [&str; 7] =
    ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
pub(crate) const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillFile {
    pub path: String,
    pub bytes: Vec<u8>,
    pub executable: bool,
}

pub use velune_conversation::resources::McpTransport;

impl fmt::Debug for Canonical {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Canonical::{:?}([redacted])", self.kind())
    }
}
impl fmt::Debug for SkillFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SkillFile")
            .field("path", &self.path)
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

impl Canonical {
    pub fn kind(&self) -> ResourceKind {
        match self {
            Self::Instructions { .. } => ResourceKind::UserInstructions,
            Self::Skill { .. } => ResourceKind::Skills,
            Self::Mcp { .. } => ResourceKind::McpServers,
            Self::Subagent { .. } => ResourceKind::NativeAgentDefinitions,
            Self::Command { .. } => ResourceKind::Commands,
            Self::PathRule { .. } => ResourceKind::PathRules,
            Self::OutputStyle { .. } => ResourceKind::OutputStyles,
            Self::CommandPolicy { .. } => ResourceKind::CommandPolicies,
            Self::Hook { .. } => ResourceKind::Hooks,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct RenderedFile {
    pub key: ResourceKey,
    pub bytes: Vec<u8>,
    pub executable: Option<bool>,
}
impl fmt::Debug for RenderedFile {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RenderedFile")
            .field("key", &self.key)
            .field("bytes", &"[redacted]")
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rendering {
    Files {
        files: Vec<RenderedFile>,
        notes: Vec<String>,
    },
    Skipped {
        reason: String,
    },
}

pub fn validate_name(name: &str) -> Result<()> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if valid {
        Ok(())
    } else {
        Err(Error::new(
            ErrorCode::Invalid,
            "名称只能含字母、数字、-、_、.，不超过 64 个字符，且不以 . 开头",
        ))
    }
}

pub fn render(runtime: RuntimeKind, name: &str, canonical: &Canonical) -> Result<Rendering> {
    let kind = canonical.kind();
    if let Some(reason) = layout::unsupported_variant(runtime, kind) {
        return Ok(Rendering::Skipped {
            reason: reason.into(),
        });
    }
    let claude = runtime == RuntimeKind::ClaudeCode;
    let codex = matches!(runtime, RuntimeKind::Codex166);
    let key = |path: String| ResourceKey {
        kind,
        scope: ResourceScope::User,
        path,
    };
    let mut notes = Vec::new();
    let files = match canonical {
        Canonical::Instructions { body } => vec![RenderedFile {
            key: key(if claude { "CLAUDE.md" } else { "AGENTS.md" }.into()),
            bytes: body.clone().into_bytes(),
            executable: None,
        }],
        Canonical::Skill { files } => {
            validate_name(name)?;
            skill_files(name, files, &key)?
        }
        Canonical::Mcp {
            transport,
            timeout_seconds,
        } => {
            validate_name(name)?;
            vec![RenderedFile {
                key: key(name.into()),
                bytes: serde_json::to_vec_pretty(&mcp_object(
                    runtime,
                    transport,
                    *timeout_seconds,
                    &mut notes,
                ))
                .map_err(|_| Error::new(ErrorCode::Invalid, "MCP 声明无法序列化"))?,
                executable: None,
            }]
        }
        Canonical::PathRule { pattern, body } => {
            validate_name(name)?;
            let patterns: Vec<_> = pattern
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if patterns.is_empty() || body.trim().is_empty() {
                return Err(Error::new(
                    ErrorCode::Invalid,
                    "请填写文件匹配模式和规则正文",
                ));
            }
            let header = if runtime == RuntimeKind::Devin {
                if patterns.len() != 1 {
                    return Err(Error::new(
                        ErrorCode::Invalid,
                        "Devin 每条规则只接受一个文件匹配模式",
                    ));
                }
                serde_json::json!({"trigger":"glob","globs":patterns[0]})
            } else {
                serde_json::json!({"paths":patterns})
            };
            vec![RenderedFile {
                key: key(format!("{name}.md")),
                bytes: markdown(&header, body)?,
                executable: None,
            }]
        }
        Canonical::OutputStyle { body } => {
            validate_name(name)?;
            style_document(body, None)?;
            vec![RenderedFile {
                key: key(format!("{name}.md")),
                bytes: body.as_bytes().to_vec(),
                executable: None,
            }]
        }
        Canonical::CommandPolicy { body } => {
            validate_name(name)?;
            if body.trim().is_empty() || body.contains('\0') {
                return Err(Error::new(ErrorCode::Invalid, "请填写 Codex 审批规则"));
            }
            vec![RenderedFile {
                key: key(format!("{name}.rules")),
                bytes: body.as_bytes().to_vec(),
                executable: None,
            }]
        }
        Canonical::Hook { config } => {
            validate_name(name)?;
            let (path, bytes) = hooks::render(config)?;
            if codex {
                notes.push("请在 Codex 的 /hooks 中审阅并信任新建或修改过的命令。".into());
            }
            vec![RenderedFile {
                key: key(path),
                bytes,
                executable: None,
            }]
        }
        Canonical::Command {
            description,
            argument_hint,
            body,
        } => {
            validate_name(name)?;
            if body.trim().is_empty() {
                return Err(Error::new(ErrorCode::Invalid, "命令需要正文"));
            }
            vec![RenderedFile {
                key: key(format!("{name}.md")),
                bytes: command_document(description, argument_hint.as_deref(), body)?,
                executable: None,
            }]
        }
        Canonical::Subagent {
            description,
            instructions,
            model,
            tools,
            effort,
            skills,
            per_turn,
        } => {
            validate_name(name)?;
            if description.trim().is_empty() || instructions.trim().is_empty() {
                return Err(Error::new(ErrorCode::Invalid, "子 Agent 需要描述和指令"));
            }
            if *per_turn {
                return Ok(Rendering::Files {
                    files: Vec::new(),
                    notes: vec!["只在经 Velune 网关的轮次中提供，不写入原生定义".into()],
                });
            }
            if runtime == RuntimeKind::Devin {
                if effort.is_some() || !skills.is_empty() {
                    notes.push("Devin 定义不支持推理强度和预载技能，未写入".into());
                }
                let mut fields = serde_json::json!({"name":name,"description":description});
                if let Some(model) = model {
                    fields["model"] = Value::String(model.clone());
                }
                if !tools.is_empty() {
                    fields["allowed-tools"] = serde_json::json!(tools);
                }
                return Ok(Rendering::Files {
                    files: vec![RenderedFile {
                        key: key(format!("{name}.md")),
                        bytes: markdown(&fields, instructions)?,
                        executable: None,
                    }],
                    notes,
                });
            }
            let (harness, accepted): (&str, &[&str]) = if codex {
                ("Codex", &CODEX_EFFORTS)
            } else {
                ("Claude Code", &CLAUDE_EFFORTS)
            };
            let effort = effort.as_deref().filter(|level| {
                let known = accepted.contains(level);
                if !known {
                    notes.push(format!("{harness} 不接受推理强度 {level}，未写入"));
                }
                known
            });
            let (extension, bytes) = if codex {
                if !tools.is_empty() {
                    notes.push("Codex 定义没有对应位置，工具提示未写入".into());
                }
                if !skills.is_empty() {
                    notes.push("Codex 定义没有预载技能的位置，技能未写入".into());
                }
                (
                    "toml",
                    codex_agent(name, description, instructions, model, effort),
                )
            } else {
                (
                    "md",
                    claude_agent(
                        name,
                        description,
                        instructions,
                        model,
                        tools,
                        effort,
                        skills,
                    )?,
                )
            };
            vec![RenderedFile {
                key: key(format!("{name}.{extension}")),
                bytes,
                executable: None,
            }]
        }
    };
    Ok(Rendering::Files { files, notes })
}

fn skill_files(
    name: &str,
    files: &[SkillFile],
    key: &dyn Fn(String) -> ResourceKey,
) -> Result<Vec<RenderedFile>> {
    if !files.iter().any(|file| file.path == "SKILL.md") {
        return Err(Error::new(ErrorCode::Invalid, "技能需要根目录的 SKILL.md"));
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut rendered = Vec::new();
    for file in files {
        let path = Path::new(&file.path);
        if file.path.contains(['\0', '\\'])
            || path
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
            || !seen.insert(file.path.as_str())
        {
            return Err(Error::new(ErrorCode::Invalid, "技能文件路径无效或重复"));
        }
        rendered.push(RenderedFile {
            key: key(format!("{name}/{}", file.path)),
            bytes: file.bytes.clone(),
            executable: Some(file.executable),
        });
    }
    rendered.sort_by_key(|file| file.key.path != format!("{name}/SKILL.md"));
    Ok(rendered)
}

#[derive(Clone, Copy)]
enum NativeMcpTimeout {
    ClaudeMilliseconds,
    CodexSeconds,
    Seconds,
}

impl NativeMcpTimeout {
    fn for_runtime(runtime: RuntimeKind) -> Self {
        match runtime {
            RuntimeKind::ClaudeCode => Self::ClaudeMilliseconds,
            RuntimeKind::Codex166 => Self::CodexSeconds,
            _ => Self::Seconds,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::CodexSeconds => "tool_timeout_sec",
            Self::ClaudeMilliseconds | Self::Seconds => "timeout",
        }
    }

    fn encode(self, seconds: u32) -> u64 {
        let seconds = u64::from(seconds);
        match self {
            Self::ClaudeMilliseconds => Duration::from_secs(seconds).as_millis() as u64,
            Self::CodexSeconds | Self::Seconds => seconds,
        }
    }

    fn decode(self, value: u64) -> Option<u32> {
        let seconds = match self {
            Self::ClaudeMilliseconds => {
                let duration = Duration::from_millis(value);
                duration.as_secs() + u64::from(duration.subsec_millis() != 0)
            }
            Self::CodexSeconds | Self::Seconds => value,
        };
        u32::try_from(seconds).ok()
    }
}

fn mcp_object(
    runtime: RuntimeKind,
    transport: &McpTransport,
    timeout_seconds: Option<u32>,
    notes: &mut Vec<String>,
) -> Value {
    let strings = |map: &BTreeMap<String, String>| {
        Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), Value::String(value.clone())))
                .collect(),
        )
    };
    let mut object = Map::new();
    let claude = runtime == RuntimeKind::ClaudeCode;
    let codex = matches!(runtime, RuntimeKind::Codex166);
    if runtime == RuntimeKind::Devin {
        let kind = match transport {
            McpTransport::Stdio { .. } => "stdio",
            McpTransport::Http { .. } => "http",
        };
        object.insert("transport".into(), kind.into());
    }
    match transport {
        McpTransport::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            if claude {
                object.insert("type".into(), "stdio".into());
            }
            object.insert("command".into(), command.clone().into());
            if !args.is_empty() {
                object.insert("args".into(), args.clone().into());
            }
            if !env.is_empty() {
                object.insert("env".into(), strings(env));
            }
            match cwd {
                Some(_) if claude => {
                    notes.push("Claude Code 的 MCP 声明没有工作目录，未写入".into())
                }
                Some(cwd) => {
                    object.insert("cwd".into(), cwd.clone().into());
                }
                None => {}
            }
        }
        McpTransport::Http { url, headers } => {
            if claude {
                object.insert("type".into(), "http".into());
            }
            object.insert("url".into(), url.clone().into());
            if !headers.is_empty() {
                let field = if codex { "http_headers" } else { "headers" };
                object.insert(field.into(), strings(headers));
            }
        }
    }
    if let Some(seconds) = timeout_seconds {
        let format = NativeMcpTimeout::for_runtime(runtime);
        object.insert(format.key().into(), format.encode(seconds).into());
    }
    Value::Object(object)
}

fn markdown(header: &impl Serialize, body: &str) -> Result<Vec<u8>> {
    let header = serde_yaml_ng::to_string(header)
        .map_err(|_| Error::new(ErrorCode::Invalid, "声明头部无法序列化"))?;
    Ok(format!("---\n{header}---\n\n{}\n", body.trim()).into_bytes())
}

pub(super) fn style_document(source: &str, session_name: Option<&str>) -> Result<Vec<u8>> {
    let (mut header, body) = parse::split_frontmatter(source.trim_start_matches('\u{feff}'))
        .map_err(|_| Error::new(ErrorCode::Invalid, "输出风格头部无效"))?;
    if body.trim().is_empty() || header.contains_key("force-for-plugin") {
        return Err(Error::new(
            ErrorCode::Invalid,
            "请填写输出风格正文，勿指定 force-for-plugin",
        ));
    }
    if let Some(name) = session_name {
        header.insert("name".into(), name.into());
        header.insert("force-for-plugin".into(), true.into());
    }
    markdown(&header, body)
}

fn command_document(description: &str, argument_hint: Option<&str>, body: &str) -> Result<Vec<u8>> {
    let mut header = serde_yaml_ng::Mapping::new();
    if !description.trim().is_empty() {
        header.insert("description".into(), description.into());
    }
    if let Some(hint) = argument_hint.filter(|hint| !hint.trim().is_empty()) {
        header.insert("argument-hint".into(), hint.into());
    }
    let body = body.trim_end();
    if header.is_empty() {
        return Ok(format!("{body}\n").into_bytes());
    }
    let header = serde_yaml_ng::to_string(&header)
        .map_err(|_| Error::new(ErrorCode::Invalid, "命令头部无法序列化"))?;
    Ok(format!("---\n{header}---\n\n{body}\n").into_bytes())
}

fn claude_agent(
    name: &str,
    description: &str,
    instructions: &str,
    model: &Option<String>,
    tools: &[String],
    effort: Option<&str>,
    skills: &[String],
) -> Result<Vec<u8>> {
    let mut header = serde_yaml_ng::Mapping::new();
    header.insert("name".into(), name.into());
    header.insert("description".into(), description.into());
    if !tools.is_empty() {
        header.insert("tools".into(), tools.join(", ").into());
    }
    if let Some(model) = model {
        header.insert("model".into(), model.as_str().into());
    }
    if let Some(effort) = effort {
        header.insert("effort".into(), effort.into());
    }
    if !skills.is_empty() {
        header.insert(
            "skills".into(),
            serde_yaml_ng::Value::Sequence(
                skills.iter().map(|skill| skill.as_str().into()).collect(),
            ),
        );
    }
    let header = serde_yaml_ng::to_string(&header)
        .map_err(|_| Error::new(ErrorCode::Invalid, "子 Agent 头部无法序列化"))?;
    Ok(format!("---\n{header}---\n\n{}\n", instructions.trim_end()).into_bytes())
}

pub(crate) fn codex_agent(
    name: &str,
    description: &str,
    instructions: &str,
    model: &Option<String>,
    effort: Option<&str>,
) -> Vec<u8> {
    let mut document = toml_edit::DocumentMut::new();
    document["name"] = toml_edit::value(name);
    document["description"] = toml_edit::value(description);
    if let Some(model) = model {
        document["model"] = toml_edit::value(model.as_str());
    }
    if let Some(effort) = effort {
        document["model_reasoning_effort"] = toml_edit::value(effort);
    }
    document["developer_instructions"] = toml_edit::value(instructions.trim_end());
    document.to_string().into_bytes()
}

pub fn fingerprint(kind: ResourceKind, bytes: &[u8]) -> String {
    let normalized = if matches!(kind, ResourceKind::McpServers | ResourceKind::Hooks) {
        serde_json::from_slice::<Value>(bytes)
            .ok()
            .map(|value| sorted(&value))
    } else {
        None
    };
    let mut digest = Sha256::new();
    match normalized {
        Some(text) => digest.update(text.as_bytes()),
        None => digest.update(bytes),
    }
    format!("{:x}", digest.finalize())
}

fn sorted(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<_> = map.keys().collect();
            keys.sort();
            let items: Vec<_> = keys
                .into_iter()
                .map(|key| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_default(),
                        sorted(&map[key])
                    )
                })
                .collect();
            format!("{{{}}}", items.join(","))
        }
        Value::Array(items) => {
            let items: Vec<_> = items.iter().map(sorted).collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

/// 没有 frontmatter 的文档整体视为正文。
mod parse;
pub use parse::parse;

use super::*;
pub(super) fn split_frontmatter(
    source: &str,
) -> std::result::Result<(serde_yaml_ng::Mapping, &str), ()> {
    let Some(rest) = source
        .strip_prefix("---\n")
        .or_else(|| source.strip_prefix("---\r\n"))
    else {
        return Ok((serde_yaml_ng::Mapping::new(), source));
    };
    let (header, body) = rest.split_once("\n---").ok_or(())?;
    let header = serde_yaml_ng::from_str(header).map_err(|_| ())?;
    Ok((header, body))
}

pub fn parse(
    runtime: RuntimeKind,
    kind: ResourceKind,
    name: &str,
    files: Vec<SkillFile>,
) -> Result<(Canonical, Vec<String>)> {
    let invalid = |message: &str| Error::new(ErrorCode::Invalid, message.to_owned());
    let text = |file: &SkillFile| {
        String::from_utf8(file.bytes.clone()).map_err(|_| invalid("文件不是有效的 UTF-8 文本"))
    };
    let mut notes = Vec::new();
    let canonical = match kind {
        ResourceKind::UserInstructions => {
            let [file] = files.as_slice() else {
                return Err(invalid("指令应为单个文件"));
            };
            Canonical::Instructions { body: text(file)? }
        }
        ResourceKind::Skills => {
            validate_name(name)?;
            if !files.iter().any(|file| file.path == "SKILL.md") {
                return Err(invalid("技能需要根目录的 SKILL.md"));
            }
            Canonical::Skill { files }
        }
        ResourceKind::McpServers => {
            validate_name(name)?;
            let [file] = files.as_slice() else {
                return Err(invalid("MCP 声明应为单个对象"));
            };
            let Value::Object(mut object) = serde_json::from_slice(&file.bytes)
                .map_err(|_| invalid("MCP 声明不是 JSON 对象"))?
            else {
                return Err(invalid("MCP 声明不是 JSON 对象"));
            };
            let timeout = NativeMcpTimeout::for_runtime(runtime);
            let timeout_seconds = object
                .remove(timeout.key())
                .filter(|v| !v.is_null())
                .map(|v| {
                    v.as_u64()
                        .and_then(|n| timeout.decode(n))
                        .ok_or_else(|| invalid("MCP 超时时间无效。"))
                })
                .transpose()?;
            if runtime == RuntimeKind::Devin
                && matches!(
                    object.get("transport").and_then(Value::as_str),
                    Some("http" | "stdio")
                )
            {
                if object.contains_key("type") && object["type"] != object["transport"] {
                    return Err(invalid("MCP 本地进程和 HTTP 的配置字段不能混用。"));
                }
                let kind = object.remove("transport").unwrap();
                object.insert("type".into(), kind);
            }
            let (transport, ignored) = McpTransport::from_declaration(object).map_err(invalid)?;
            for key in ignored {
                notes.push(format!("字段 {key} 没有对应位置，未导入"));
            }
            Canonical::Mcp {
                transport,
                timeout_seconds,
            }
        }
        ResourceKind::PathRules | ResourceKind::OutputStyles | ResourceKind::CommandPolicies => {
            let [file] = files.as_slice() else {
                return Err(invalid("每条规则或风格应为单个文件"));
            };
            let source = text(file)?;
            let value = match kind {
                ResourceKind::PathRules => {
                    let error = || invalid("此路径规则无法无损导入，请检查匹配模式和触发方式");
                    let (header, body) = split_frontmatter(&source).map_err(|_| error())?;
                    let pattern = if runtime == RuntimeKind::Devin {
                        if header.get("trigger").and_then(|v| v.as_str()) != Some("glob")
                            || header.len() != 2
                        {
                            return Err(error());
                        }
                        header
                            .get("globs")
                            .and_then(|v| v.as_str())
                            .ok_or_else(error)?
                            .to_owned()
                    } else {
                        if header.len() != 1 {
                            return Err(error());
                        }
                        let patterns: Vec<String> = serde_yaml_ng::from_value(
                            header.get("paths").ok_or_else(error)?.clone(),
                        )
                        .map_err(|_| error())?;
                        if patterns
                            .iter()
                            .any(|v| v.contains(['\n', '\r']) || v.trim().is_empty())
                        {
                            return Err(error());
                        }
                        patterns.join("\n")
                    };
                    Canonical::PathRule {
                        pattern,
                        body: body.trim().into(),
                    }
                }
                ResourceKind::OutputStyles => Canonical::OutputStyle { body: source },
                _ => Canonical::CommandPolicy { body: source },
            };
            render(runtime, name, &value)?;
            value
        }
        ResourceKind::Hooks => {
            let [file] = files.as_slice() else {
                return Err(invalid("每次收录一项 Hook"));
            };
            Canonical::Hook {
                config: hooks::parse(&file.path, &file.bytes)?,
            }
        }
        ResourceKind::Commands => {
            validate_name(name)?;
            let [file] = files.as_slice() else {
                return Err(invalid("命令应为单个文件"));
            };
            let source = text(file)?;
            let source = source.strip_prefix('\u{feff}').unwrap_or(&source);
            let (header, body) = split_frontmatter(source)
                .map_err(|_| invalid("命令 frontmatter 未结束或不是有效的 YAML"))?;
            let field = |key: &str| header.get(key).and_then(|value| value.as_str());
            for key in header.keys().filter_map(|key| key.as_str()) {
                if !matches!(key, "description" | "argument-hint") {
                    notes.push(format!("字段 {key} 没有对应位置，未导入"));
                }
            }
            Canonical::Command {
                description: field("description").unwrap_or_default().to_owned(),
                argument_hint: field("argument-hint").map(str::to_owned),
                body: body.trim().to_owned(),
            }
        }
        ResourceKind::NativeAgentDefinitions => {
            validate_name(name)?;
            let [file] = files.as_slice() else {
                return Err(invalid("子 Agent 应为单个文件"));
            };
            let source = text(file)?;
            if matches!(runtime, RuntimeKind::Codex166) {
                let role: CodexRole = toml_edit::de::from_str(&source)
                    .map_err(|_| invalid("子 Agent 定义不是有效的 TOML"))?;
                note_unmapped(role.other, &mut notes);
                Canonical::Subagent {
                    description: role.description,
                    instructions: role.developer_instructions,
                    model: role.model,
                    tools: Vec::new(),
                    effort: role.model_reasoning_effort,
                    skills: Vec::new(),
                    per_turn: false,
                }
            } else {
                let source = source.strip_prefix('\u{feff}').unwrap_or(&source);
                if !source.starts_with("---\n") && !source.starts_with("---\r\n") {
                    return Err(invalid("子 Agent 缺少 frontmatter"));
                }
                let (header, body) = split_frontmatter(source)
                    .map_err(|_| invalid("子 Agent frontmatter 未结束或不是有效的 YAML"))?;
                let field = |key: &str| header.get(key).and_then(|value| value.as_str());
                if runtime == RuntimeKind::Devin {
                    let invalid_role = || invalid("此 Devin 子代理包含无法保留的限制，不能导入");
                    if header.keys().any(|key| {
                        !matches!(
                            key.as_str(),
                            Some("name" | "description" | "model" | "tools" | "allowed-tools")
                        )
                    }) || header.contains_key("tools") && header.contains_key("allowed-tools")
                    {
                        return Err(invalid_role());
                    }
                    let mut tools = Vec::new();
                    if let Some(value) = header.get("allowed-tools").or_else(|| header.get("tools"))
                    {
                        tools =
                            serde_yaml_ng::from_value(value.clone()).map_err(|_| invalid_role())?;
                        if tools.is_empty() || tools.iter().any(|s: &String| s.trim().is_empty()) {
                            return Err(invalid_role());
                        }
                    }
                    return Ok((
                        Canonical::Subagent {
                            description: field("description").ok_or_else(invalid_role)?.into(),
                            instructions: body.trim().into(),
                            model: field("model").map(str::to_owned),
                            tools,
                            effort: None,
                            skills: vec![],
                            per_turn: false,
                        },
                        notes,
                    ));
                }
                let role: MarkdownRole = serde_yaml_ng::from_value(serde_yaml_ng::Value::Mapping(header))
                    .map_err(|_|invalid("子 Agent 的 tools 和 skills 必须是文本列表或逗号分隔的文本。请检查字段类型。"))?;
                note_unmapped(role.other, &mut notes);
                let effort = match role.effort {
                    Some(serde_yaml_ng::Value::String(level)) => Some(level),
                    Some(_) => {
                        notes.push("以数值表示的推理强度没有对应位置，未导入".into());
                        None
                    }
                    None => None,
                };
                Canonical::Subagent {
                    description: role.description,
                    instructions: body.trim().to_owned(),
                    model: role.model,
                    tools: role.tools.items(),
                    effort,
                    skills: role.skills.items(),
                    per_turn: false,
                }
            }
        }
    };
    Ok((canonical, notes))
}

type Unmapped = BTreeMap<String, serde::de::IgnoredAny>;

fn note_unmapped(fields: Unmapped, notes: &mut Vec<String>) {
    for key in fields.into_keys() {
        notes.push(format!("字段 {key} 没有对应位置，未导入"));
    }
}

#[derive(Deserialize)]
struct CodexRole {
    #[serde(rename = "name")]
    _name: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    developer_instructions: String,
    model: Option<String>,
    model_reasoning_effort: Option<String>,
    #[serde(flatten)]
    other: Unmapped,
}

#[derive(Deserialize)]
struct MarkdownRole {
    #[serde(rename = "name")]
    _name: Option<String>,
    #[serde(default)]
    description: String,
    model: Option<String>,
    effort: Option<serde_yaml_ng::Value>,
    #[serde(default)]
    tools: Names,
    #[serde(default)]
    skills: Names,
    #[serde(flatten)]
    other: Unmapped,
}

#[derive(Deserialize, Default)]
#[serde(untagged)]
enum Names {
    List(Vec<String>),
    CommaSeparated(String),
    #[default]
    Empty,
}

impl Names {
    fn items(self) -> Vec<String> {
        match self {
            Self::List(items) => items,
            Self::CommaSeparated(text) => text
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect(),
            Self::Empty => Vec::new(),
        }
    }
}

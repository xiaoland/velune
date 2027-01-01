use super::*;
use std::path::Path;
use velune_conversation::RuntimeKind;

#[derive(Clone, Copy)]
pub(super) enum Format {
    Instructions,
    SkillTree { flat_markdown: bool },
    TomlAgents,
    MarkdownAgents,
    MarkdownCommands,
    Policy,
    JsonMcp,
    TomlMcp,
    Hooks,
}

pub(super) struct Layout {
    pub root: PathBuf,
    pub prefix: String,
    pub candidates: Vec<&'static str>,
    pub format: Format,
}
impl Layout {
    pub fn source_path(&self, path: &str) -> String {
        if self.prefix.is_empty() {
            path.into()
        } else if path.is_empty() {
            self.prefix.clone()
        } else {
            format!("{}/{path}", self.prefix)
        }
    }
    pub fn relative_path<'a>(&self, path: &'a str) -> &'a str {
        if self.prefix.is_empty() {
            path
        } else {
            path.strip_prefix(&self.prefix)
                .unwrap_or(path)
                .trim_start_matches('/')
        }
    }
    pub fn is_mcp(&self) -> bool {
        matches!(self.format, Format::JsonMcp | Format::TomlMcp)
    }
}

pub(super) fn unsupported(config: &Config, kind: ResourceKind) -> Option<&'static str> {
    unsupported_variant(config.runtime, kind)
}

pub fn unsupported_variant(runtime: RuntimeKind, kind: ResourceKind) -> Option<&'static str> {
    match (runtime, kind) {
        (RuntimeKind::Pi | RuntimeKind::DeepSeek, ResourceKind::Hooks) => {
            Some("此代理的扩展没有兼容的命令 Hook 配置")
        }
        (RuntimeKind::Acp, _) => {
            Some("ACP v1 未声明原生持久资源管理协议，无法从启动命令推断资源位置")
        }
        (RuntimeKind::Devin, ResourceKind::Commands) => Some("Devin 没有对应的命令模板"),
        (RuntimeKind::Cohub, _) => {
            Some("Cohub 通过 Space 管理云端资源，暂不支持本地原生资源文件编辑")
        }
        (_, ResourceKind::PathRules)
            if !matches!(runtime, RuntimeKind::ClaudeCode | RuntimeKind::Devin) =>
        {
            Some("路径规则适用于 Claude Code 和 Devin")
        }
        (_, ResourceKind::OutputStyles) if runtime != RuntimeKind::ClaudeCode => {
            Some("输出风格适用于 Claude Code")
        }
        (_, ResourceKind::CommandPolicies) if runtime != RuntimeKind::Codex166 => {
            Some("命令审批规则适用于 Codex")
        }
        (RuntimeKind::DeepSeek, ResourceKind::Commands) => {
            Some("此运行时没有用户自定义斜杠命令的原生位置")
        }
        (RuntimeKind::Pi, ResourceKind::NativeAgentDefinitions) => {
            Some("Pi 1.0.2 没有内置子 Agent 定义格式；扩展提供的定义不在当前管理范围")
        }
        (
            RuntimeKind::DeepSeek,
            ResourceKind::McpServers | ResourceKind::NativeAgentDefinitions,
        ) => Some("DSH 支持此运行能力，但当前管理适配未支持其 Cordis 插件声明与 patch 语义"),
        (
            RuntimeKind::Codex166
            | RuntimeKind::ClaudeCode
            | RuntimeKind::Pi
            | RuntimeKind::Devin
            | RuntimeKind::DeepSeek,
            _,
        ) => None,
    }
}

pub(super) fn resolve(config: &Config, kind: ResourceKind, scope: ResourceScope) -> Result<Layout> {
    if let Some(reason) = unsupported(config, kind) {
        return Err(Error::new(ErrorCode::Unsupported, reason));
    }
    config
        .execution
        .validate()
        .map_err(|_| Error::new(ErrorCode::Invalid, "运行时执行目标无效"))?;
    let mut root = match scope {
        ResourceScope::User => config.agent_dir.as_deref(),
        ResourceScope::Project => config.cwd.as_deref(),
    }
    .filter(|path| config.execution.validate_path(path).is_ok())
    .ok_or_else(|| {
        Error::new(
            ErrorCode::Invalid,
            "此资源范围需要目标机器上的绝对原生配置目录或项目目录",
        )
    })?
    .to_path_buf();
    let family = config.runtime;
    let user = scope == ResourceScope::User;
    let (prefix, candidates, format) = match kind {
        ResourceKind::UserInstructions => {
            let candidates = match family {
                RuntimeKind::Devin => vec!["AGENTS.md"],
                RuntimeKind::ClaudeCode if user => vec!["CLAUDE.md"],
                RuntimeKind::ClaudeCode => {
                    vec!["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"]
                }
                RuntimeKind::Codex166 => {
                    vec!["AGENTS.md", "AGENTS.override.md"]
                }
                RuntimeKind::Pi => vec![
                    "AGENTS.md",
                    "AGENTS.override.md",
                    "AGENTS.MD",
                    "CLAUDE.md",
                    "CLAUDE.MD",
                ],
                RuntimeKind::DeepSeek | RuntimeKind::Acp | RuntimeKind::Cohub if user => {
                    vec!["AGENTS.md"]
                }
                RuntimeKind::DeepSeek | RuntimeKind::Acp | RuntimeKind::Cohub => vec![
                    "AGENTS.md",
                    "CLAUDE.md",
                    "AGENTS.local.md",
                    "CLAUDE.local.md",
                ],
            };
            ("", candidates, Format::Instructions)
        }
        ResourceKind::Skills => {
            let prefix = if user {
                "skills"
            } else {
                match family {
                    RuntimeKind::Codex166 | RuntimeKind::Devin => ".agents/skills",
                    RuntimeKind::ClaudeCode => ".claude/skills",
                    RuntimeKind::Pi => ".pi/skills",
                    RuntimeKind::DeepSeek | RuntimeKind::Acp | RuntimeKind::Cohub => ".dsh/skills",
                }
            };
            (
                prefix,
                vec![],
                Format::SkillTree {
                    flat_markdown: family == RuntimeKind::DeepSeek,
                },
            )
        }
        ResourceKind::Commands => {
            let prefix = match (family, user) {
                (RuntimeKind::Codex166 | RuntimeKind::Pi, true) => "prompts",
                (RuntimeKind::Pi, false) => ".pi/prompts",
                (RuntimeKind::Codex166, false) => {
                    return Err(Error::new(
                        ErrorCode::Unsupported,
                        "Codex 自定义提示词只有用户级位置",
                    ));
                }
                (_, true) => "commands",
                (_, false) => ".claude/commands",
            };
            (prefix, vec![], Format::MarkdownCommands)
        }
        ResourceKind::NativeAgentDefinitions => {
            let prefix = if user {
                "agents"
            } else if matches!(family, RuntimeKind::Codex166) {
                ".codex/agents"
            } else if family == RuntimeKind::Devin {
                ".devin/agents"
            } else {
                ".claude/agents"
            };
            let format = if matches!(family, RuntimeKind::Codex166) {
                Format::TomlAgents
            } else {
                Format::MarkdownAgents
            };
            (prefix, vec![], format)
        }
        ResourceKind::PathRules => (
            match (family, user) {
                (RuntimeKind::Devin, false) => ".devin/rules",
                (RuntimeKind::Devin, true) => {
                    root = match &config.os_home {
                        Some(home) => home.clone(),
                        None => config
                            .execution
                            .file_home(&crate::probe::ProbeBudget::new(
                                std::time::Duration::from_secs(10),
                            ))
                            .map_err(|_| {
                                Error::new(ErrorCode::Invalid, "无法读取 Devin 用户目录")
                            })?,
                    };
                    ".devin/rules"
                }
                (_, true) => "rules",
                (_, false) => ".claude/rules",
            },
            vec![],
            Format::MarkdownCommands,
        ),
        ResourceKind::OutputStyles => (
            if user {
                "output-styles"
            } else {
                ".claude/output-styles"
            },
            vec![],
            Format::MarkdownCommands,
        ),
        ResourceKind::CommandPolicies => (
            if user { "rules" } else { ".codex/rules" },
            vec![],
            Format::Policy,
        ),
        ResourceKind::Hooks => {
            let path = match (family, user) {
                (RuntimeKind::Codex166, true) => "hooks.json",
                (RuntimeKind::Codex166, false) => ".codex/hooks.json",
                (RuntimeKind::ClaudeCode, true) => "settings.json",
                (RuntimeKind::ClaudeCode, false) => ".claude/settings.json",
                (RuntimeKind::Devin, true) => "config.json",
                (RuntimeKind::Devin, false) => ".devin/config.json",
                _ => return Err(Error::new(ErrorCode::Unsupported, "此代理不支持命令 Hook")),
            };
            (path, vec![], Format::Hooks)
        }
        ResourceKind::McpServers => {
            let path = match (family, user) {
                (RuntimeKind::Devin, true) => "mcp_config.json",
                (RuntimeKind::Devin, false) => ".devin/mcp_config.json",
                (RuntimeKind::Codex166, true) => "config.toml",
                (RuntimeKind::Codex166, false) => ".codex/config.toml",
                (RuntimeKind::ClaudeCode, true) => ".claude.json",
                (RuntimeKind::ClaudeCode, false) => ".mcp.json",
                (
                    RuntimeKind::Pi | RuntimeKind::DeepSeek | RuntimeKind::Acp | RuntimeKind::Cohub,
                    true,
                ) => "mcp.json",
                (
                    RuntimeKind::Pi | RuntimeKind::DeepSeek | RuntimeKind::Acp | RuntimeKind::Cohub,
                    false,
                ) => ".pi/mcp.json",
            };
            (
                path,
                vec![],
                if matches!(family, RuntimeKind::Codex166) {
                    Format::TomlMcp
                } else {
                    Format::JsonMcp
                },
            )
        }
    };
    Ok(Layout {
        root,
        prefix: prefix.into(),
        candidates,
        format,
    })
}

pub(super) fn validate_path(layout: &Layout, key: &ResourceKey) -> Result<()> {
    let path = Path::new(&key.path);
    if key.path.is_empty()
        || key.path.contains(['\0', '\\'])
        || path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(Error::new(
            ErrorCode::Invalid,
            "资源标识必须为范围内的相对路径",
        ));
    }
    let accepted = match layout.format {
        Format::Instructions => layout
            .candidates
            .iter()
            .any(|candidate| *candidate == key.path),
        Format::TomlAgents => path.extension().is_some_and(|value| value == "toml"),
        Format::Policy => path.extension().is_some_and(|value| value == "rules"),
        Format::MarkdownAgents | Format::MarkdownCommands => {
            path.extension().is_some_and(|value| value == "md")
        }
        Format::SkillTree { .. } => true,
        Format::JsonMcp | Format::TomlMcp | Format::Hooks => true,
    };
    if !accepted {
        return Err(Error::new(
            ErrorCode::Unsupported,
            "该路径不属于此类原生资源的可管理入口",
        ));
    }
    Ok(())
}

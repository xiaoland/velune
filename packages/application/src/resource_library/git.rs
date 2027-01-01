//! A Git library is data. Read committed blobs, never the working tree, filters or scripts.
use super::{
    ResourceTemplate, ResourceTemplateContent as Content, TemplateMcpTransport, TemplateSkillFile,
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
};
use velune_agent_runtime::management::validate_name;

const ROOT: &str = "velune/v1/";
const MAX_BYTES: usize = 16 * 1024 * 1024;
const GIT_FAILURE: &str = "无法读取 Git 提交，请选择已完整检出的本地仓库。";
const TOO_LARGE: &str = "资源库超过 16 MiB 或 2048 个文件。";

fn git(root: &Path) -> Command {
    let mut cmd = velune_process::command("git");
    cmd.current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(["--no-pager", "-c", "core.fsmonitor=false"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    cmd
}

fn output(root: &Path, args: &[&str], limit: usize) -> Result<Vec<u8>, String> {
    let mut child = git(root).args(args).spawn().map_err(|_| GIT_FAILURE)?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes);
    let status = child.wait().map_err(|_| GIT_FAILURE)?;
    if bytes.len() > limit {
        return Err(TOO_LARGE.into());
    }
    if read.is_err() || !status.success() {
        return Err(GIT_FAILURE.into());
    }
    Ok(bytes)
}

pub fn read_git_library(root: &Path) -> Result<(String, Vec<ResourceTemplate>), String> {
    // Don't silently adopt a parent repository when a user picks a subdirectory.
    if !root.join(".git").exists() {
        return Err(GIT_FAILURE.into());
    }
    let head = output(root, &["rev-parse", "--verify", "HEAD^{commit}"], 128)?;
    let commit = std::str::from_utf8(&head).map_err(|_| GIT_FAILURE)?.trim();
    let tree = output(root, &["ls-tree", "-rlz", commit, "--", ROOT], 1024 * 1024)?;
    if tree.is_empty() {
        return Err("此提交没有 velune/v1/ 资源。".into());
    }
    let mut entries = Vec::new();
    let mut budget = MAX_BYTES;
    for row in tree.split(|&b| b == 0).filter(|row| !row.is_empty()) {
        let row = std::str::from_utf8(row).map_err(|_| "资源路径需要使用 UTF-8。")?;
        let (meta, path) = row.split_once('\t').ok_or(GIT_FAILURE)?;
        let path = path.strip_prefix(ROOT).ok_or(GIT_FAILURE)?;
        let parts = meta.split_whitespace().collect::<Vec<_>>();
        let [mode @ ("100644" | "100755"), "blob", oid, size] = parts.as_slice() else {
            return Err(format!("不接受符号链接或子模块：{path}"));
        };
        if path.contains(['\\', '\r', '\n', '\t'])
            || path
                .split('/')
                .any(|s| matches!(s, "" | "." | ".." | ".git"))
        {
            return Err("资源路径无效。".into());
        }
        let size = size.parse::<usize>().map_err(|_| GIT_FAILURE)?;
        budget = budget.checked_sub(size).ok_or(TOO_LARGE)?;
        if entries.len() >= 2048 {
            return Err(TOO_LARGE.into());
        }
        entries.push((path, *mode == "100755", *oid, size));
    }
    let mut child = git(root)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|_| GIT_FAILURE)?;
    let mut blobs = BTreeMap::new();
    let result = (|| -> std::io::Result<()> {
        let mut input = child.stdin.take().unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        for (path, executable, oid, size) in entries {
            writeln!(input, "{oid}")?;
            let mut header = String::new();
            reader.read_line(&mut header)?;
            if header != format!("{oid} blob {size}\n") {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            let mut bytes = vec![0; size + 1];
            reader.read_exact(&mut bytes)?;
            if bytes.pop() != Some(b'\n') {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            blobs.insert(path, (bytes, executable));
        }
        Ok(())
    })();
    if !child.wait().map_err(|_| GIT_FAILURE)?.success() || result.is_err() {
        return Err(GIT_FAILURE.into());
    }
    Ok((commit.to_owned(), parse(blobs)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Role {
    description: String,
    instructions: String,
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    skills: Vec<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Server {
    Local(LocalServer),
    Remote(RemoteServer),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalServer {
    command: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteServer {
    url: String,
}

fn parse(files: BTreeMap<&str, (Vec<u8>, bool)>) -> Result<Vec<ResourceTemplate>, String> {
    let mut items = Vec::new();
    let mut skills = BTreeMap::<&str, Vec<TemplateSkillFile>>::new();
    for (path, (bytes, executable)) in files {
        let invalid = || format!("无效的资源文件：{path}");
        let (folder, file) = path.split_once('/').ok_or_else(invalid)?;
        if folder == "skills" {
            let (name, part) = file.split_once('/').ok_or_else(invalid)?;
            skills.entry(name).or_default().push(TemplateSkillFile {
                path: part.to_owned(),
                bytes,
                executable,
            });
            continue;
        }
        let (name, extension) = file.rsplit_once('.').ok_or_else(invalid)?;
        let content = match (folder, extension) {
            ("instructions", "md") => Content::Instructions {
                body: String::from_utf8(bytes).map_err(|_| invalid())?,
            },
            ("rules", "json") => {
                #[derive(serde::Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Rule {
                    pattern: String,
                    body: String,
                }
                let Rule { pattern, body } =
                    serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                if pattern.trim().is_empty() || body.trim().is_empty() {
                    return Err(invalid());
                }
                Content::PathRule { pattern, body }
            }
            ("output-styles", "md") => Content::OutputStyle {
                body: String::from_utf8(bytes).map_err(|_| invalid())?,
            },
            ("policies", "rules") => Content::CommandPolicy {
                body: String::from_utf8(bytes).map_err(|_| invalid())?,
            },
            ("hooks", "json") => {
                let config: velune_application_api::CommandHook =
                    serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                config
                    .validate()
                    .map_err(|reason| format!("{path}：{reason}"))?;
                Content::Hook { config }
            }
            ("commands", "md") => Content::Command {
                description: String::new(),
                argument_hint: None,
                body: String::from_utf8(bytes).map_err(|_| invalid())?,
            },
            ("roles", "json") => {
                let role: Role = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
                Content::Subagent {
                    description: role.description,
                    instructions: role.instructions,
                    tools: role.tools,
                    skills: role.skills,
                    model: None,
                    velune_model: None,
                    effort: None,
                }
            }
            ("mcp", "json") => {
                let transport = match serde_json::from_slice(&bytes).map_err(|_| invalid())? {
                    Server::Local(s) if !s.command.trim().is_empty() => {
                        TemplateMcpTransport::Stdio {
                            command: s.command,
                            args: s.args,
                            env: BTreeMap::new(),
                            cwd: None,
                        }
                    }
                    Server::Remote(s) if !s.url.trim().is_empty() => TemplateMcpTransport::Http {
                        url: s.url,
                        headers: BTreeMap::new(),
                    },
                    _ => return Err(invalid()),
                };
                Content::Mcp {
                    transport,
                    timeout_seconds: None,
                }
            }
            _ => return Err(invalid()),
        };
        items.push(template(name, content)?);
    }
    for (name, files) in skills {
        if !files.iter().any(|file| file.path == "SKILL.md") {
            return Err(format!("技能缺少 SKILL.md：{name}"));
        }
        items.push(template(name, Content::Skill { files })?);
    }
    Ok(items)
}

fn template(name: &str, content: Content) -> Result<ResourceTemplate, String> {
    validate_name(name).map_err(|_| format!("资源名称无效：{name}"))?;
    Ok(ResourceTemplate {
        id: String::new(),
        origin: None,
        name: name.into(),
        content,
    })
}

#[cfg(test)]
mod tests;

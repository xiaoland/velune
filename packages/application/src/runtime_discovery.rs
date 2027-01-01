use crate::{Error, RuntimeDiscoveryHint, RuntimeDiscoveryProbe};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use velune_agent_runtime::version::ANTIGRAVITY_FAMILY;
use velune_agent_runtime::{
    execution::{ExecutionTarget, RuntimeEnvironmentSettings},
    probe::ProbeBudget,
};

const FAMILIES: &[(&str, &str, &str, &str)] = &[
    ("pi", "pi", "PI_CODING_AGENT_DIR", ".pi/agent"),
    ("codex", "codex", "CODEX_HOME", ".codex"),
    ("claude-code", "claude", "CLAUDE_CONFIG_DIR", ".claude"),
    ("deepseek-harness", "dsh", "DSH_HOME", ".dsh"),
    ("devin", "devin", "XDG_CONFIG_HOME", ".config"),
    (ANTIGRAVITY_FAMILY, "agy", "GEMINI_HOME", ".gemini"),
];
const MAX_CANDIDATES: usize = 32;

pub(crate) fn hints(
    user_home: &str,
    overrides: BTreeMap<String, String>,
) -> Result<Vec<RuntimeDiscoveryHint>, Error> {
    if !Path::new(user_home).is_absolute() || user_home.contains('\0') {
        return Err(Error::invalid_message("用户目录必须为绝对路径".into()));
    }
    let home = Path::new(user_home);
    let directory = |variable: &str, default: &[&str]| -> Result<PathBuf, Error> {
        let path = match overrides.get(variable).filter(|v| !v.is_empty()) {
            Some(value) => PathBuf::from(value),
            None => default
                .iter()
                .fold(home.to_path_buf(), |path, part| path.join(part)),
        };
        if !path.is_absolute() || path.to_string_lossy().contains('\0') {
            return Err(Error::invalid_message(
                "运行时目录覆盖必须为绝对路径".into(),
            ));
        }
        Ok(path)
    };
    let local = directory("LOCALAPPDATA", &["AppData", "Local"])?;
    let roaming = directory("APPDATA", &["AppData", "Roaming"])?;
    FAMILIES
        .iter()
        .copied()
        .map(|(family, command, variable, relative)| {
            let mut agent_directory = directory(variable, &[relative])?;
            if family == "devin" {
                agent_directory.push("devin");
            }
            let bundled = Bundled {
                home,
                local: &local,
                roaming: &roaming,
                agent_directory: &agent_directory,
            };
            Ok(RuntimeDiscoveryHint {
                family_id: family.into(),
                command: command.into(),
                directory_exists: agent_directory.is_dir(),
                bundled_binaries: bundled.binaries(family),
                agent_directory: agent_directory.to_string_lossy().into_owned(),
            })
        })
        .collect()
}

struct Bundled<'a> {
    home: &'a Path,
    local: &'a Path,
    roaming: &'a Path,
    agent_directory: &'a Path,
}

const EDITOR_EXTENSIONS: &[&str] = &[".vscode", ".vscode-insiders", ".cursor"];

impl Bundled<'_> {
    fn binaries(&self, family: &str) -> Vec<String> {
        let executable = |name: &str| {
            if cfg!(windows) {
                format!("{name}.exe")
            } else {
                name.to_owned()
            }
        };
        let platform = match (
            cfg!(windows),
            cfg!(target_os = "macos"),
            cfg!(target_arch = "aarch64"),
        ) {
            (true, _, false) => Some("windows-x86_64"),
            (true, _, true) => Some("windows-aarch64"),
            (_, true, true) => Some("macos-aarch64"),
            (_, true, false) => Some("macos-x86_64"),
            _ => None,
        };
        let mut found = Vec::new();
        match family {
            "codex" => {
                let codex = executable("codex");
                found.extend(each(
                    &self.agent_directory.join("packages/standalone/releases"),
                    "",
                    &["bin", &codex],
                ));
                if let Some(platform) = platform {
                    for editor in EDITOR_EXTENSIONS {
                        found.extend(each(
                            &self.home.join(editor).join("extensions"),
                            "openai.chatgpt-",
                            &["bin", platform, &codex],
                        ));
                    }
                }
                if cfg!(windows) {
                    let bin = self.local.join("OpenAI").join("Codex").join("bin");
                    found.extend(each(&bin, "", &[&codex]));
                    found.extend(file(bin.join(&codex)));
                }
                if cfg!(target_os = "macos") {
                    for applications in
                        [Path::new("/Applications"), &self.home.join("Applications")]
                    {
                        found.extend(file(
                            applications.join("ChatGPT.app/Contents/Resources/codex-cli/bin/codex"),
                        ));
                    }
                }
            }
            "claude-code" => {
                let claude = executable("claude");
                for editor in EDITOR_EXTENSIONS {
                    found.extend(each(
                        &self.home.join(editor).join("extensions"),
                        "anthropic.claude-code-",
                        &["resources", "native-binary", &claude],
                    ));
                }
                if cfg!(windows) {
                    found.extend(each(
                        &self.roaming.join("Claude").join("claude-code"),
                        "",
                        &[&claude],
                    ));
                }
            }
            ANTIGRAVITY_FAMILY => {
                let bin = if cfg!(windows) {
                    self.local.join("agy/bin")
                } else {
                    self.home.join(".local/bin")
                };
                found.extend(file(bin.join(executable("agy"))));
            }
            _ => {}
        }
        found.dedup();
        found
    }
}

fn each(parent: &Path, prefix: &str, suffix: &[&str]) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name.starts_with(prefix) && !name.starts_with('.'))
        .collect();
    names.sort_by(|a, b| b.cmp(a));
    names
        .into_iter()
        .filter_map(|name| {
            file(
                suffix
                    .iter()
                    .fold(parent.join(name), |path, part| path.join(part)),
            )
        })
        .collect()
}

fn file(path: PathBuf) -> Option<String> {
    path.is_file().then(|| path.to_string_lossy().into_owned())
}

pub(crate) fn search_environment(
    target: &ExecutionTarget,
    settings: &RuntimeEnvironmentSettings,
    budget: &ProbeBudget,
) -> Result<Vec<RuntimeDiscoveryProbe>, Error> {
    if target.is_local() {
        return search_local();
    }
    let command =
        target.python_helper("harness_discovery.py", include_str!("harness_discovery.py"));
    let input = serde_json::to_vec(&(FAMILIES, MAX_CANDIDATES))?;
    let output = target
        .probe_output_with_settings(command, Some(input), None, settings, budget)
        .map_err(|error| Error::context("扫描运行环境", error))?;
    Ok(serde_json::from_slice(&output)?)
}

fn search_local() -> Result<Vec<RuntimeDiscoveryProbe>, Error> {
    let home = std::env::home_dir().ok_or_else(|| Error::invalid("找不到用户目录"))?;
    let home_text = home
        .to_str()
        .ok_or_else(|| Error::invalid("用户目录必须为 UTF-8"))?;
    let overrides = FAMILIES
        .iter()
        .map(|(_, _, variable, _)| *variable)
        .chain(["LOCALAPPDATA", "APPDATA"])
        .filter_map(|key| std::env::var(key).ok().map(|value| (key.to_owned(), value)))
        .collect();
    let hints = hints(home_text, overrides)?;
    let path = local_search_paths(&home);
    let node = path
        .iter()
        .find_map(|directory| local_binary(directory, "node", ""));
    let node = node.as_deref().and_then(Path::to_str).unwrap_or_default();
    let mut seen = std::collections::HashSet::new();
    let mut probes = Vec::new();
    for hint in hints {
        let binaries = path
            .iter()
            .filter_map(|directory| local_binary(directory, &hint.command, &hint.family_id))
            .chain(hint.bundled_binaries.into_iter().map(PathBuf::from));
        for binary in binaries {
            let canonical = binary.canonicalize().unwrap_or_else(|_| binary.clone());
            if let Some(binary) = binary.to_str()
                && seen.insert((hint.family_id.clone(), canonical))
            {
                probes.push(RuntimeDiscoveryProbe {
                    family_id: hint.family_id.clone(),
                    binary: binary.into(),
                    node_binary: node.into(),
                    agent_directory: hint.agent_directory.clone(),
                });
                if probes.len() == MAX_CANDIDATES {
                    return Ok(probes);
                }
            }
        }
    }
    Ok(probes)
}

fn local_search_paths(home: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let budget = ProbeBudget::new(std::time::Duration::from_secs(2));
    if let Ok(Some(path)) = login_shell_path(None, &RuntimeEnvironmentSettings::default(), &budget)
    {
        paths.extend(path);
    }
    if let Some(path) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&path));
    }
    if cfg!(windows) {
        for (variable, relative) in [
            ("LOCALAPPDATA", "pnpm"),
            ("APPDATA", "npm"),
            ("LOCALAPPDATA", "Programs/OpenAI/Codex/bin"),
        ] {
            if let Some(root) = std::env::var_os(variable) {
                paths.push(PathBuf::from(root).join(relative));
            }
        }
    } else {
        paths.extend(["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"].map(PathBuf::from));
        paths.push(home.join(".local/bin"));
    }
    paths.retain(|path| path.is_absolute());
    paths
}

#[cfg(windows)]
pub(crate) fn local_binary(directory: &Path, command: &str, family: &str) -> Option<PathBuf> {
    if family == "pi" {
        use std::io::Read;
        let path = directory.join(command);
        let mut prefix = [0; 9];
        std::fs::File::open(&path)
            .ok()?
            .read_exact(&mut prefix)
            .ok()?;
        return (&prefix == b"#!/bin/sh").then_some(path);
    }
    [format!("{command}.exe"), format!("{command}.cmd")]
        .into_iter()
        .map(|name| directory.join(name))
        .find(|path| path.is_file())
}

#[cfg(not(windows))]
pub(crate) fn local_binary(directory: &Path, command: &str, _family: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let path = directory.join(command);
    let metadata = path.metadata().ok()?;
    (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(path)
}

pub(crate) fn login_shell_path(
    home: Option<&Path>,
    settings: &RuntimeEnvironmentSettings,
    budget: &ProbeBudget,
) -> Result<Option<Vec<PathBuf>>, velune_agent_runtime::execution::Error> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }
    let Some(shell) = std::env::var_os("SHELL").filter(|path| Path::new(path).is_absolute()) else {
        return Ok(None);
    };
    let mut command = velune_process::command(shell);
    command.args(["-ilc", r#"printf '\036%s\036' "$PATH""#]);
    let output =
        ExecutionTarget::Local.probe_output_with_settings(command, None, home, settings, budget)?;
    let path = std::str::from_utf8(&output)
        .ok()
        .and_then(|text| text.split('\x1e').nth(1))
        .ok_or_else(|| velune_agent_runtime::execution::Error::Execution {
            code: "path_probe_failed",
            detail: "PATH".into(),
        })?;
    Ok(Some(
        std::env::split_paths(path)
            .filter(|path| path.is_absolute())
            .collect(),
    ))
}

pub(crate) fn local_executable_directories(
    home: Option<&Path>,
    settings: &RuntimeEnvironmentSettings,
    budget: &ProbeBudget,
) -> Result<Vec<PathBuf>, velune_agent_runtime::execution::Error> {
    Ok(
        login_shell_path(home, settings, budget)?.unwrap_or_else(|| {
            std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default()
        }),
    )
}

pub(crate) fn local_executables_in<'a>(
    directories: &'a [PathBuf],
    command: &'a str,
    family: &'a str,
) -> impl Iterator<Item = PathBuf> + 'a {
    let mut seen = std::collections::HashSet::new();
    directories
        .iter()
        .filter(move |directory| directory.is_absolute() && seen.insert(*directory))
        .filter_map(move |directory| local_binary(directory, command, family))
}

pub(crate) fn executable_candidates(
    target: &ExecutionTarget,
    settings: &RuntimeEnvironmentSettings,
    home: Option<&Path>,
    command: &str,
    family: &str,
    first_only: bool,
    budget: &ProbeBudget,
) -> Result<Vec<PathBuf>, velune_agent_runtime::execution::Error> {
    if !target.is_local() {
        let helper =
            target.python_helper("harness_discovery.py", include_str!("harness_discovery.py"));
        let input = serde_json::to_vec(&serde_json::json!({
            "command": command, "firstOnly": first_only
        }))
        .expect("serializable discovery parameters");
        let output =
            target.probe_output_with_settings(helper, Some(input), home, settings, budget)?;
        return serde_json::from_slice(&output).map_err(|error| {
            velune_agent_runtime::execution::Error::Execution {
                code: "path_probe_failed",
                detail: error.to_string(),
            }
        });
    }
    let mut directories = local_executable_directories(home, settings, budget)?;
    let home = if first_only {
        None
    } else {
        home.map(Path::to_owned).or_else(std::env::home_dir)
    };
    if let Some(home) = &home {
        directories.extend(local_search_paths(home));
    }
    let mut paths: Vec<_> = local_executables_in(&directories, command, family)
        .take(if first_only { 1 } else { MAX_CANDIDATES })
        .collect();
    if let Some(home) = home
        && command != "node"
        && paths.len() < MAX_CANDIDATES
    {
        let overrides = ["LOCALAPPDATA", "APPDATA", "CODEX_HOME", "CLAUDE_CONFIG_DIR"]
            .into_iter()
            .filter_map(|key| std::env::var(key).ok().map(|value| (key.to_owned(), value)))
            .collect();
        if let Ok(hints) = hints(&home.to_string_lossy(), overrides)
            && let Some(hint) = hints.into_iter().find(|hint| hint.family_id == family)
        {
            for candidate in hint.bundled_binaries.into_iter().map(PathBuf::from) {
                if !paths.contains(&candidate) {
                    paths.push(candidate);
                }
            }
            paths.truncate(MAX_CANDIDATES);
        }
    }
    Ok(paths)
}

//! Native settings share a file with unrelated configuration. Address only one
//! event/matcher group. Reject ambiguous groups rather than choosing by array index.
use super::{layout::Layout, *};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

fn invalid() -> Error {
    Error::new(
        ErrorCode::Invalid,
        "无法无损处理这项 Hook，请检查原生配置中的事件、匹配条件和命令",
    )
}

fn validate(hook: &CommandHook) -> Result<()> {
    hook.validate()
        .map_err(|message| Error::new(ErrorCode::Invalid, message))
}

fn slot(event: &str, matcher: Option<&str>) -> String {
    match matcher {
        None | Some("") => event.into(),
        Some(m) if m.len() < 36 && validate_name(m).is_ok() => format!("{event}.{m}"),
        Some(m) => format!(
            "{event}-{}",
            &fingerprint(ResourceKind::Hooks, json!(m).to_string().as_bytes())[..24]
        ),
    }
}

pub(super) fn group(hook: &CommandHook) -> Result<Value> {
    validate(hook)?;
    let mut handler = json!({"type":"command","command":hook.command});
    if let Some(timeout) = hook.timeout_seconds {
        handler["timeout"] = timeout.into();
    }
    let mut group = json!({"hooks":[handler]});
    if let Some(matcher) = &hook.matcher {
        group["matcher"] = matcher.clone().into();
    }
    Ok(group)
}

pub(super) fn render(hook: &CommandHook) -> Result<(String, Vec<u8>)> {
    Ok((
        slot(&hook.event, hook.matcher.as_deref()),
        serde_json::to_vec_pretty(&group(hook)?).map_err(|_| invalid())?,
    ))
}

// The round trip must retain every option. In particular, never turn an
// asynchronous, conditional or prompt hook into a synchronous shell command.
fn decode(event: &str, value: &Value) -> Result<CommandHook> {
    let handler = &value["hooks"][0];
    let hook = CommandHook {
        event: event.into(),
        matcher: value["matcher"].as_str().map(str::to_owned),
        command: handler["command"].as_str().ok_or_else(invalid)?.into(),
        timeout_seconds: handler["timeout"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok()),
    };
    if group(&hook)? != *value {
        return Err(invalid());
    }
    Ok(hook)
}

pub(super) fn parse(path: &str, bytes: &[u8]) -> Result<CommandHook> {
    let event = path.split(['.', '-']).next().ok_or_else(invalid)?;
    let hook = decode(
        event,
        &serde_json::from_slice(bytes).map_err(|_| invalid())?,
    )?;
    if slot(event, hook.matcher.as_deref()) != path {
        return Err(invalid());
    }
    Ok(hook)
}

struct Source {
    node: fs::NodeInfo,
    root: Value,
    slots: BTreeMap<String, (String, usize)>,
    ambiguous: BTreeSet<String>,
}

fn load(config: &Config, layout: &Layout) -> Result<Source> {
    let node = fs::inspect(&config.execution, &layout.root, &layout.prefix)?;
    let (node, root) = if matches!(node.state, EntryState::Missing) {
        (node, json!({}))
    } else {
        let (node, bytes) = fs::read(&config.execution, &layout.root, &layout.prefix)?;
        (node, serde_json::from_slice(&bytes).map_err(|_| invalid())?)
    };
    let mut slots = BTreeMap::new();
    let mut ambiguous = BTreeSet::new();
    if let Some(hooks) = root.as_object().ok_or_else(invalid)?.get("hooks") {
        for (event, groups) in hooks.as_object().ok_or_else(invalid)? {
            if !CommandHook::EVENTS.contains(&event.as_str()) {
                continue;
            }
            for (index, entry) in groups.as_array().ok_or_else(invalid)?.iter().enumerate() {
                let matcher = entry
                    .as_object()
                    .ok_or_else(invalid)?
                    .get("matcher")
                    .map(|m| m.as_str().ok_or_else(invalid))
                    .transpose()?;
                let path = slot(event, matcher);
                if slots.insert(path.clone(), (event.clone(), index)).is_some() {
                    ambiguous.insert(path);
                }
            }
        }
    }
    Ok(Source {
        node,
        root,
        slots,
        ambiguous,
    })
}

impl Source {
    fn selected(&self, path: &str) -> Result<Option<(&str, usize, &Value)>> {
        if self.ambiguous.contains(path) {
            return Err(Error::new(
                ErrorCode::Conflict,
                "同一事件和匹配条件下存在多个 Hook 组，请在原生配置中核对",
            ));
        }
        Ok(self
            .slots
            .get(path)
            .map(|(event, i)| (event.as_str(), *i, &self.root["hooks"][event][*i])))
    }

    fn entry(&self, config: &Config, layout: &Layout, key: &ResourceKey, bytes: &[u8]) -> Entry {
        Entry {
            key: key.clone(),
            absolute_path: config
                .execution
                .join_path(&layout.root, Path::new(&layout.prefix))
                .to_string_lossy()
                .into_owned(),
            node: Node::File,
            revision: Some(fingerprint(ResourceKind::Hooks, bytes)),
            state: EntryState::Present,
            access: self.node.access.clone(),
            size: bytes.len() as u64,
        }
    }
}

pub(super) fn catalog(config: &Config, layout: &Layout, scope: ResourceScope) -> Result<Catalog> {
    let source = load(config, layout)?;
    let mut entries = vec![];
    for path in source.slots.keys() {
        let Ok(Some((event, _, value))) = source.selected(path) else {
            continue;
        };
        if decode(event, value).is_err() {
            continue;
        }
        let bytes = serde_json::to_vec_pretty(value).map_err(|_| invalid())?;
        let key = ResourceKey {
            kind: ResourceKind::Hooks,
            scope,
            path: path.clone(),
        };
        entries.push(source.entry(config, layout, &key, &bytes));
    }
    Ok(Catalog {
        support: Support::Supported,
        entries,
    })
}

pub(super) fn read(config: &Config, layout: &Layout, key: &ResourceKey) -> Result<Document> {
    let source = load(config, layout)?;
    let (_, _, value) = source
        .selected(&key.path)?
        .ok_or_else(|| Error::new(ErrorCode::Missing, "原生 Hook 不存在"))?;
    let bytes = serde_json::to_vec_pretty(value).map_err(|_| invalid())?;
    parse(&key.path, &bytes)?;
    Ok(Document {
        entry: source.entry(config, layout, key, &bytes),
        bytes,
        executable: false,
    })
}

pub(super) fn write(
    config: &Config,
    layout: &Layout,
    key: &ResourceKey,
    expected: &ExpectedRevision,
    bytes: &[u8],
    executable: Option<bool>,
) -> Result<Document> {
    if executable == Some(true) {
        return Err(invalid());
    }
    let hook = parse(&key.path, bytes)?;
    let value = group(&hook)?;
    let bytes = serde_json::to_vec_pretty(&value).map_err(|_| invalid())?;
    let source = mutate(config, layout, key, expected, Some((hook.event, value)))?;
    Ok(Document {
        entry: source.entry(config, layout, key, &bytes),
        bytes,
        executable: false,
    })
}

pub(super) fn delete(
    config: &Config,
    layout: &Layout,
    key: &ResourceKey,
    expected: &ExpectedRevision,
) -> Result<()> {
    mutate(config, layout, key, expected, None).map(|_| ())
}

fn mutate(
    config: &Config,
    layout: &Layout,
    key: &ResourceKey,
    expected: &ExpectedRevision,
    replacement: Option<(String, Value)>,
) -> Result<Source> {
    let mut source = load(config, layout)?;
    let current = source.selected(&key.path)?;
    let existing = match current {
        Some((event, index, value)) => {
            decode(event, value)?;
            let bytes = serde_json::to_vec_pretty(value).map_err(|_| invalid())?;
            Some((
                event.to_owned(),
                index,
                ExpectedRevision::Match(fingerprint(key.kind, &bytes)),
            ))
        }
        None => None,
    };
    if existing
        .as_ref()
        .map(|v| &v.2)
        .unwrap_or(&ExpectedRevision::Missing)
        != expected
    {
        return Err(Error::new(
            ErrorCode::Conflict,
            "原生 Hook 已变化，请重新读取",
        ));
    }
    let hooks = &mut source.root["hooks"];
    match (existing, replacement) {
        (Some((event, i, _)), Some((_, value))) => hooks[event][i] = value,
        (None, Some((event, value))) => {
            if hooks.get(&event).is_none() {
                hooks[&event] = json!([]);
            }
            hooks[event].as_array_mut().ok_or_else(invalid)?.push(value);
        }
        (Some((event, i, _)), None) => {
            let groups = hooks[&event].as_array_mut().ok_or_else(invalid)?;
            groups.remove(i);
            if groups.is_empty() {
                hooks.as_object_mut().ok_or_else(invalid)?.remove(&event);
            }
        }
        (None, None) => return Err(Error::new(ErrorCode::Missing, "原生 Hook 不存在")),
    }
    // Compare the selected group's revision above, then the whole file on disk.
    // A second change in a shared file must not overwrite a concurrent edit.
    let expected = source
        .node
        .revision
        .clone()
        .map_or(ExpectedRevision::Missing, ExpectedRevision::Match);
    let bytes = serde_json::to_vec_pretty(&source.root).map_err(|_| invalid())?;
    source.node = fs::write(
        &config.execution,
        &layout.root,
        &layout.prefix,
        &expected,
        &bytes,
        None,
    )?;
    Ok(source)
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_test_support::TempRoot;

    fn hook(command: &str) -> CommandHook {
        CommandHook {
            event: "PreToolUse".into(),
            matcher: Some("Bash".into()),
            command: command.into(),
            timeout_seconds: Some(5),
        }
    }

    #[test]
    fn hook_creates_missing_settings_and_survives_json_reformatting() {
        let home = TempRoot::new("hook");
        let config = Config {
            runtime: RuntimeKind::ClaudeCode,
            execution: Default::default(),
            os_home: None,
            agent_dir: Some(home.path().into()),
            cwd: None,
        };
        let file = home.path().join("settings.json");
        let (path, bytes) = render(&hook("review")).unwrap();
        let key = ResourceKey {
            kind: ResourceKind::Hooks,
            path,
            scope: ResourceScope::User,
        };
        let saved =
            super::super::write(&config, &key, &ExpectedRevision::Missing, &bytes, None).unwrap();
        let created: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            created["hooks"]["PreToolUse"],
            json!([group(&hook("review")).unwrap()])
        );
        std::fs::write(&file, r#"{"keep":true,"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"timeout":5,"command":"review","type":"command"}]}]}}"#).unwrap();
        super::super::delete(
            &config,
            &key,
            &ExpectedRevision::Match(saved.entry.revision.unwrap()),
        )
        .unwrap();
        let remaining: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(remaining, json!({"keep":true,"hooks":{}}));
    }

    #[test]
    fn hook_updates_keep_other_groups_and_reject_concurrent_edits() {
        for (runtime, path) in [
            (RuntimeKind::ClaudeCode, "settings.json"),
            (RuntimeKind::Devin, "config.json"),
            (RuntimeKind::Codex166, "hooks.json"),
        ] {
            let home = TempRoot::new("hook");
            let config = Config {
                runtime,
                execution: Default::default(),
                os_home: None,
                agent_dir: Some(home.path().into()),
                cwd: None,
            };
            let path = home.path().join(path);
            let untouched = json!({"matcher":"other","hooks":[{"type":"prompt","prompt":"keep"}]});
            let original = json!({"unrelated":{"key":true},"hooks":{"PreToolUse":[untouched]}});
            std::fs::write(&path, original.to_string()).unwrap();
            let (slot, bytes) = render(&hook("review")).unwrap();
            let key = ResourceKey {
                kind: ResourceKind::Hooks,
                path: slot,
                scope: ResourceScope::User,
            };
            let first =
                super::super::write(&config, &key, &ExpectedRevision::Missing, &bytes, None)
                    .unwrap();
            let entries = super::super::catalog(&config, key.kind, key.scope)
                .unwrap()
                .entries;
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].key, key);
            let imported = super::super::read(&config, &key).unwrap();
            assert!(parse(&key.path, &imported.bytes).unwrap() == hook("review"));
            let initial = ExpectedRevision::Match(first.entry.revision.unwrap());
            let updated = super::super::write(
                &config,
                &key,
                &initial,
                &render(&hook("review-v2")).unwrap().1,
                None,
            )
            .unwrap();
            assert_eq!(
                super::super::delete(&config, &key, &initial)
                    .unwrap_err()
                    .code(),
                ErrorCode::Conflict
            );
            super::super::delete(
                &config,
                &key,
                &ExpectedRevision::Match(updated.entry.revision.unwrap()),
            )
            .unwrap();
            let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(saved, original);
        }
    }

    #[test]
    fn hook_does_not_replace_ambiguous_or_extended_native_groups() {
        let home = TempRoot::new("hook");
        let config = Config {
            runtime: RuntimeKind::ClaudeCode,
            execution: Default::default(),
            os_home: None,
            agent_dir: Some(home.path().into()),
            cwd: None,
        };
        let path = home.path().join("settings.json");
        let (slot, bytes) = render(&hook("test")).unwrap();
        let key = ResourceKey {
            kind: ResourceKind::Hooks,
            path: slot,
            scope: ResourceScope::User,
        };
        let g = group(&hook("keep")).unwrap();
        for groups in [
            json!([g, g]),
            json!([{"matcher":"Bash","hooks":[{"type":"command","command":"keep","async":true}]}]),
            json!({"invalid":true}),
        ] {
            let original = json!({"hooks":{"PreToolUse":groups}}).to_string();
            std::fs::write(&path, &original).unwrap();
            assert!(
                super::super::write(&config, &key, &ExpectedRevision::Missing, &bytes, None)
                    .is_err()
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
    }

    #[test]
    fn hook_session_plugin_keeps_both_commands_without_exposing_commands_in_args() {
        let first = Canonical::Hook {
            config: hook("review-a"),
        };
        let second = Canonical::Hook {
            config: hook("review-b"),
        };
        let items = [
            OverlayInput {
                id: "a",
                name: "first",
                canonical: &first,
            },
            OverlayInput {
                id: "b",
                name: "second",
                canonical: &second,
            },
        ];
        let dir = Path::new("test");
        let overlay = build_overlay(RuntimeKind::ClaudeCode, &items, dir).unwrap();
        assert_eq!(overlay.included, ["a", "b"]);
        assert_eq!(
            overlay.args,
            ["--plugin-dir", dir.join("plugin").to_str().unwrap()]
        );
        let bytes = &overlay
            .files
            .iter()
            .find(|(path, _)| path.ends_with("hooks/hooks.json"))
            .unwrap()
            .1;
        let doc: Value = serde_json::from_slice(bytes).unwrap();
        assert_eq!(
            doc["hooks"]["PreToolUse"],
            json!([
                group(&hook("review-a")).unwrap(),
                group(&hook("review-b")).unwrap()
            ])
        );
        for runtime in [
            RuntimeKind::Pi,
            RuntimeKind::Acp,
            RuntimeKind::DeepSeek,
            RuntimeKind::Cohub,
        ] {
            let other = build_overlay(runtime, &items, dir).unwrap();
            assert!(other.included.is_empty());
            assert_eq!(other.skipped.len(), 2);
        }
    }
}

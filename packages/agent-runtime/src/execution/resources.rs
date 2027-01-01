use super::{Error, ExecutionTarget, Result, absolute, hex};
use serde_json::Value;
use serde_json::json;
use std::{fs, path::Path};

pub fn install_resources(target: &ExecutionTarget, local: &Path, remote: &Path) -> Result<()> {
    absolute(local)?;
    target.validate_path(remote)?;
    if target.is_local() {
        return Err(Error::new(
            "本地运行时直接使用应用资源，无需远程安装".into(),
        ));
    }
    let mut files = Vec::new();
    for name in include_str!("../../resource-scripts.txt").lines() {
        collect_resource(
            target,
            &local.join(name),
            &target.join_path(remote, Path::new(name)),
            &mut files,
        )?;
    }
    let dependencies = local.join("node_modules");
    if dependencies.exists() {
        collect_resource(
            target,
            &dependencies,
            &target.join_path(remote, Path::new("node_modules")),
            &mut files,
        )?;
    }
    target.remote_request(&json!({"operation":"write_resources", "files":files}))?;
    Ok(())
}

fn collect_resource(
    target: &ExecutionTarget,
    local: &Path,
    remote: &Path,
    files: &mut Vec<Value>,
) -> Result<()> {
    let metadata = fs::symlink_metadata(local)?;
    if metadata.is_dir() {
        for entry in fs::read_dir(local)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| Error::new("远程资源名必须为 UTF-8".into()))?;
            collect_resource(
                target,
                &entry.path(),
                &target.join_path(remote, Path::new(&name)),
                files,
            )?;
        }
    } else if metadata.is_file() {
        files.push(json!({"path":remote, "content":hex(&fs::read(local)?)}));
    } else {
        return Err(Error::new("运行时资源包必须仅包含普通文件与目录".into()));
    }
    Ok(())
}

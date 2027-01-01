//! The Mac inspector and local MCP share one source ledger. A matching name
//! alone never establishes ownership of an existing template.
use super::*;
use serde::Serialize;
use std::path::Path;
use velune_application_api::{GitLibraryIndex, GitResourceLink, GitResourceState};

#[derive(Serialize)]
pub(crate) struct GitListing {
    directory: String,
    commit: String,
    items: Vec<Candidate>,
}

#[derive(Serialize)]
struct Candidate {
    name: String,
    kind: RuntimeResourceKind,
    status: GitResourceState,
    #[serde(skip_serializing_if = "Option::is_none")]
    if_version: Option<String>,
}

struct Source {
    directory: String,
    commit: String,
    templates: Vec<ResourceTemplate>,
    index: GitLibraryIndex,
}

impl Source {
    fn open(home: &Path, directory: Option<&str>) -> Result<Self, RuntimeError> {
        let index = crate::read_git_library_index(home).map_err(RuntimeError::invalid_message)?;
        let path = directory
            .or(index.recent.as_deref())
            .map(Path::new)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| RuntimeError::invalid("请指定本机 Git 仓库根目录的绝对路径"))?;
        let root = path
            .canonicalize()
            .map_err(|_| RuntimeError::invalid("无法打开本机 Git 仓库目录"))?;
        let (commit, templates) =
            crate::read_git_library(&root).map_err(RuntimeError::invalid_message)?;
        Ok(Self {
            directory: root.to_string_lossy().into_owned(),
            commit,
            templates,
            index,
        })
    }
}

impl CoreRuntime {
    pub(crate) fn list_git_resources(
        &self,
        directory: Option<&str>,
    ) -> Result<GitListing, RuntimeError> {
        let source = Source::open(&self.options.home_directory, directory)?;
        let saved = self.list_resource_templates()?;
        let items = source
            .templates
            .iter()
            .map(|template| {
                let kind = template.content.kind();
                let current = saved
                    .iter()
                    .find(|s| s.kind == kind && s.name == template.name);
                let status = source
                    .index
                    .state(current, &source.directory, &source.commit);
                let if_version = current
                    .filter(|_| status == GitResourceState::Update)
                    .map(|t| t.version.clone());
                Candidate {
                    name: template.name.clone(),
                    kind,
                    status,
                    if_version,
                }
            })
            .collect();
        Ok(GitListing {
            directory: source.directory,
            commit: source.commit,
            items,
        })
    }

    pub(crate) fn import_git_resource(
        &mut self,
        directory: &str,
        if_commit: &str,
        kind: RuntimeResourceKind,
        name: &str,
        if_version: Option<&str>,
    ) -> Result<ResourceSaveResult, RuntimeError> {
        let path = self
            .options
            .home_directory
            .join(crate::resource_library::GIT_INDEX_FILE);
        let mut source = Source::open(&self.options.home_directory, Some(directory))?;
        if source.commit != if_commit {
            return Err(RuntimeError::invalid("Git 提交已变更，请重新检查更新"));
        }
        let i = source
            .templates
            .iter()
            .position(|t| t.name == name && t.content.kind() == kind)
            .ok_or_else(|| RuntimeError::invalid("此提交没有所选资源"))?;
        let mut template = source.templates.swap_remove(i);
        if let Some(item) = self
            .resource_templates
            .iter()
            .find(|t| t.name == name && t.content.kind() == kind)
        {
            let current = distribution::summary(item)?;
            match source
                .index
                .state(Some(&current), &source.directory, if_commit)
            {
                GitResourceState::Conflict | GitResourceState::New => {
                    return Err(RuntimeError::invalid(
                        "同名资源来自其他来源或已在本地修改，保留原件。",
                    ));
                }
                GitResourceState::Current => {
                    return Ok(ResourceSaveResult {
                        summary: current,
                        reports: Vec::new(),
                    });
                }
                GitResourceState::Update => {}
            }
            if Some(current.version.as_str()) != if_version {
                return Err(RuntimeError::invalid(
                    "更新需要匹配的 if_version，请重新检查更新",
                ));
            }
            template.id = current.id;
        } else if if_version.is_some() {
            return Err(RuntimeError::invalid("原资源已移除，请重新检查更新"));
        }
        // Validate first, then persist both records before propagating to any agents.
        let (templates, summary) = self.prepare_template(template)?;
        let previous = serde_json::to_vec(&source.index)?;
        source.index.recent = Some(source.directory.clone());
        source.index.links.insert(
            summary.id.clone(),
            GitResourceLink {
                directory: source.directory,
                commit: source.commit,
                version: summary.version.clone(),
            },
        );
        crate::repository::commit(&path, &serde_json::to_vec(&source.index)?)?;
        if let Err(error) = self.repository.store_resource_templates(&templates) {
            crate::repository::commit(&path, &previous)?;
            return Err(error);
        }
        self.resource_templates = templates;
        let reports = self.sync_pending(&summary.id)?;
        Ok(ResourceSaveResult { summary, reports })
    }
}

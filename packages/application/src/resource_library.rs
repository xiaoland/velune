pub use velune_application_api::resource_library::*;

mod git;
pub use git::read_git_library;
pub use velune_agent_runtime::management::session_resource_limitation;

pub fn read_git_library_index(home: &std::path::Path) -> Result<GitLibraryIndex, String> {
    match std::fs::read(home.join(GIT_INDEX_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| "Git 来源记录格式无效".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(GitLibraryIndex::default()),
        Err(_) => Err("无法读取 Git 来源记录".into()),
    }
}

pub(crate) const GIT_INDEX_FILE: &str = "resource-git-sources.json";

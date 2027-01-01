use super::{Repository, RuntimeError, commit};
use crate::AssemblyOverride;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs};

const FILE: &str = "session-assembly-overrides.json";

pub(crate) type SessionOverrides = BTreeMap<String, Vec<AssemblyOverride>>;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored {
    schema_version: u64,
    sessions: SessionOverrides,
}

impl Repository {
    pub(crate) fn load_assembly_overrides(&self) -> Result<SessionOverrides, RuntimeError> {
        let bytes = match fs::read(self.home.join(FILE)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(SessionOverrides::new());
            }
            Err(error) => return Err(error.into()),
        };
        let stored: Stored = serde_json::from_slice(&bytes)?;
        if stored.schema_version != 1 {
            return Err(RuntimeError::invalid(
                "当前版本的 Velune 无法读取此会话资源开关的格式",
            ));
        }
        Ok(stored.sessions)
    }

    pub(crate) fn store_assembly_overrides(
        &self,
        sessions: &SessionOverrides,
    ) -> Result<(), RuntimeError> {
        let value = serde_json::json!({"schemaVersion": 1, "sessions": sessions});
        commit(&self.home.join(FILE), &serde_json::to_vec_pretty(&value)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sessions_manual_switches_survive_a_host_restart() {
        let home = std::env::temp_dir().join(format!("velune-overrides-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let (repository, _) = Repository::open(&home).unwrap();
        let mut sessions = SessionOverrides::new();
        sessions.insert(
            "claude:one".into(),
            vec![AssemblyOverride {
                template_id: "mcp".into(),
                enabled: false,
            }],
        );
        repository.store_assembly_overrides(&sessions).unwrap();
        drop(repository);
        let (reopened, _) = Repository::open(&home).unwrap();
        assert_eq!(reopened.load_assembly_overrides().unwrap(), sessions);
        let _ = fs::remove_dir_all(&home);
    }
}

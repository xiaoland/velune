use super::{Repository, RuntimeError, commit};
use crate::AssemblyRule;
use serde::{Deserialize, Serialize};
use std::fs;

const FILE: &str = "assembly-rules.json";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored {
    schema_version: u64,
    rules: Vec<AssemblyRule>,
}

impl Repository {
    pub(crate) fn load_assembly_rules(&self) -> Result<Vec<AssemblyRule>, RuntimeError> {
        let bytes = match fs::read(self.home.join(FILE)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let stored: Stored = serde_json::from_slice(&bytes)?;
        if stored.schema_version != 1 {
            return Err(RuntimeError::invalid(
                "当前版本的 Velune 无法读取此装配规则的格式",
            ));
        }
        Ok(stored.rules)
    }

    pub(crate) fn store_assembly_rules(&self, rules: &[AssemblyRule]) -> Result<(), RuntimeError> {
        let value = serde_json::json!({"schemaVersion": 1, "rules": rules});
        commit(&self.home.join(FILE), &serde_json::to_vec_pretty(&value)?)
    }
}

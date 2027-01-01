use super::{Repository, RuntimeError, commit, strict_json};
use crate::{
    conversation::TurnSettings,
    local::{TurnKey, TurnRequests},
    persistence_migrations::{Change, read_optional},
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::Path};

const FILE: &str = "turn-requests.json";
const SCHEMA: u64 = 2;

pub(crate) struct CommittedTurnRequests(TurnRequests);

impl CommittedTurnRequests {
    pub(crate) fn records(&self) -> &TurnRequests {
        &self.0
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Stored<T> {
    schema_version: u64,
    conversations: Vec<Conversation<T>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Conversation<T> {
    #[serde(rename = "conversationID")]
    id: String,
    turns: Vec<T>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyTurn {
    ordinal: usize,
    digest: String,
    settings: TurnSettings,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn {
    identity: TurnKey,
    settings: TurnSettings,
}

fn records(conversations: Vec<Conversation<Turn>>) -> Result<TurnRequests, RuntimeError> {
    let mut requests = BTreeMap::new();
    for conversation in conversations {
        let mut turns = BTreeMap::new();
        for turn in conversation.turns {
            if turns.insert(turn.identity, turn.settings).is_some() {
                return Err(RuntimeError::invalid("轮次请求身份重复，原文件已保留"));
            }
        }
        if conversation.id.is_empty() || requests.insert(conversation.id, turns).is_some() {
            return Err(RuntimeError::invalid(
                "轮次请求的会话身份无效，原文件已保留",
            ));
        }
    }
    Ok(requests)
}

fn encode(requests: &TurnRequests) -> Result<Vec<u8>, RuntimeError> {
    Ok(serde_json::to_vec_pretty(&Stored {
        schema_version: SCHEMA,
        conversations: requests
            .iter()
            .map(|(id, turns)| Conversation {
                id: id.clone(),
                turns: turns
                    .iter()
                    .map(|(identity, settings)| Turn {
                        identity: identity.clone(),
                        settings: settings.clone(),
                    })
                    .collect(),
            })
            .collect(),
    })?)
}

fn schema(value: &serde_json::Value) -> Result<u64, RuntimeError> {
    value["schemaVersion"].as_u64().ok_or_else(|| {
        RuntimeError::invalid("turn-requests.json 缺少有效 schema 版本，原文件已保留")
    })
}

fn unsupported(version: u64) -> RuntimeError {
    RuntimeError::invalid_message(format!(
        "turn-requests.json schema {version} 不受支持；请使用支持该格式的版本。原文件已保留。"
    ))
}

pub(super) fn prepare_migration(
    home: &Path,
    changes: &mut Vec<Change>,
) -> Result<(), RuntimeError> {
    let path = home.join(FILE);
    let Some(original) = read_optional(&path)? else {
        return Ok(());
    };
    let value = strict_json::from_slice(&original)?;
    match schema(&value)? {
        SCHEMA => {
            records(serde_json::from_value::<Stored<Turn>>(value)?.conversations)?;
        }
        1 => {
            let legacy = serde_json::from_value::<Stored<LegacyTurn>>(value)?;
            let requests = records(
                legacy
                    .conversations
                    .into_iter()
                    .map(|conversation| Conversation {
                        id: conversation.id,
                        turns: conversation
                            .turns
                            .into_iter()
                            .map(|turn| Turn {
                                identity: TurnKey::Legacy {
                                    ordinal: turn.ordinal,
                                    digest: turn.digest,
                                },
                                settings: turn.settings,
                            })
                            .collect(),
                    })
                    .collect(),
            )?;
            changes.push(Change {
                path,
                original,
                replacement: encode(&requests)?,
            });
        }
        version => return Err(unsupported(version)),
    }
    Ok(())
}

impl Repository {
    pub(crate) fn load_turn_requests(&self) -> Result<CommittedTurnRequests, RuntimeError> {
        let Some(bytes) = read_optional(&self.home.join(FILE))? else {
            return Ok(CommittedTurnRequests(BTreeMap::new()));
        };
        let value = strict_json::from_slice(&bytes)?;
        let version = schema(&value)?;
        if version != SCHEMA {
            return Err(unsupported(version));
        }
        records(serde_json::from_value::<Stored<Turn>>(value)?.conversations)
            .map(CommittedTurnRequests)
    }

    pub(crate) fn store_turn_requests(
        &self,
        requests: &TurnRequests,
    ) -> Result<CommittedTurnRequests, RuntimeError> {
        commit(&self.home.join(FILE), &encode(requests)?)?;
        Ok(CommittedTurnRequests(requests.clone()))
    }
}

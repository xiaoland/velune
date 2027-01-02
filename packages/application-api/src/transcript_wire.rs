use crate::{DataCursor, SnapshotUpdate, TranscriptCursor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// A request cursor reserved for readers who need a complete projection.
pub const FULL_SNAPSHOT: TranscriptCursor = TranscriptCursor {
    generation: 0,
    sequence: 0,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WireNotice {
    pub list: u64,
    pub composer: u64,
    pub conversations: Vec<WireChange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<DataCursor>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WireChange {
    pub runtime_id: String,
    pub conversation_id: String,
    pub since: TranscriptCursor,
    pub update: WireUpdate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<crate::ConversationObservation>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum WireUpdate {
    Snapshot(Box<SnapshotUpdate>),
    Delta(Box<SnapshotDelta>),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotDelta {
    pub base: TranscriptCursor,
    pub cursor: TranscriptCursor,
    pub can_read_working_changes: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<ValuePatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<(String, ValuePatch)>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", content = "value", rename_all = "camelCase")]
pub enum ValuePatch {
    Replace(Value),
    AppendText(String),
    Object {
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        changes: BTreeMap<String, ValuePatch>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<String>,
    },
    /// Adjacent entries with the same change share a patch.
    Entries(Vec<EntryPatch>),
    Splice {
        start: usize,
        remove: usize,
        insert: Vec<Value>,
    },
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntryPatch {
    start: usize,
    count: usize,
    patch: ValuePatch,
}

impl ValuePatch {
    pub fn between(before: &Value, after: &Value) -> Option<Self> {
        if before == after {
            return None;
        }
        Some(match (before, after) {
            (Value::String(before), Value::String(after)) if before.len() >= 24 => {
                after.strip_prefix(before).map_or_else(
                    || Self::Replace(after.clone().into()),
                    |tail| Self::AppendText(tail.into()),
                )
            }
            (Value::Object(before), Value::Object(after)) => Self::Object {
                changes: after
                    .iter()
                    .filter_map(|(key, value)| {
                        let patch = match before.get(key) {
                            Some(old) => Self::between(old, value)?,
                            None => Self::Replace(value.clone()),
                        };
                        Some((key.clone(), patch))
                    })
                    .collect(),
                remove: before
                    .keys()
                    .filter(|key| !after.contains_key(*key))
                    .cloned()
                    .collect(),
            },
            (Value::Array(before), Value::Array(after)) if before.len() == after.len() => {
                Self::Entries(array_entries(before, after))
            }
            (Value::Array(before), Value::Array(after)) => array_splice(before, after),
            (_, after) => Self::Replace(after.clone()),
        })
    }

    pub fn apply(self, target: &mut Value) -> Option<()> {
        match self {
            Self::Replace(value) => *target = value,
            Self::AppendText(tail) => {
                let Value::String(text) = target else {
                    return None;
                };
                text.push_str(&tail);
            }
            Self::Object { changes, remove } => {
                let object = target.as_object_mut()?;
                for key in remove {
                    object.remove(&key)?;
                }
                for (key, patch) in changes {
                    match object.get_mut(&key) {
                        Some(value) => patch.apply(value)?,
                        None => {
                            let Self::Replace(value) = patch else {
                                return None;
                            };
                            object.insert(key, value);
                        }
                    }
                }
            }
            Self::Entries(changes) => {
                let array = target.as_array_mut()?;
                let mut previous_end = 0;
                for EntryPatch {
                    start,
                    count,
                    patch,
                } in changes
                {
                    if start < previous_end {
                        return None;
                    }
                    let end = start.checked_add(count)?;
                    let (last, preceding) = array.get_mut(start..end)?.split_last_mut()?;
                    for entry in preceding {
                        patch.clone().apply(entry)?;
                    }
                    patch.apply(last)?;
                    previous_end = end;
                }
            }
            Self::Splice {
                start,
                remove,
                insert,
            } => {
                let array = target.as_array_mut()?;
                let end = start.checked_add(remove)?;
                if end > array.len() {
                    return None;
                }
                array.splice(start..end, insert);
            }
        }
        Some(())
    }
}

fn array_entries(before: &[Value], after: &[Value]) -> Vec<EntryPatch> {
    let mut changes: Vec<EntryPatch> = Vec::new();
    for (index, (old, new)) in before.iter().zip(after).enumerate() {
        let Some(patch) = ValuePatch::between(old, new) else {
            continue;
        };
        if let Some(last) = changes.last_mut()
            && last.start + last.count == index
            && last.patch == patch
        {
            last.count += 1;
        } else {
            changes.push(EntryPatch {
                start: index,
                count: 1,
                patch,
            });
        }
    }
    changes
}

fn array_splice(before: &[Value], after: &[Value]) -> ValuePatch {
    let start = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let suffix = before[start..]
        .iter()
        .rev()
        .zip(after[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    ValuePatch::Splice {
        start,
        remove: before.len() - start - suffix,
        insert: after[start..after.len() - suffix].to_vec(),
    }
}

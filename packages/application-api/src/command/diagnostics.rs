use super::Command;
use serde::{
    Serialize, Serializer,
    ser::{Impossible, SerializeSeq, SerializeStruct, SerializeStructVariant},
};
use serde_json::{Error, Map, Value};

const MAX_BYTES: usize = 4096;
const MAX_STRING_BYTES: usize = 256;
const MAX_LIST_ITEMS: usize = 8;
const MAX_DEPTH: u8 = 8;

impl Command {
    /// Captures only the bounded metadata used if this command fails.
    /// Keep the wire representation independent of this projection.
    pub fn diagnostic_input(&self) -> Value {
        let mut remaining = MAX_BYTES;
        let projector = Projector {
            shape: Shape::Record,
            depth: MAX_DEPTH,
            remaining: &mut remaining,
        };
        self.serialize(projector)
            .ok()
            .flatten()
            .unwrap_or_else(|| serde_json::json!({ "command": self.kind() }))
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Scalar,
    Record,
    ScalarOrRecord,
    ScalarList,
    RecordList,
}

// Identifier fields (`*_id`, `*Id`, `*ID`) are recorded automatically so new
// targets show up without editing this list; other field names describe
// shared schema roles across commands. Values of unknown
// fields are never serialized. In particular, free text, authorization data,
// file and attachment content, and dictionary keys and values stay out.
fn shape(key: &str) -> Option<Shape> {
    use Shape::*;
    if is_identifier(key) {
        return Some(Scalar);
    }
    Some(match key {
        "command"
        | "kind"
        | "type"
        | "id"
        | "model_record_key"
        | "modelRecordKey"
        | "route_record_key"
        | "recordKey"
        | "runtimeType"
        | "effort"
        | "permission_mode"
        | "permissionMode"
        | "action"
        | "placement"
        | "field"
        | "refresh"
        | "retain"
        | "manual"
        | "archived"
        | "confirmed"
        | "release"
        | "enabled"
        | "status"
        | "revision"
        | "expected_revision"
        | "expectedRevision"
        | "truncate"
        | "read_only"
        | "replace_existing"
        | "remove_runtime_workspace"
        | "index"
        | "block_index"
        | "offset"
        | "length"
        | "from_ms"
        | "to_ms"
        | "wait_ms"
        | "since_ms"
        | "timeoutMs"
        | "worktree"
        | "branch"
        | "path"
        | "display"
        | "opening"
        | "choiceEdited"
        | "protocol"
        | "authenticationSource"
        | "requestProfile"
        | "daily"
        | "sort"
        | "grouping" => Scalar,

        "operation" => ScalarOrRecord,
        "parameters" | "context" | "group" | "limits" | "preferences" | "presentation"
        | "request" | "runtime" | "harness" | "provision" | "workspace" | "provider" | "route"
        | "template" | "target" | "task" | "intent" | "choice" | "lastChosen" | "selection"
        | "model" | "summary_model" | "first_turn" | "composer" | "query" | "options"
        | "change" | "reply" | "range" | "turn" | "message" | "promotion" | "setting" => Record,

        // Depending on the command, choices is a record or a list of records.
        "choices" | "conversations" | "targets" | "messages" | "selections" => RecordList,
        "message_ids" | "members" | "items" => ScalarList,
        _ => return None,
    })
}

fn is_identifier(key: &str) -> bool {
    (key.ends_with("_id") || key.ends_with("Id") || key.ends_with("ID"))
        && !["key", "Key", "token", "Token", "secret", "Secret"]
            .iter()
            .any(|word| key.contains(word))
}

type Output = Result<Option<Value>, Error>;
type Unsupported = Impossible<Option<Value>, Error>;

struct Projector<'a> {
    shape: Shape,
    depth: u8,
    remaining: &'a mut usize,
}

impl<'a> Projector<'a> {
    fn spend(&mut self, bytes: usize) -> bool {
        if let Some(left) = self.remaining.checked_sub(bytes) {
            *self.remaining = left;
            true
        } else {
            false
        }
    }

    fn scalar(mut self, value: impl Into<Value>, bytes: usize) -> Output {
        Ok(
            (matches!(self.shape, Shape::Scalar | Shape::ScalarOrRecord) && self.spend(bytes))
                .then(|| value.into()),
        )
    }

    fn record(mut self) -> Result<Record<'a>, Error> {
        if !matches!(
            self.shape,
            Shape::Record | Shape::ScalarOrRecord | Shape::RecordList
        ) || self.depth == 0
            || !self.spend(2)
        {
            return Err(unsupported());
        }
        Ok(Record {
            projector: self,
            values: Map::new(),
        })
    }

    fn child(
        &mut self,
        shape: Shape,
        overhead: usize,
        value: &(impl Serialize + ?Sized),
    ) -> Option<Value> {
        let before = *self.remaining;
        if self.depth > 0 && self.spend(overhead) {
            let child = Projector {
                shape,
                depth: self.depth - 1,
                remaining: self.remaining,
            };
            if let Ok(Some(value)) = value.serialize(child) {
                return Some(value);
            }
        }
        *self.remaining = before;
        None
    }
}

fn unsupported() -> Error {
    serde::ser::Error::custom("unsupported diagnostic input shape")
}

macro_rules! numbers {
    ($($name:ident($ty:ty)),* $(,)?) => {$(
        fn $name(self, value: $ty) -> Output {
            self.scalar(value, 24)
        }
    )*};
}

impl<'a> Serializer for Projector<'a> {
    type Ok = Option<Value>;
    type Error = Error;
    type SerializeSeq = List<'a>;
    type SerializeTuple = Unsupported;
    type SerializeTupleStruct = Unsupported;
    type SerializeTupleVariant = Unsupported;
    type SerializeMap = Unsupported;
    type SerializeStruct = Record<'a>;
    type SerializeStructVariant = Record<'a>;

    numbers!(
        serialize_i8(i8),
        serialize_i16(i16),
        serialize_i32(i32),
        serialize_i64(i64),
        serialize_u8(u8),
        serialize_u16(u16),
        serialize_u32(u32),
        serialize_u64(u64),
        serialize_f32(f32),
        serialize_f64(f64),
    );

    fn serialize_bool(self, value: bool) -> Output {
        self.scalar(value, 5)
    }

    fn serialize_char(self, value: char) -> Output {
        self.serialize_str(value.encode_utf8(&mut [0; 4]))
    }

    fn serialize_str(self, value: &str) -> Output {
        let value = &value[..value.floor_char_boundary(MAX_STRING_BYTES)];
        let escaped_bytes: usize = value
            .bytes()
            .map(|byte| match byte {
                b'"' | b'\\' => 2,
                0..=31 => 6,
                _ => 1,
            })
            .sum();
        self.scalar(value, escaped_bytes + 2)
    }

    fn serialize_bytes(self, _: &[u8]) -> Output {
        Ok(None)
    }

    fn serialize_none(self) -> Output {
        Ok(None)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Output {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Output {
        Ok(None)
    }

    fn serialize_unit_struct(self, _: &'static str) -> Output {
        Ok(None)
    }

    fn serialize_unit_variant(mut self, _: &'static str, _: u32, name: &'static str) -> Output {
        self.shape = Shape::Scalar;
        self.serialize_str(name)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(self, _: &'static str, value: &T) -> Output {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: &T,
    ) -> Output {
        Ok(None)
    }

    fn serialize_seq(mut self, _: Option<usize>) -> Result<List<'a>, Error> {
        let item = match self.shape {
            Shape::ScalarList => Shape::Scalar,
            Shape::RecordList => Shape::Record,
            _ => return Err(unsupported()),
        };
        if !self.spend(2) {
            return Err(unsupported());
        }
        Ok(List {
            projector: self,
            item,
            values: Vec::new(),
        })
    }

    fn serialize_tuple(self, _: usize) -> Result<Unsupported, Error> {
        Err(unsupported())
    }
    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Unsupported, Error> {
        Err(unsupported())
    }
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Unsupported, Error> {
        Err(unsupported())
    }
    fn serialize_map(self, _: Option<usize>) -> Result<Unsupported, Error> {
        Err(unsupported())
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Record<'a>, Error> {
        self.record()
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        kind: &'static str,
        _: usize,
    ) -> Result<Record<'a>, Error> {
        let mut record = self.record()?;
        record.field("kind", kind);
        Ok(record)
    }
}

struct Record<'a> {
    projector: Projector<'a>,
    values: Map<String, Value>,
}

impl Record<'_> {
    fn field(&mut self, key: &'static str, value: &(impl Serialize + ?Sized)) {
        if let Some(shape) = shape(key)
            && let Some(value) = self.projector.child(shape, key.len() + 4, value)
        {
            self.values.insert(key.into(), value);
        }
    }
}

impl SerializeStruct for Record<'_> {
    type Ok = Option<Value>;
    type Error = Error;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        self.field(key, value);
        Ok(())
    }

    fn end(self) -> Output {
        Ok(Some(Value::Object(self.values)))
    }
}

impl SerializeStructVariant for Record<'_> {
    type Ok = Option<Value>;
    type Error = Error;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        self.field(key, value);
        Ok(())
    }

    fn end(self) -> Output {
        SerializeStruct::end(self)
    }
}

struct List<'a> {
    projector: Projector<'a>,
    item: Shape,
    values: Vec<Value>,
}

impl SerializeSeq for List<'_> {
    type Ok = Option<Value>;
    type Error = Error;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        if self.values.len() < MAX_LIST_ITEMS
            && let Some(value) = self.projector.child(self.item, 1, value)
        {
            self.values.push(value);
        }
        Ok(())
    }

    fn end(self) -> Output {
        Ok(Some(Value::Array(self.values)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConversationOrganizationChange, ConversationReference, ObservedConversation};

    #[test]
    fn diagnostic_projection_keeps_wire_id_aliases_and_operation_tags() {
        let input = Command::OrganizeConversations {
            conversations: vec![ConversationReference {
                runtime_id: "runtime".into(),
                conversation_id: "conversation".into(),
                native_read_state: None,
                displayed_activity_unix_ms: None,
                displayed_content_version: None,
            }],
            change: ConversationOrganizationChange::Archive,
        }
        .diagnostic_input();
        let parameters = &input["parameters"];
        let conversation = &parameters["conversations"][0];
        assert_eq!(conversation["runtimeInstanceID"], "runtime");
        assert_eq!(conversation["conversationID"], "conversation");
        assert_eq!(parameters["change"]["operation"], "archive");
    }

    #[test]
    fn diagnostic_projection_limits_escaped_strings_and_large_lists() {
        let unusual_id = "\\\"\0🧪".repeat(512);
        let command = Command::SetObservedConversations {
            conversations: (0..64)
                .map(|index| ObservedConversation {
                    runtime_id: "local".into(),
                    conversation_id: format!("{index}-{unusual_id}"),
                })
                .collect(),
        };
        let input = command.diagnostic_input();
        let records = input["parameters"]["conversations"].as_array().unwrap();
        assert!(!records.is_empty() && records.len() <= MAX_LIST_ITEMS);
        let id = records[0]["conversationId"].as_str().unwrap();
        assert!(id.starts_with("0-") && id.len() <= MAX_STRING_BYTES);
        assert!(input.to_string().len() <= MAX_BYTES);
    }

    #[test]
    fn identifier_fields_are_automatic_but_credential_names_stay_out() {
        for key in ["runtime_id", "newTargetId", "runtimeInstanceID"] {
            assert!(is_identifier(key), "{key}");
        }
        for key in ["access_key_id", "tokenId", "secret_id", "runtime"] {
            assert!(!is_identifier(key), "{key}");
        }
    }
}

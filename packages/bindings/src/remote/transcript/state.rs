use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    io::{self, Write},
    sync::Arc,
};
use velune_application_api::{
    DeliveredMessage, DeliveredSnapshot, TranscriptCursor,
    transcript_wire::{FULL_SNAPSHOT, SnapshotDelta, ValuePatch},
};

pub(super) struct State {
    pub(super) cursor: TranscriptCursor,
    header: Value,
    messages: HashMap<String, Arc<Payload>>,
    pub(super) bytes: usize,
}

struct Payload {
    value: Value,
    bytes: usize,
}

impl State {
    pub(super) fn retained(&self) -> Option<velune_remote::RetainedMessages> {
        let ids = self.header.get("messageIds")?.as_array()?;
        // 最后一条经常还在流式生成，只复用它之前的消息。
        let (_, stable) = ids.split_last()?;
        let messages = stable
            .iter()
            .map(|id| DeliveredMessage::deserialize(&self.messages.get(id.as_str()?)?.value).ok())
            .collect::<Option<Vec<DeliveredMessage>>>()?;
        velune_remote::RetainedMessages::new(&messages)
    }

    pub(super) fn record(
        snapshot: &DeliveredSnapshot,
        base: Option<&Self>,
        make_delta: bool,
    ) -> Option<(Self, Option<SnapshotDelta>)> {
        let base = match snapshot.base {
            None => None,
            Some(cursor) => Some(base.filter(|base| base.cursor == cursor)?),
        };
        let mut header = snapshot.clone();
        header.cursor = FULL_SNAPSHOT;
        header.base = None;
        header.messages.clear();
        // This capability is assigned at the remote boundary after the owner
        // has stamped the projection. Carry it even when the header repeats.
        header.can_read_working_changes = false;
        let header = serde_json::to_value(header).ok()?;
        let mut messages = base.map_or_else(HashMap::new, |base| base.messages.clone());
        let mut changes = Vec::new();
        for message in &snapshot.messages {
            let value = serde_json::to_value(message).ok()?;
            if make_delta && base.is_some() {
                let patch = messages
                    .get(&message.id)
                    .and_then(|old| ValuePatch::between(&old.value, &value))
                    .unwrap_or_else(|| ValuePatch::Replace(value.clone()));
                changes.push((message.id.clone(), patch));
            }
            messages.insert(message.id.clone(), Arc::new(Payload::new(value)));
        }
        let delta = base.filter(|_| make_delta).map(|base| SnapshotDelta {
            base: base.cursor,
            cursor: snapshot.cursor,
            can_read_working_changes: snapshot.can_read_working_changes,
            header: ValuePatch::between(&base.header, &header),
            messages: changes,
        });
        let state = Self::assemble(snapshot.cursor, header, messages, &snapshot.message_ids)?;
        Some((state, delta))
    }

    pub(super) fn apply(&self, delta: SnapshotDelta) -> Option<(Self, DeliveredSnapshot)> {
        if delta.base != self.cursor
            || delta.cursor.generation != self.cursor.generation
            || delta.cursor.sequence <= self.cursor.sequence
        {
            return None;
        }
        let mut header = self.header.clone();
        if let Some(patch) = delta.header {
            patch.apply(&mut header)?;
        }
        let mut snapshot: DeliveredSnapshot = serde_json::from_value(header.clone()).ok()?;
        if snapshot.cursor != FULL_SNAPSHOT
            || snapshot.base.is_some()
            || !snapshot.messages.is_empty()
            || snapshot.can_read_working_changes
        {
            return None;
        }
        snapshot.cursor = delta.cursor;
        snapshot.base = Some(delta.base);
        snapshot.can_read_working_changes = delta.can_read_working_changes;
        let mut messages = self.messages.clone();
        let mut changed_ids = HashSet::new();
        let live_ids: HashSet<_> = snapshot.message_ids.iter().map(String::as_str).collect();
        for (id, patch) in delta.messages {
            if !live_ids.contains(id.as_str()) || !changed_ids.insert(id.clone()) {
                return None;
            }
            let mut value = messages
                .get(&id)
                .map_or(Value::Null, |old| old.value.clone());
            patch.apply(&mut value)?;
            let message: DeliveredMessage = serde_json::from_value(value.clone()).ok()?;
            if message.id != id {
                return None;
            }
            messages.insert(id, Arc::new(Payload::new(value)));
            snapshot.messages.push(message);
        }
        let state = Self::assemble(delta.cursor, header, messages, &snapshot.message_ids)?;
        Some((state, snapshot))
    }

    fn assemble(
        cursor: TranscriptCursor,
        header: Value,
        mut messages: HashMap<String, Arc<Payload>>,
        order: &[String],
    ) -> Option<Self> {
        let live: HashSet<_> = order.iter().map(String::as_str).collect();
        messages.retain(|id, _| live.contains(id.as_str()));
        if messages.len() != live.len() {
            return None;
        }
        let bytes = messages.values().fold(json_size(&header), |size, message| {
            size.saturating_add(message.bytes)
        });
        Some(Self {
            cursor,
            header,
            messages,
            bytes,
        })
    }
}

impl Payload {
    fn new(value: Value) -> Self {
        let bytes = json_size(&value);
        Self { value, bytes }
    }
}

#[derive(Default)]
struct CountBytes(usize);

impl Write for CountBytes {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self.0.saturating_add(bytes.len());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn json_size(value: &Value) -> usize {
    let mut count = CountBytes::default();
    serde_json::to_writer(&mut count, value).expect("JSON values are serializable");
    count.0
}

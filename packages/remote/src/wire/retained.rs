//! 停止和审批的完整回执常常重复刚读过的正文。只在本次提交的流上省略
//! 双方完全一致的一段 JSON。账本、查询与交给调用方的结果始终是完整的。
use super::{ReplyEncoding, encode};
use crate::{MAX_FRAME_BYTES, RemoteError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use velune_application_api::DeliveredMessage;

const MIN_BYTES: usize = 4096;
const MESSAGES: &[u8] = br#""messages":["#;
const RETAINED: u8 = 1;
const HEADER: usize = 5;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedMessages {
    size: u32,
    digest: [u8; 32],
    #[serde(skip)]
    bytes: Vec<u8>,
}

impl RetainedMessages {
    pub fn new(messages: &[DeliveredMessage]) -> Option<Self> {
        let mut bytes = encode(&messages, MAX_FRAME_BYTES).ok()?;
        bytes.pop();
        bytes.remove(0);
        (bytes.len() >= MIN_BYTES).then(|| Self {
            size: bytes.len() as u32,
            digest: Sha256::digest(&bytes).into(),
            bytes,
        })
    }

    pub(crate) fn take_bytes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }

    fn matching_range(&self, json: &[u8]) -> Option<std::ops::Range<usize>> {
        let size = self.size as usize;
        if size < MIN_BYTES {
            return None;
        }
        // 字段名仅用于定位候选片段。字段顺序或内容变化时按原样发送。
        let start = json.windows(MESSAGES.len()).position(|w| w == MESSAGES)? + MESSAGES.len();
        let range = start..start.checked_add(size)?;
        let digest: [u8; 32] = Sha256::digest(json.get(range.clone())?).into();
        (digest == self.digest).then_some(range)
    }
}

impl ReplyEncoding {
    pub(super) fn encode_with_retained(
        self,
        mut json: Vec<u8>,
        offer: Option<RetainedMessages>,
    ) -> Vec<u8> {
        if self == Self::Retained
            && let Some(range) = offer.and_then(|hint| hint.matching_range(&json))
        {
            let offset = range.start as u32;
            json.drain(range);
            let mut frame = self.encode(json);
            frame.splice(..0, [RETAINED].into_iter().chain(offset.to_be_bytes()));
            return frame;
        }
        self.encode(json)
    }

    pub(crate) fn decode_with_retained(
        self,
        mut frame: Vec<u8>,
        limit: usize,
        bytes: Vec<u8>,
    ) -> Result<Vec<u8>> {
        if frame.first() != Some(&RETAINED) {
            return self.decode(frame, limit);
        }
        if self != Self::Retained || frame.len() < HEADER || bytes.is_empty() {
            return Err(RemoteError::Protocol);
        }
        let offset = u32::from_be_bytes(frame[1..HEADER].try_into().unwrap()) as usize;
        frame.drain(..HEADER);
        let remaining = limit
            .checked_sub(bytes.len())
            .ok_or(RemoteError::FrameTooLarge)?;
        let mut json = self.decode(frame, remaining)?;
        if json.len() > remaining {
            return Err(RemoteError::FrameTooLarge);
        }
        if json
            .get(..offset)
            .is_none_or(|prefix| !prefix.ends_with(MESSAGES))
        {
            return Err(RemoteError::Protocol);
        }
        json.splice(offset..offset, bytes);
        Ok(json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_application_api::{DeliveredBlock, conversation::MessageRole};

    fn message(id: &str, text: String) -> DeliveredMessage {
        DeliveredMessage {
            stamp: 1,
            completed: true,
            id: id.into(),
            role: MessageRole::Assistant,
            timestamp_unix_ms: Some(99),
            blocks: vec![DeliveredBlock::Text { text }],
            delivery: None,
        }
    }

    fn history() -> Vec<DeliveredMessage> {
        let log = (0_u32..2000)
            .map(|n| format!("输出{:x}\n", n.wrapping_mul(7689387)))
            .collect();
        vec![message("a", log), message("b", "旧消息".into())]
    }

    fn reply(mut messages: Vec<DeliveredMessage>) -> Vec<u8> {
        messages.push(message("c", "审批后才出现的结果".into()));
        // Responses serialize DeliveredMessage directly. Going through Value
        // sorts each message's keys when preserve_order isn't enabled, so
        // identical history no longer has the same bytes as the offered slice.
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Reply {
            messages: Vec<DeliveredMessage>,
            pending_interactions: [(); 0],
            actions: serde_json::Value,
        }
        serde_json::to_vec(&Reply {
            messages,
            pending_interactions: [],
            actions: serde_json::json!({ "canSend": true }),
        })
        .unwrap()
    }

    fn offered(history: &[DeliveredMessage]) -> (RetainedMessages, Vec<u8>) {
        let mut offer = RetainedMessages::new(history).unwrap();
        let hint = serde_json::to_vec(&offer).unwrap();
        assert!(hint.len() < 256, "控制请求不得把已知的正文传回宿主");
        (serde_json::from_slice(&hint).unwrap(), offer.take_bytes())
    }

    #[test]
    fn complete_reply_survives_reusing_only_unchanged_history() {
        let history = history();
        let (offer, saved) = offered(&history);
        let json = reply(history);
        let codec = ReplyEncoding::Retained;
        let ordinary = ReplyEncoding::Deflate.encode(json.clone());
        let wire = codec.encode_with_retained(json.clone(), Some(offer));
        assert!(wire.len() * 10 < ordinary.len());
        assert_eq!(
            codec
                .decode_with_retained(wire.clone(), json.len(), saved.clone())
                .unwrap(),
            json
        );
        assert!(
            codec
                .decode_with_retained(wire.clone(), json.len(), Vec::new())
                .is_err()
        );
        assert!(matches!(
            codec.decode_with_retained(wire.clone(), json.len() - 1, saved.clone()),
            Err(RemoteError::FrameTooLarge)
        ));
        assert!(
            ReplyEncoding::Deflate
                .decode_with_retained(wire.clone(), json.len(), saved.clone())
                .is_err()
        );
        let mut bad = wire;
        bad[1..5].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(codec.decode_with_retained(bad, json.len(), saved).is_err());
    }

    #[test]
    fn edited_message_with_same_id_or_legacy_connection_gets_a_complete_frame() {
        for codec in [
            ReplyEncoding::Retained,
            ReplyEncoding::Deflate,
            ReplyEncoding::Json,
        ] {
            let mut history = history();
            let (offer, _) = offered(&history);
            if codec == ReplyEncoding::Retained {
                history[1].blocks = vec![DeliveredBlock::Text {
                    text: "改过的消息".into(),
                }];
            }
            let json = reply(history);
            let wire = codec.encode_with_retained(json.clone(), Some(offer));
            assert_eq!(codec.decode(wire, json.len()).unwrap(), json);
        }
    }
}

use serde_json::{Value, json};

/// Keep successful SSE frames byte-for-byte. Stop at explicit error frames so
/// opaque provider error objects never enter the agent's transcript unchecked.
#[derive(Default)]
pub(super) struct Frames {
    pending: Vec<u8>,
    cursor: usize,
    line_start: usize,
}

impl Frames {
    pub(super) fn append(&mut self, bytes: &[u8]) {
        self.pending.extend_from_slice(bytes);
    }

    pub(super) fn next(&mut self, ended: bool) -> Option<Vec<u8>> {
        while self.cursor < self.pending.len() {
            let byte = self.pending[self.cursor];
            if byte == b'\r' && self.cursor + 1 == self.pending.len() && !ended {
                return None;
            }
            if matches!(byte, b'\r' | b'\n') {
                let blank = self.cursor == self.line_start;
                self.cursor += 1;
                if byte == b'\r' && self.pending.get(self.cursor) == Some(&b'\n') {
                    self.cursor += 1;
                }
                self.line_start = self.cursor;
                if blank {
                    return Some(self.take(self.cursor));
                }
            } else {
                self.cursor += 1;
            }
        }
        if ended && !self.pending.is_empty() {
            return Some(self.take(self.pending.len()));
        }
        None
    }

    pub(super) fn oversized(&self) -> bool {
        self.pending.len() > 8 * 1024 * 1024
    }

    fn take(&mut self, count: usize) -> Vec<u8> {
        let remaining = self.pending.split_off(count);
        self.cursor = 0;
        self.line_start = 0;
        std::mem::replace(&mut self.pending, remaining)
    }
}

pub(super) fn explicit_error(value: &Value) -> Option<Vec<u8>> {
    let error = value
        .get("error")
        .filter(|error| !error.is_null())
        .or_else(|| {
            value
                .pointer("/response/error")
                .filter(|error| !error.is_null())
        });
    if error.is_some()
        || value["type"] == "error"
        || value["type"] == "response.failed"
        || value["status"] == "failed"
    {
        Some(
            json!({"error":error.unwrap_or(value)})
                .to_string()
                .into_bytes(),
        )
    } else {
        None
    }
}

pub(super) fn frame_error(frame: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(frame)
        .ok()?
        .trim_start_matches('\u{feff}');
    let data = text
        .split(['\r', '\n'])
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|line| line.strip_prefix(' ').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    let value: Value = serde_json::from_str(&data).ok()?;
    explicit_error(&value).or_else(|| {
        text.split(['\r', '\n'])
            .filter_map(|line| line.strip_prefix("event:"))
            .any(|event| event.trim() == "error")
            .then(|| json!({"error":value}).to_string().into_bytes())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_failure_frame_is_recognized_across_crlf_chunks() {
        let mut frames = Frames::default();
        let success = b"data: {\"type\":\"message_start\"}\r\n\r\n";
        frames.append(&success[..success.len() - 1]);
        assert!(frames.next(false).is_none());
        frames.append(&success[success.len() - 1..]);
        assert_eq!(frames.next(false).unwrap(), success);
        frames.append(b"event: error\rdata: {\"error\":{\"message\":\"synthetic refusal\"}}\r\r");
        let failure = frame_error(&frames.next(true).unwrap()).unwrap();
        assert!(
            String::from_utf8(failure)
                .unwrap()
                .contains("synthetic refusal")
        );
    }
}

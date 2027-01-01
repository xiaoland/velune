use super::deflate;
use crate::{RemoteError, Result, protocol::DEFLATE_ALPN};

// A stream still contains one reply. JSON is unchanged. NUL cannot begin JSON
// and marks a u32 big-endian decoded length followed by one raw DEFLATE stream.
// Every reply starts with a fresh dictionary, including on a reused connection.
const MARKER: u8 = 0;
const HEADER: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReplyEncoding {
    Json,
    Deflate,
    Retained,
}

impl ReplyEncoding {
    pub(crate) fn negotiated(alpn: &[u8]) -> Self {
        if alpn == crate::protocol::RETAINED_ALPN {
            Self::Retained
        } else if alpn == DEFLATE_ALPN {
            Self::Deflate
        } else {
            Self::Json
        }
    }

    pub(super) fn encode(self, json: Vec<u8>) -> Vec<u8> {
        if self == Self::Json {
            return json;
        }
        let Some(compressed) = deflate::smaller(&json, HEADER) else {
            return json;
        };
        // Release the original before reserving the wire buffer. The codec's
        // scratch vector can also be much larger than its compressed payload.
        let length = json.len() as u32;
        drop(json);
        let mut frame = Vec::with_capacity(HEADER + compressed.len());
        frame.push(MARKER);
        frame.extend_from_slice(&length.to_be_bytes());
        frame.extend(compressed);
        frame
    }

    pub(crate) fn decode(self, frame: Vec<u8>, limit: usize) -> Result<Vec<u8>> {
        let [MARKER, rest @ ..] = frame.as_slice() else {
            return Ok(frame);
        };
        if self == Self::Json {
            return Err(RemoteError::Protocol);
        }
        let (size, compressed) = rest.split_first_chunk::<4>().ok_or(RemoteError::Protocol)?;
        let size = u32::from_be_bytes(*size) as usize;
        // read_frame_bytes already bounds the wire bytes. Apply the same
        // request-specific cap before allocating or parsing the decoded JSON.
        if size > limit {
            return Err(RemoteError::FrameTooLarge);
        }
        if size <= frame.len() {
            return Err(RemoteError::Protocol);
        }
        let mut json = vec![0; size];
        deflate::inflate_exact(compressed, &mut json)?;
        Ok(json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ALPN;

    #[test]
    fn long_replies_save_wire_bytes_only_when_negotiated_and_round_trip_independently() {
        let json = serde_json::to_vec(&"正在编译 lib.rs\n".repeat(4096)).unwrap();
        let old = ReplyEncoding::negotiated(ALPN);
        let new = ReplyEncoding::negotiated(DEFLATE_ALPN);
        assert_eq!(old.encode(json.clone()), json);
        let frame = new.encode(json.clone());
        assert!(frame.len() < json.len() / 10);
        assert!(matches!(
            old.decode(frame.clone(), json.len()),
            Err(RemoteError::Protocol)
        ));
        assert_eq!(new.decode(frame, json.len()).unwrap(), json);
        let small = br#"{"state":"done"}"#.to_vec();
        assert_eq!(new.encode(small.clone()), small);
        assert_eq!(new.decode(small.clone(), small.len()).unwrap(), small);
    }

    #[test]
    fn reject_oversized_incomplete_and_appended_streams_before_json_decoding() {
        let codec = ReplyEncoding::Deflate;
        let original = vec![b'x'; 8192];
        let size = original.len();
        let valid = codec.encode(original);
        assert!(matches!(
            codec.decode(valid.clone(), size - 1),
            Err(RemoteError::FrameTooLarge)
        ));
        for declared in [0, size - 1, size + 1] {
            let mut frame = valid.clone();
            frame[1..HEADER].copy_from_slice(&(declared as u32).to_be_bytes());
            assert!(matches!(
                codec.decode(frame, size + 1),
                Err(RemoteError::Protocol)
            ));
        }
        for cut in [1, HEADER - 1, HEADER, valid.len() - 1] {
            assert!(matches!(
                codec.decode(valid[..cut].to_vec(), size),
                Err(RemoteError::Protocol)
            ));
        }
        let mut frame = valid;
        frame.extend_from_slice(b"extra");
        assert!(matches!(
            codec.decode(frame, size),
            Err(RemoteError::Protocol)
        ));
    }
}

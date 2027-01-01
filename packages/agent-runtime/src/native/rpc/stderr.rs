//! Bounded stderr capture that keeps the start and the end of the stream.
use super::MAX_STDERR_BYTES;

const HEAD_BYTES: usize = MAX_STDERR_BYTES / 2;
pub(super) const ELIDED: &[u8] =
    "\n[stderr 中间已省略：诊断缓存达到上限，保留开头与结尾]\n".as_bytes();

/// Appends `chunk`; once the stream outgrows the cap the buffer is
/// `head + ELIDED + tail`, so a crash message printed last is not lost.
pub(super) fn append(buffer: &mut Vec<u8>, mut chunk: &[u8]) {
    if buffer.len() + chunk.len() <= MAX_STDERR_BYTES {
        buffer.extend_from_slice(chunk);
        return;
    }
    if buffer.len() < HEAD_BYTES {
        let fill = (HEAD_BYTES - buffer.len()).min(chunk.len());
        buffer.extend_from_slice(&chunk[..fill]);
        chunk = &chunk[fill..];
    }
    if !buffer[HEAD_BYTES..].starts_with(ELIDED) {
        let tail = buffer.split_off(HEAD_BYTES);
        buffer.extend_from_slice(ELIDED);
        buffer.extend_from_slice(&tail);
    }
    buffer.extend_from_slice(chunk);
    let tail_start = HEAD_BYTES + ELIDED.len();
    let tail_cap = MAX_STDERR_BYTES - HEAD_BYTES;
    let excess = buffer.len().saturating_sub(tail_start + tail_cap);
    buffer.drain(tail_start..tail_start + excess);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlong_stderr_keeps_head_and_the_last_bytes() {
        let mut buffer = Vec::new();
        append(&mut buffer, b"HEAD");
        for _ in 0..(3 * MAX_STDERR_BYTES / 8192) {
            append(&mut buffer, &[b'x'; 8192]);
        }
        append(&mut buffer, b"LAST-LINE");
        let text = String::from_utf8_lossy(&buffer);
        assert!(text.starts_with("HEAD") && text.ends_with("LAST-LINE"));
        assert!(text.contains("stderr 中间已省略"));
        assert!(buffer.len() <= MAX_STDERR_BYTES + ELIDED.len());
    }

    #[test]
    fn short_stderr_is_kept_whole() {
        let mut buffer = Vec::new();
        append(&mut buffer, b"a\n");
        append(&mut buffer, b"b\n");
        assert_eq!(buffer, b"a\nb\n");
    }
}

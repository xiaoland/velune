//! Relay service → listener only. The request direction stays a raw byte
//! stream. Each service read is sent immediately, with no time or size gate.
//! The header holds decoded and wire lengths (big-endian u16). Equal lengths
//! mean verbatim bytes. A shorter payload is one independent DEFLATE stream.
use crate::wire::deflate;
use std::io::{ErrorKind, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAX: usize = 32 * 1024;

pub(super) async fn plain(
    mut read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
) -> Result<()> {
    tokio::io::copy(&mut read, &mut write).await?;
    write.shutdown().await
}

pub(super) async fn encode(
    mut read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
) -> Result<()> {
    let mut buf = vec![0; MAX + 4];
    loop {
        let count = read.read(&mut buf[4..]).await?;
        if count == 0 {
            return write.shutdown().await;
        }
        let body = &mut buf[4..][..count];
        let size = if let Some(encoded) = deflate::smaller(body, 0) {
            body[..encoded.len()].copy_from_slice(&encoded);
            encoded.len()
        } else {
            count
        };
        buf[..2].copy_from_slice(&(count as u16).to_be_bytes());
        buf[2..4].copy_from_slice(&(size as u16).to_be_bytes());
        write.write_all(&buf[..4 + size]).await?;
    }
}

pub(super) async fn decode(
    mut read: impl AsyncRead + Unpin,
    mut write: impl AsyncWrite + Unpin,
) -> Result<()> {
    let mut header = [0; 4];
    let mut buf = vec![0; MAX];
    let mut decoded = Vec::new();
    loop {
        let n = read.read(&mut header).await?;
        if n == 0 {
            return write.shutdown().await;
        }
        read.read_exact(&mut header[n..]).await?;
        let count = u16::from_be_bytes([header[0], header[1]]) as usize;
        let size = u16::from_be_bytes([header[2], header[3]]) as usize;
        if count > MAX || size == 0 || size > count {
            return Err(ErrorKind::InvalidData.into());
        }
        read.read_exact(&mut buf[..size]).await?;
        if size == count {
            write.write_all(&buf[..size]).await?;
        } else {
            decoded.resize(count, 0);
            deflate::inflate_exact(&buf[..size], &mut decoded)
                .map_err(|_| ErrorKind::InvalidData)?;
            write.write_all(&decoded).await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn relayed_replies_mix_compressed_text_and_verbatim_bytes_without_waiting_for_eof() {
        let (mut service, reader) = tokio::io::duplex(MAX * 3);
        let (wire, input) = tokio::io::duplex(5);
        let (writer, mut browser) = tokio::io::duplex(4096);
        let sender = encode(reader, wire);
        let receiver = decode(input, writer);
        let interaction = async {
            for value in [
                b"banner".to_vec(),
                vec![0x7f; MAX * 2 + 257],
                vec![0, 1, 255],
            ] {
                service.write_all(&value).await.unwrap();
                let mut got = vec![0; value.len()];
                browser.read_exact(&mut got).await.unwrap();
                assert_eq!(got, value);
            }
            service.shutdown().await.unwrap();
            assert_eq!(browser.read(&mut [0; 1]).await.unwrap(), 0);
        };
        let (a, b, ()) = tokio::time::timeout(std::time::Duration::from_secs(4), async {
            tokio::join!(sender, receiver, interaction)
        })
        .await
        .expect("small messages must not wait for a full block");
        a.unwrap();
        b.unwrap();
    }

    #[tokio::test]
    async fn reject_truncated_or_oversized_reply_blocks_before_publishing_bytes() {
        let mut wire = Vec::new();
        let original = vec![b'x'; MAX];
        encode(original.as_slice(), &mut wire).await.unwrap();
        assert!(wire.len() < MAX / 2);
        let mut short = wire.clone();
        short[0..2].copy_from_slice(&128u16.to_be_bytes());
        for broken in [
            &wire[..3],
            &wire[..wire.len() - 1],
            &short,
            &[0, 0, 0, 0],
            &[0x80, 1, 0, 1, 0],
            &[0, 1, 0, 2, 1, 2],
        ] {
            let mut sink = Vec::new();
            assert!(decode(broken, &mut sink).await.is_err());
            assert!(sink.is_empty());
        }
    }
}

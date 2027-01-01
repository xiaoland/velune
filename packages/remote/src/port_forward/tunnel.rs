use super::{Link, Target};
use futures_util::{StreamExt, stream::FuturesUnordered};
use iroh::endpoint::{Connection, RecvStream, SendStream};
use std::time::Duration;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, copy_bidirectional, join},
    net::{TcpListener, TcpStream},
    time::timeout,
};

mod blocks;
mod window;

const MAX_STREAMS: usize = 32;
const CONNECT: Duration = Duration::from_secs(8);
const OPEN: u8 = 1;
const READY: u8 = 0;
const REFUSED: u8 = 1;
const READY_BLOCKS: u8 = 2;

enum Mode {
    Raw,
    EncodeReplies,
    DecodeReplies,
}

enum Socket {
    Local(TcpStream),
    Incoming(SendStream, RecvStream),
}

// Keep the sockets inside this future. Dropping the link synchronously drops
// every in-flight copy (including long-lived WebSocket and event streams).
pub(super) async fn relay(link: &Link, listener: Option<TcpListener>, target: Target) {
    let mut streams = FuturesUnordered::new();
    let mut window = window::SendWindow::default();
    loop {
        tokio::select! {
            biased;
            Some(()) = std::future::poll_fn(|cx| {
                // Socket and QUIC progress drive sampling. A quiet WebSocket
                // must not keep waking a phone just to check a timer.
                window.on_io(&link.connection);
                streams.poll_next_unpin(cx)
            }), if !streams.is_empty() => {}
            socket = accept(listener.as_ref(), &link.connection), if streams.len() < MAX_STREAMS => {
                let Some(socket) = socket else { return };
                streams.push(transfer(link, socket, target));
            }
        }
    }
}

async fn accept(listener: Option<&TcpListener>, connection: &Connection) -> Option<Socket> {
    if let Some(listener) = listener {
        listener
            .accept()
            .await
            .ok()
            .map(|(tcp, _)| Socket::Local(tcp))
    } else {
        connection
            .accept_bi()
            .await
            .ok()
            .map(|(send, recv)| Socket::Incoming(send, recv))
    }
}

async fn transfer(link: &Link, socket: Socket, target: Target) {
    let Ok(Some((mut tcp, send, recv, mode))) = timeout(CONNECT, setup(link, socket, target)).await
    else {
        return;
    };
    let _ = tcp.set_nodelay(true);
    match mode {
        Mode::Raw => {
            let mut stream = join(recv, send);
            let _ = copy_bidirectional(&mut tcp, &mut stream).await;
        }
        Mode::EncodeReplies => {
            let (read, write) = tcp.split();
            let _ = tokio::try_join!(blocks::encode(read, send), blocks::plain(recv, write));
        }
        Mode::DecodeReplies => {
            let (read, write) = tcp.split();
            let _ = tokio::try_join!(blocks::plain(read, send), blocks::decode(recv, write));
        }
    }
}

async fn setup(
    link: &Link,
    socket: Socket,
    target: Target,
) -> Option<(TcpStream, SendStream, RecvStream, Mode)> {
    match socket {
        Socket::Local(mut tcp) => {
            let (mut send, mut recv) = link.connection.open_bi().await.ok()?;
            let ready = open_stream(&mut tcp, &mut send, &mut recv).await.ok()?;
            link.set_unreachable(ready.is_none());
            Some((tcp, send, recv, ready?))
        }
        Socket::Incoming(mut send, mut recv) => {
            let mut preface = [0];
            recv.read_exact(&mut preface).await.ok()?;
            if preface != [OPEN] {
                return None;
            }
            let tcp = timeout(CONNECT / 2, target.connect()).await;
            let Ok(Ok(tcp)) = tcp else {
                link.set_unreachable(true);
                let _ = send.write_all(&[REFUSED]).await;
                let _ = send.finish();
                return None;
            };
            link.set_unreachable(false);
            // Choose once for this TCP stream. A later route change must not
            // change how the other end interprets bytes already in flight.
            let relay = link
                .connection
                .paths()
                .iter()
                .any(|p| p.is_selected() && p.is_relay());
            let (status, mode) = if relay {
                (READY_BLOCKS, Mode::EncodeReplies)
            } else {
                (READY, Mode::Raw)
            };
            send.write_all(&[status]).await.ok()?;
            Some((tcp, send, recv, mode))
        }
    }
}

/// Announce even a silent socket to QUIC. If the client speaks first, send
/// its first buffer while the receiver connects, saving one network round trip
/// on HTTP and TLS. The receiver still only copies to a connected loopback socket.
async fn open_stream(
    local: &mut (impl AsyncRead + Unpin),
    send: &mut (impl AsyncWrite + Unpin),
    recv: &mut (impl AsyncRead + Unpin),
) -> std::io::Result<Option<Mode>> {
    send.write_all(&[OPEN]).await?;
    let status = async {
        match recv.read_u8().await? {
            READY => Ok(Some(Mode::Raw)),
            READY_BLOCKS => Ok(Some(Mode::DecodeReplies)),
            REFUSED => Ok(None),
            _ => Err(std::io::ErrorKind::InvalidData.into()),
        }
    };
    tokio::pin!(status);
    let mut first = [0u8; 8192];
    let n = tokio::select! {
        biased;
        ready = &mut status => return ready,
        read = local.read(&mut first) => read?,
    };
    // Don't cancel a partially completed write when the reply arrives.
    // A refusal may also stop the send stream, so read the status either way.
    let sent = send.write_all(&first[..n]).await;
    let mode = status.await?;
    if mode.is_some() {
        sent?;
    }
    Ok(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_browser_can_send_before_the_service_ack_without_losing_bytes() {
        let (mut browser, mut socket) = tokio::io::duplex(32);
        let (mut send, mut incoming) = tokio::io::duplex(3);
        let (mut reply, mut recv) = tokio::io::duplex(1);
        browser.write_all(b"GET / HTTP/1.1\r\n").await.unwrap();
        let open = open_stream(&mut socket, &mut send, &mut recv);
        let service = async {
            assert_eq!(incoming.read_u8().await.unwrap(), OPEN);
            // The first bytes have to arrive before we acknowledge. The rest
            // must survive the acknowledgement while the write is blocked.
            assert_eq!(incoming.read_u8().await.unwrap(), b'G');
            reply.write_all(&[READY]).await.unwrap();
            let mut rest = [0; 15];
            incoming.read_exact(&mut rest).await.unwrap();
            assert_eq!(&rest, b"ET / HTTP/1.1\r\n");
        };
        let (ready, ()) = timeout(Duration::from_secs(2), async {
            tokio::join!(open, service)
        })
        .await
        .expect("browser request waited for an extra round trip");
        assert!(matches!(ready.unwrap(), Some(Mode::Raw)));
    }
}

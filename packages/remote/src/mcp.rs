use std::{future::Future, pin::Pin, time::Duration};

use iroh::endpoint::{
    Connection, ConnectionError, ReadError, ReadExactError, RecvStream, SendStream,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use velune_mcp::{Code, Envelope, Error, INBOX_REF, InboxPage, Read, Request, Result, Scope};

use crate::{
    MAX_FRAME_BYTES, RemoteError,
    endpoint::NetworkGeneration,
    session_share::PreparedMcp,
    wire::{read_frame, write_frame},
};

pub(crate) const ALPN: &[u8] = b"velune/mcp/2";
const HEARTBEAT: Duration = Duration::from_secs(10);
const MAX_EVENT_FRAME: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct McpContext {
    pub principal: String,
    pub scope: Scope,
}

pub type McpFuture<'a> = Pin<Box<dyn Future<Output = Result> + Send + 'a>>;

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Ingress {
    Legacy(Box<Request>),
    Extended(Extended),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "mcp", rename_all = "snake_case", deny_unknown_fields)]
enum Extended {
    Delegated {
        caller: String,
        request: Box<Request>,
    },
    Subscribe {
        caller: Option<String>,
        after_sequence: u64,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum EventFrame {
    Page { page: InboxPage },
    Error { error: Error },
    Heartbeat,
}

fn delegation_valid(caller: &str) -> bool {
    caller.len() == 64
        && caller
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

pub(crate) fn unsupported() -> Error {
    Error::new(
        Code::Unsupported,
        "设备缺少 velune/mcp/2 所需能力，请升级宿主",
    )
    .with_details(json!({"capability": "velune/mcp/2"}))
}

pub(crate) fn unavailable() -> Error {
    Error::new(Code::Unavailable, "设备当前不可达")
}

fn revoked() -> Error {
    Error::new(Code::Unauthorized, "设备已撤销调用授权")
}

fn request_timeout(default: Duration, request: &Request) -> Duration {
    if matches!(request, Request::Discover(_) | Request::Configure(_)) {
        default.max(Duration::from_secs(60))
    } else {
        default
    }
}

pub(crate) async fn serve(network: &NetworkGeneration, connection: Connection) {
    let peer = connection.remote_id().to_string();
    let Ok(Ok((mut send, ingress))) = tokio::time::timeout(network.timeout, async {
        let (send, mut receive) = connection
            .accept_bi()
            .await
            .map_err(|_| RemoteError::Unavailable)?;
        let ingress = read_frame::<Ingress>(&mut receive, MAX_FRAME_BYTES).await?;
        Ok::<_, RemoteError>((send, ingress))
    })
    .await
    else {
        return;
    };

    let prepare = |request: &Request, caller: Option<&str>| {
        if caller.is_some_and(|caller| !delegation_valid(caller)) {
            return Err(Error::new(Code::InvalidArgument, "无效的委托身份"));
        }
        let access = network.service.access().map_err(|_| unavailable())?;
        crate::service::ServiceState::check_generation(&access, network.id)
            .map_err(|_| unavailable())?;
        network
            .service
            .session_shares
            .prepare_mcp(&peer, request, caller)
    };

    let (request, caller) = match ingress {
        Ingress::Legacy(request) => (*request, None),
        Ingress::Extended(Extended::Delegated { caller, request }) => (*request, Some(caller)),
        Ingress::Extended(Extended::Subscribe {
            caller,
            after_sequence,
        }) => {
            let request = Request::Read(Read::new(INBOX_REF.into()));
            match prepare(&request, caller.as_deref()) {
                Ok((prepared, revocation)) => {
                    serve_events(
                        &mut send,
                        prepared,
                        revocation,
                        after_sequence,
                        network.timeout,
                    )
                    .await;
                }
                Err(error) => {
                    let _ =
                        send_event(&mut send, EventFrame::Error { error }, network.timeout).await;
                }
            }
            let _ = send.finish();
            let _ = tokio::time::timeout(network.timeout, send.stopped()).await;
            return;
        }
    };
    let _ = tokio::time::timeout(request_timeout(network.timeout, &request), async {
        match prepare(&request, caller.as_deref()) {
            Ok((prepared, mut revocation)) => {
                let result = tokio::select! {
                    biased;
                    _ = revocation.changed() => Err(revoked()),
                    result = prepared.execute(request) => result,
                };
                if *revocation.borrow() {
                    write_frame(&mut send, Envelope::from(Err(revoked()))).await?;
                } else {
                    tokio::select! {
                        biased;
                        _ = revocation.changed() => {
                            let _ = send.reset(1u8.into());
                            return Ok(());
                        }
                        sent = write_frame(&mut send, Envelope::from(result)) => sent?,
                    }
                }
            }
            Err(error) => write_frame(&mut send, Envelope::from(Err(error))).await?,
        }
        let _ = send.stopped().await;
        Ok::<(), RemoteError>(())
    })
    .await;
}

async fn serve_events(
    send: &mut SendStream,
    prepared: PreparedMcp,
    mut revocation: tokio::sync::watch::Receiver<bool>,
    mut after_sequence: u64,
    timeout: Duration,
) {
    let Some(mut changes) = prepared.event_changes() else {
        let _ = send_event(
            send,
            EventFrame::Error {
                error: unsupported(),
            },
            timeout,
        )
        .await;
        return;
    };
    tokio::select! {
        biased;
        _ = revocation.changed() => {
            let _ = send.reset(1u8.into());
        }
        _ = stream_pages(send, &prepared, &mut changes, &mut after_sequence, timeout) => {}
    };
}

async fn stream_pages(
    send: &mut SendStream,
    prepared: &PreparedMcp,
    changes: &mut tokio::sync::watch::Receiver<()>,
    after_sequence: &mut u64,
    timeout: Duration,
) -> Result<()> {
    let mut opening = true;
    loop {
        changes.borrow_and_update();
        let request = Request::Read(Read {
            cursor: Some(after_sequence.to_string()),
            limit: Some(20),
            ..Read::new(INBOX_REF.into())
        });
        let page = match tokio::time::timeout(timeout, prepared.execute(request)).await {
            Ok(Ok(value)) => {
                serde_json::from_value::<InboxPage>(value).map_err(|_| unavailable())?
            }
            Ok(Err(error)) => {
                send_event(send, EventFrame::Error { error }, timeout).await?;
                return Ok(());
            }
            Err(_) => return Err(unavailable()),
        };
        *after_sequence = velune_mcp::inbox_sequence(Some(&page.next_cursor))?;
        let more = page.has_more;
        if opening || page.gap || !page.events.is_empty() {
            send_event(send, EventFrame::Page { page }, timeout).await?;
            opening = false;
        }
        if more {
            continue;
        }
        loop {
            tokio::select! {
                changed = changes.changed() => {
                    changed.map_err(|_| unavailable())?;
                    break;
                }
                _ = send.stopped() => return Ok(()),
                _ = tokio::time::sleep(HEARTBEAT) => send_event(send, EventFrame::Heartbeat, timeout).await?,
            }
        }
    }
}

async fn send_event(send: &mut SendStream, frame: EventFrame, timeout: Duration) -> Result<()> {
    let bytes = crate::wire::encode(&frame, MAX_EVENT_FRAME).map_err(|_| unavailable())?;
    tokio::time::timeout(timeout, async {
        send.write_all(&(bytes.len() as u32).to_be_bytes())
            .await
            .map_err(|_| unavailable())?;
        send.write_all(&bytes).await.map_err(|_| unavailable())
    })
    .await
    .map_err(|_| unavailable())?
}

pub struct McpEventStream {
    _connection: Connection,
    receive: RecvStream,
    first: Option<InboxPage>,
    timeout: Duration,
}

impl McpEventStream {
    pub async fn next_page(&mut self) -> Result<InboxPage> {
        if let Some(page) = self.first.take() {
            return Ok(page);
        }
        self.receive_page(false).await
    }

    async fn receive_page(&mut self, opening: bool) -> Result<InboxPage> {
        loop {
            let frame = tokio::time::timeout(self.timeout, async {
                let mut size = [0; 4];
                self.receive.read_exact(&mut size).await.map_err(|error| {
                    let declined = matches!(error, ReadExactError::FinishedEarly(0))
                        || matches!(error, ReadExactError::ReadError(ReadError::ConnectionLost(
                            ConnectionError::ApplicationClosed(ref close)
                        )) if close.error_code == 0u8.into() && close.reason.is_empty());
                    if opening && declined {
                        unsupported()
                    } else {
                        unavailable()
                    }
                })?;
                let size = u32::from_be_bytes(size) as usize;
                if size > MAX_EVENT_FRAME {
                    return Err(unavailable());
                }
                let mut bytes = vec![0; size];
                self.receive
                    .read_exact(&mut bytes)
                    .await
                    .map_err(|_| unavailable())?;
                serde_json::from_slice::<EventFrame>(&bytes).map_err(|_| unavailable())
            })
            .await
            .map_err(|_| unavailable())??;
            match frame {
                EventFrame::Page { page } => return Ok(page),
                EventFrame::Error { error } => return Err(error),
                EventFrame::Heartbeat => {}
            }
        }
    }
}

pub(crate) async fn subscribe(
    endpoint: &iroh::Endpoint,
    address: iroh::EndpointAddr,
    timeout: Duration,
    caller: Option<&str>,
    after_sequence: u64,
) -> Result<McpEventStream> {
    let connection = connect(endpoint, address, timeout).await?;
    let receive = tokio::time::timeout(timeout, async {
        let (mut send, receive) = connection.open_bi().await.map_err(|_| unavailable())?;
        write_frame(
            &mut send,
            Ingress::Extended(Extended::Subscribe {
                caller: caller.map(str::to_owned),
                after_sequence,
            }),
        )
        .await
        .map_err(|_| unavailable())?;
        Ok(receive)
    })
    .await
    .map_err(|_| unavailable())??;
    let mut stream = McpEventStream {
        _connection: connection,
        receive,
        first: None,
        timeout: timeout.max(HEARTBEAT * 2),
    };
    let first = tokio::time::timeout(timeout, stream.receive_page(true))
        .await
        .map_err(|_| unavailable())??;
    stream.first = Some(first);
    Ok(stream)
}

async fn connect(
    endpoint: &iroh::Endpoint,
    address: iroh::EndpointAddr,
    timeout: Duration,
) -> Result<Connection> {
    let connection = tokio::time::timeout(timeout, async {
        endpoint
            .connect_with_opts(
                address,
                ALPN,
                iroh::endpoint::ConnectOptions::new()
                    .with_additional_alpns(vec![crate::session_share::ALPN.to_vec()]),
            )
            .await
            .map_err(|_| unavailable())?
            .await
            .map_err(|_| unavailable())
    })
    .await
    .map_err(|_| unavailable())??;
    if connection.alpn() != ALPN {
        connection.close(0u8.into(), b"MCP v2 required");
        return Err(unsupported());
    }
    Ok(connection)
}

pub(crate) async fn call_as(
    endpoint: &iroh::Endpoint,
    address: iroh::EndpointAddr,
    timeout: Duration,
    caller: Option<&str>,
    request: Request,
) -> Result {
    let connection = connect(endpoint, address, timeout).await?;
    let changed = request.mutates();
    let extended = caller.is_some() || matches!(request, Request::Watch(_));
    let transport_error = || {
        if changed {
            Error::new(
                Code::OutcomeUnknown,
                "设备未返回写入回执，请复用原幂等键或引用查询",
            )
        } else {
            unavailable()
        }
    };
    let timeout = request_timeout(timeout, &request);
    let ingress = match caller {
        Some(caller) => Ingress::Extended(Extended::Delegated {
            caller: caller.to_owned(),
            request: Box::new(request),
        }),
        None => Ingress::Legacy(Box::new(request)),
    };
    tokio::time::timeout(timeout, async {
        let (mut send, mut receive) = connection.open_bi().await.map_err(|_| unavailable())?;
        write_frame(&mut send, ingress)
            .await
            .map_err(|_| transport_error())?;
        let reply = if extended {
            let bytes = receive
                .read_to_end(MAX_FRAME_BYTES)
                .await
                .map_err(|_| transport_error())?;
            if bytes.is_empty() {
                return Err(unsupported());
            }
            tokio::task::spawn_blocking(move || serde_json::from_slice::<Envelope>(&bytes))
                .await
                .map_err(|_| transport_error())?
                .map_err(|_| transport_error())?
        } else {
            read_frame::<Envelope>(&mut receive, MAX_FRAME_BYTES)
                .await
                .map_err(|_| transport_error())?
        };
        match reply {
            Envelope::Success { result } => Ok(result),
            Envelope::Failure { error } => Err(error),
        }
    })
    .await
    .map_err(|_| transport_error())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DeviceIdentity, DiscoveryConfig, EndpointConfig, PathPolicy, RelayConfig};

    #[tokio::test]
    async fn old_alpn_negotiates_without_receiving_any_write() {
        let config = EndpointConfig {
            relay: RelayConfig {
                built_in: false,
                urls: vec![],
            },
            discovery: DiscoveryConfig::None,
            path_policy: PathPolicy::Automatic,
            bind_addresses: vec!["127.0.0.1:0".parse().unwrap()],
            local_discovery: false,
            ..EndpointConfig::default()
        };
        let old = crate::endpoint::bind_transport(
            DeviceIdentity::generate("Old synthetic host".into())
                .unwrap()
                .key,
            config.clone(),
            crate::session_share::ALPN,
        )
        .await
        .unwrap();
        let client = crate::endpoint::bind_transport(
            DeviceIdentity::generate("MCP synthetic gateway".into())
                .unwrap()
                .key,
            config,
            ALPN,
        )
        .await
        .unwrap();
        let address = old.addr();
        let target = velune_mcp::Reference::new(
            old.id().to_string(),
            velune_mcp::Object::Turn {
                conversation: "fixture".into(),
                turn: "turn-1".into(),
            },
        );
        let (result, received) = tokio::join!(
            call_as(
                &client,
                address,
                std::time::Duration::from_secs(5),
                None,
                Request::Stop(velune_mcp::Stop {
                    reference: target.to_string(),
                })
            ),
            async {
                let connection =
                    tokio::time::timeout(std::time::Duration::from_secs(6), old.accept())
                        .await
                        .unwrap()
                        .unwrap()
                        .await
                        .unwrap();
                assert_eq!(connection.alpn(), crate::session_share::ALPN);
                connection.accept_bi().await
            },
        );
        assert!(received.is_err(), "no v1 request stream should be opened");
        let error = result.unwrap_err();
        assert_eq!(error.code, Code::Unsupported);
        assert_eq!(error.details.unwrap()["capability"], "velune/mcp/2");
    }

    struct InboxHost {
        changes: tokio::sync::watch::Sender<()>,
        events: std::sync::Mutex<Vec<(String, Event)>>,
    }

    use crate::{
        DeviceStore, RemoteAccessService, SharedActions, SharedFuture, SharedSession,
        SharedSessionHandler,
    };
    use velune_mcp::{Event, EventKind, Object, Reference, TerminalState, Watch};

    impl SharedSessionHandler for InboxHost {
        fn mcp_event_changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
            Some(self.changes.subscribe())
        }

        fn mcp(&self, caller: McpContext, request: Request) -> McpFuture<'_> {
            Box::pin(async move {
                let Request::Read(read) = request else {
                    return Ok(json!({"delivery":"pull"}));
                };
                let after = velune_mcp::inbox_sequence(read.cursor.as_deref())?;
                let events: Vec<_> = self.events.lock().unwrap().iter()
                    .filter(|(principal, event)| event.sequence > after
                        && caller.principal.ends_with(principal)
                        && matches!(event.conversation_ref.parse(),
                            Ok(Reference::Device { object: Object::Conversation(id), .. })
                                if matches!(&caller.scope, Scope::Sessions(s) if s.get(&id).is_some_and(|a| a.read))))
                    .map(|(_, event)| event.clone())
                    .collect();
                let cursor = events.last().map_or(after, |event| event.sequence);
                Ok(json!(InboxPage {
                    reference: INBOX_REF.into(),
                    events,
                    next_cursor: cursor.to_string(),
                    has_more: false,
                    gap: after < 1,
                    earliest_cursor: (after < 1).then(|| "1".to_owned()),
                }))
            })
        }

        fn read(&self, _: SharedSession) -> SharedFuture<'_> {
            unreachable!()
        }
        fn send(&self, _: SharedSession, _: String) -> SharedFuture<'_> {
            unreachable!()
        }
        fn stop(&self, _: SharedSession, _: String) -> SharedFuture<'_> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn delegated_event_stream_replays_pushes_and_is_revoked() {
        use std::sync::Arc;
        let timeout = Duration::from_secs(5);
        let config = EndpointConfig {
            relay: RelayConfig::default(),
            discovery: DiscoveryConfig::None,
            local_discovery: false,
            bind_addresses: vec!["127.0.0.1:0".parse().unwrap()],
            request_timeout: timeout,
            ..Default::default()
        };
        let service = RemoteAccessService::bind(
            DeviceIdentity::generate("MCP event fixture".into()).unwrap(),
            config.clone(),
            Arc::new(DeviceStore::memory()),
            None,
        )
        .await
        .unwrap();
        let host = service.network().unwrap().endpoint().unwrap();
        let client = crate::endpoint::bind_transport(
            DeviceIdentity::generate("MCP event gateway".into())
                .unwrap()
                .key,
            config,
            ALPN,
        )
        .await
        .unwrap();
        let gateway = client.id().to_string();
        let backend = Arc::new(InboxHost {
            changes: tokio::sync::watch::channel(()).0,
            events: Default::default(),
        });
        service
            .grant_sessions(
                &gateway,
                vec![(
                    SharedSession {
                        runtime_id: "r".into(),
                        conversation_id: "shared".into(),
                    },
                    SharedActions {
                        read: true,
                        send: true,
                        stop: false,
                    },
                )],
                backend.clone(),
            )
            .unwrap();
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let reference = |conversation: &str| {
            Reference::new(
                host.id().to_string(),
                Object::Turn {
                    conversation: conversation.into(),
                    turn: "turn".into(),
                },
            )
            .to_string()
        };
        let event = |sequence, conversation: &str| Event {
            event_id: format!("event-{sequence}"),
            sequence,
            revision: sequence,
            turn_ref: reference(conversation),
            conversation_ref: Reference::new(
                host.id().to_string(),
                Object::Conversation(conversation.into()),
            )
            .to_string(),
            kind: EventKind::Finished {
                terminal_state: TerminalState::Completed,
            },
        };
        backend.events.lock().unwrap().extend([
            (a.clone(), event(2, "shared")),
            (a.clone(), event(3, "private")),
            (b.clone(), event(4, "shared")),
        ]);
        let watch = |conversation| {
            Request::Watch(Watch {
                turn_ref: reference(conversation),
                enabled: true,
                auto_wake: true,
            })
        };
        assert_eq!(
            call_as(&client, host.addr(), timeout, Some(&a), watch("private"))
                .await
                .unwrap_err()
                .code,
            Code::Unauthorized
        );
        assert_eq!(
            call_as(&client, host.addr(), timeout, Some(&a), watch("shared"))
                .await
                .unwrap()["delivery"],
            "pull"
        );
        let mut stream = subscribe(&client, host.addr(), timeout, Some(&a), 0)
            .await
            .unwrap();
        let initial = stream.next_page().await.unwrap();
        assert!(initial.gap);
        assert_eq!(initial.events, vec![event(2, "shared")]);
        backend
            .events
            .lock()
            .unwrap()
            .push((a.clone(), event(5, "shared")));
        backend.changes.send_modify(|_| {});
        let pushed = tokio::time::timeout(timeout, stream.next_page())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(pushed.events, vec![event(5, "shared")]);

        drop(stream);
        backend
            .events
            .lock()
            .unwrap()
            .push((a.clone(), event(6, "shared")));
        let mut stream = subscribe(&client, host.addr(), timeout, Some(&a), 5)
            .await
            .unwrap();
        assert_eq!(
            stream.next_page().await.unwrap().events,
            vec![event(6, "shared")]
        );
        let mut other = subscribe(&client, host.addr(), timeout, Some(&b), 0)
            .await
            .unwrap();
        assert_eq!(
            other.next_page().await.unwrap().events,
            vec![event(4, "shared")]
        );
        service.revoke_session_grant(&gateway).unwrap();
        backend
            .events
            .lock()
            .unwrap()
            .push((a.clone(), event(7, "shared")));
        backend.changes.send_modify(|_| {});
        assert!(
            tokio::time::timeout(Duration::from_secs(2), stream.next_page())
                .await
                .unwrap()
                .is_err()
        );
        assert_eq!(
            call_as(
                &client,
                host.addr(),
                timeout,
                Some(&a),
                Request::Read(Read::new(INBOX_REF.into()))
            )
            .await
            .unwrap_err()
            .code,
            Code::Unauthorized
        );
        match subscribe(&client, host.addr(), timeout, Some(&b), 4).await {
            Err(error) => assert_eq!(error.code, Code::Unauthorized),
            Ok(_) => panic!("revoked stream opened"),
        }
        service.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_slice_one_host_rejects_extended_stream_frames() {
        let config = EndpointConfig {
            relay: RelayConfig::default(),
            discovery: DiscoveryConfig::None,
            local_discovery: false,
            bind_addresses: vec!["127.0.0.1:0".parse().unwrap()],
            ..Default::default()
        };
        let endpoint = |name: &str| {
            crate::endpoint::bind_transport(
                DeviceIdentity::generate(name.into()).unwrap().key,
                config.clone(),
                ALPN,
            )
        };
        let old = endpoint("slice one").await.unwrap();
        let client = endpoint("new relay").await.unwrap();
        let (new, previous) = tokio::join!(
            subscribe(&client, old.addr(), Duration::from_secs(5), None, 0),
            async {
                let connection = old.accept().await.unwrap().await.unwrap();
                let (_send, mut receive) = connection.accept_bi().await.unwrap();
                read_frame::<Request>(&mut receive, MAX_FRAME_BYTES).await
            },
        );
        match new {
            Err(error) => assert_eq!(error.code, Code::Unsupported, "{error:?}"),
            Ok(_) => panic!("old host opened a stream"),
        }
        assert!(previous.is_err());
    }
}

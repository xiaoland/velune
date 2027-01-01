use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use velune_mcp::{Code, Error, Event, INBOX_REF, InboxPage, inbox_sequence};
use velune_remote::SessionShareClient;

use super::{
    https_url,
    oauth::{Auth, Token},
    secret,
};

#[derive(Clone)]
pub(super) struct Caller {
    pub(super) principal: String,
    binding: Option<String>,
    bearer: Arc<str>,
    expires: u64,
}

impl Caller {
    pub(super) fn new(auth: &Auth, token: &Token, bearer: &str) -> Self {
        let binding = token
            .velune_delegation
            .as_ref()
            .filter(|value| {
                !value.is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
            })
            .cloned();
        let namespace = serde_json::json!([
            &auth.issuer,
            &auth.subject,
            &auth.resource,
            &token.client_id,
            &binding,
        ]);
        Self {
            principal: format!("{:x}", Sha256::digest(namespace.to_string())),
            binding,
            bearer: Arc::from(bearer),
            expires: token.exp.unwrap_or_default(),
        }
    }
}

pub(super) fn decode_cursor(cursor: Option<&str>) -> velune_mcp::Result<BTreeMap<String, u64>> {
    let Some(cursor) = cursor else {
        return Ok(BTreeMap::new());
    };
    let invalid = || Error::new(Code::InvalidArgument, "无效的 Relay 收件箱游标");
    if cursor.len() > 32 * 1024 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(cursor).map_err(|_| invalid())?;
    let cursors: BTreeMap<String, u64> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if cursors.values().any(|sequence| *sequence > i64::MAX as u64) {
        return Err(invalid());
    }
    Ok(cursors)
}

pub(super) fn encode_cursor(cursors: &BTreeMap<String, u64>) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(cursors).expect("cursor map"))
}

pub(super) fn merge_pages(
    mut cursors: BTreeMap<String, u64>,
    pages: BTreeMap<String, InboxPage>,
    limit: usize,
) -> velune_mcp::Result<InboxPage> {
    let mut earliest = cursors.clone();
    let mut gap = false;
    let mut has_more = false;
    let mut queues = Vec::new();
    for (device, page) in pages {
        let after = inbox_sequence(Some(&page.next_cursor))?;
        if page.gap {
            gap = true;
            earliest.insert(
                device.clone(),
                inbox_sequence(page.earliest_cursor.as_deref())?,
            );
        }
        if page.events.is_empty() {
            cursors.insert(device.clone(), after);
        }
        has_more |= page.has_more;
        queues.push((device, page.events.into_iter().peekable()));
    }
    let mut events = Vec::with_capacity(limit);
    while events.len() < limit {
        let next = queues
            .iter_mut()
            .filter_map(|(device, queue)| {
                let sequence = queue.peek()?.sequence;
                Some((device, queue, sequence))
            })
            .min_by_key(|(_, _, sequence)| *sequence);
        let Some((device, queue, sequence)) = next else {
            break;
        };
        cursors.insert(device.clone(), sequence);
        events.push(queue.next().expect("peeked event"));
    }
    has_more |= queues.iter_mut().any(|(_, queue)| queue.peek().is_some());
    Ok(InboxPage {
        reference: INBOX_REF.into(),
        events,
        has_more,
        gap,
        next_cursor: encode_cursor(&cursors),
        earliest_cursor: gap.then(|| encode_cursor(&earliest)),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WebhookConfig {
    url: String,
    secret_file: PathBuf,
}

pub(super) struct Webhook {
    url: reqwest::Url,
    key: String,
}

pub(super) type Webhooks = BTreeMap<String, Arc<Webhook>>;

pub(super) async fn load_webhooks(
    configs: BTreeMap<String, WebhookConfig>,
    state: &Path,
) -> Result<Webhooks> {
    let mut webhooks = BTreeMap::new();
    for (binding, config) in configs {
        ensure!(
            !binding.is_empty()
                && binding.trim() == binding
                && !binding.chars().any(char::is_control),
            "invalid MCP event webhook binding ID"
        );
        let url = https_url(&config.url).context("invalid MCP event webhook URL")?;
        let key = secret(&config.secret_file)
            .await
            .context("MCP event webhook secret_file")?;
        ensure!(
            key.len() >= 32,
            "MCP event webhook secret must be at least 32 bytes"
        );
        webhooks.insert(binding, Arc::new(Webhook { url, key }));
    }
    if !webhooks.is_empty() {
        match tokio::fs::metadata(state.join("mcp-events")).await {
            Ok(metadata) => ensure!(
                metadata.is_dir(),
                "MCP event state path must be a directory"
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("checking MCP event state directory"),
        }
    }
    Ok(webhooks)
}

#[derive(Clone)]
pub(super) struct Router(Arc<Inner>);

struct Inner {
    webhooks: Webhooks,
    http: reqwest::Client,
    auth: Arc<Auth>,
    state: PathBuf,
    active: Mutex<BTreeMap<(String, String), Worker>>,
}

struct Worker {
    credentials: tokio::sync::watch::Sender<Caller>,
    rewind: tokio::sync::mpsc::UnboundedSender<u64>,
    task: tokio::task::JoinHandle<()>,
}

impl Router {
    pub(super) async fn new(webhooks: Webhooks, state: &Path, auth: Arc<Auth>) -> Result<Self> {
        let state = state.join("mcp-events");
        if !webhooks.is_empty() {
            tokio::fs::create_dir_all(&state).await?;
        }
        Ok(Self(Arc::new(Inner {
            webhooks,
            auth,
            state,
            active: Mutex::default(),
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()?,
        })))
    }

    pub(super) fn activate(
        &self,
        caller: &Caller,
        device: &str,
        client: Arc<SessionShareClient>,
        relay: &str,
        rewind_to: u64,
    ) -> bool {
        let Some(binding) = &caller.binding else {
            return false;
        };
        let Some(webhook) = self.0.webhooks.get(binding).cloned() else {
            return false;
        };
        let Ok(mut active) = self.0.active.lock() else {
            return false;
        };
        active.retain(|_, worker| !worker.task.is_finished());
        let identity = (caller.principal.clone(), device.to_owned());
        if let Some(worker) = active.get(&identity) {
            worker.credentials.send_replace(caller.clone());
            if rewind_to != u64::MAX {
                let _ = worker.rewind.send(rewind_to);
            }
        } else {
            let (credentials, current) = tokio::sync::watch::channel(caller.clone());
            let (rewind, rewinds) = tokio::sync::mpsc::unbounded_channel();
            let _ = rewind.send(rewind_to);
            let state_name = serde_json::json!([&identity.0, &identity.1, webhook.url.as_str()]);
            let state = self
                .0
                .state
                .join(format!("{:x}", Sha256::digest(state_name.to_string())));
            let stream = EventStream {
                auth: self.0.auth.clone(),
                http: self.0.http.clone(),
                client,
                relay: relay.to_owned(),
                principal: caller.principal.clone(),
                device: device.to_owned(),
                webhook,
                state,
            };
            let task = tokio::spawn(stream.run(current, rewinds));
            active.insert(
                identity,
                Worker {
                    credentials,
                    rewind,
                    task,
                },
            );
        }
        true
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

struct EventStream {
    auth: Arc<Auth>,
    http: reqwest::Client,
    client: Arc<SessionShareClient>,
    relay: String,
    principal: String,
    device: String,
    webhook: Arc<Webhook>,
    state: PathBuf,
}

impl EventStream {
    async fn run(
        self,
        credentials: tokio::sync::watch::Receiver<Caller>,
        mut rewinds: tokio::sync::mpsc::UnboundedReceiver<u64>,
    ) {
        let Self {
            auth,
            http,
            client,
            relay,
            principal,
            device,
            webhook,
            state,
        } = self;
        let mut after = tokio::fs::read_to_string(&state)
            .await
            .ok()
            .and_then(|value| inbox_sequence(Some(&value)).ok())
            .unwrap_or_default();
        let mut persisted = after;
        let mut retry = Duration::from_secs(1);
        loop {
            while let Ok(rewind) = rewinds.try_recv() {
                after = after.min(rewind);
            }
            if credentials.borrow().expires <= now() {
                return;
            }
            match client
                .subscribe_mcp(&device, &relay, Some(&principal), after)
                .await
            {
                Err(error) if matches!(error.code, Code::Unauthorized | Code::Unsupported) => {
                    return;
                }
                Err(_) => {}
                Ok(mut stream) => loop {
                    let lease =
                        Duration::from_secs(credentials.borrow().expires.saturating_sub(now()));
                    let page = tokio::select! {
                        result = stream.next_page() => match result {
                            Ok(page) => page,
                            Err(_) => break,
                        },
                        rewind = rewinds.recv() => {
                            let Some(rewind) = rewind else { return };
                            after = after.min(rewind);
                            break;
                        },
                        _ = tokio::time::sleep(lease) => break,
                    };
                    let mut delivered = true;
                    for event in page.events {
                        let caller = credentials.borrow().clone();
                        match auth.identity(&caller.bearer).await {
                            Ok(Some(current)) if current.principal == principal => {}
                            Ok(_) => return,
                            Err(_) => {
                                delivered = false;
                                break;
                            }
                        }
                        if post(&http, &webhook, &event).await.is_err() {
                            delivered = false;
                            break;
                        }
                        after = event.sequence;
                    }
                    if delivered {
                        let Ok(cursor) = inbox_sequence(Some(&page.next_cursor)) else {
                            return;
                        };
                        after = cursor;
                        retry = Duration::from_secs(1);
                    }
                    if after != persisted {
                        let path = state.clone();
                        match tokio::task::spawn_blocking(move || persist(&path, after)).await {
                            Ok(Ok(())) => persisted = after,
                            _ => tracing::warn!("MCP event cursor write failed"),
                        }
                    }
                    if !delivered {
                        break;
                    }
                },
            }
            tokio::select! {
                rewind = rewinds.recv() => {
                    let Some(rewind) = rewind else { return };
                    after = after.min(rewind);
                },
                _ = tokio::time::sleep(retry) => {},
            }
            retry = (retry * 2).min(Duration::from_secs(30));
        }
    }
}

fn persist(path: &Path, after: u64) -> Result<()> {
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("cursor directory"))?;
    write!(file, "{after}")?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn sign(key: &[u8], timestamp: u64, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC key");
    mac.update(timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    format!("sha256={:x}", mac.finalize().into_bytes())
}

async fn post(http: &reqwest::Client, webhook: &Webhook, event: &Event) -> Result<()> {
    let body = serde_json::to_vec(event)?;
    let timestamp = now();
    let response = http
        .post(webhook.url.clone())
        .header("Content-Type", "application/json")
        .header("X-Velune-Event-Id", &event.event_id)
        .header("X-Velune-Timestamp", timestamp)
        .header(
            "X-Velune-Signature",
            sign(webhook.key.as_bytes(), timestamp, &body),
        )
        .body(body)
        .send()
        .await?;
    ensure!(response.status().is_success(), "webhook delivery rejected");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use velune_mcp::{EventKind, TerminalState};

    fn event(device: &str, sequence: u64) -> Event {
        Event {
            event_id: format!("{device}:{sequence}"),
            sequence,
            revision: 1,
            turn_ref: format!("velune://devices/{device}/conversations/c/turns/t"),
            conversation_ref: format!("velune://devices/{device}/conversations/c"),
            kind: EventKind::Finished {
                terminal_state: TerminalState::Completed,
            },
        }
    }

    #[test]
    fn relay_cursor_keeps_unreturned_devices_and_gaps_replayable() {
        let page = |device, last, gap| InboxPage {
            reference: INBOX_REF.into(),
            events: vec![event(device, last)],
            gap,
            earliest_cursor: gap.then(|| "3".into()),
            next_cursor: last.to_string(),
            has_more: false,
        };
        let pages = BTreeMap::from([
            ("a".into(), page("a", 9, false)),
            ("b".into(), page("b", 7, true)),
        ]);
        let result = merge_pages(BTreeMap::new(), pages, 1).unwrap();
        assert_eq!(result.events, vec![event("b", 7)]);
        assert!(result.has_more && result.gap);
        assert_eq!(
            decode_cursor(Some(&result.next_cursor)).unwrap(),
            BTreeMap::from([("b".into(), 7)])
        );
        assert_eq!(
            decode_cursor(result.earliest_cursor.as_deref()).unwrap(),
            BTreeMap::from([("b".into(), 3)])
        );
        let preserved = merge_pages(
            BTreeMap::from([("offline".into(), 42)]),
            BTreeMap::from([("b".into(), page("b", 7, false))]),
            10,
        )
        .unwrap();
        assert_eq!(
            decode_cursor(Some(&preserved.next_cursor)).unwrap(),
            BTreeMap::from([("b".into(), 7), ("offline".into(), 42)])
        );
        assert!(decode_cursor(Some("invalid")).is_err());
    }

    #[test]
    fn same_oauth_account_uses_pull_without_a_trusted_independent_binding() {
        let fixture = |subject: &str| Auth {
            http: reqwest::Client::new(),
            issuer: "https://fixture".into(),
            subject: subject.into(),
            resource: "https://relay.example/mcp".into(),
            introspection_url: String::new(),
            scope: "control".into(),
            client_id: "introspection".into(),
            client_secret: String::new(),
        };
        let mut token: Token =
            serde_json::from_value(json!({"active":true,"client_id":"mcp-client","exp":1000}))
                .unwrap();
        let auth = fixture("same-account");
        let account = Caller::new(&auth, &token, "opaque-1");
        let new_token = Caller::new(&auth, &token, "opaque-2");
        assert!(account.binding.is_none());
        assert_eq!(account.principal, new_token.principal);
        assert_ne!(
            account.principal,
            Caller::new(&fixture("other-account"), &token, "opaque-2").principal
        );
        token.velune_delegation = Some("chat-one".into());
        let chat_one = Caller::new(&auth, &token, "opaque-2");
        token.velune_delegation = Some("chat-two".into());
        let chat_two = Caller::new(&auth, &token, "opaque-2");
        assert_ne!(account.principal, chat_one.principal);
        assert_ne!(chat_one.principal, chat_two.principal);
        assert_eq!(chat_one.binding.as_deref(), Some("chat-one"));
    }

    #[test]
    fn webhook_signature_covers_timestamp_and_original_event_bytes() {
        assert_eq!(
            sign(b"fixture-key", 1700000000, b"{\"type\":\"turn.finished\"}"),
            "sha256=db3b671e9e6ac3a6cb18f359e40fa45cf7c106fc202f0db5820767452907ad6a",
        );
    }

    #[tokio::test]
    async fn adapter_posts_one_thin_event_with_verifiable_headers() {
        use axum::{
            Router,
            body::Bytes,
            http::{HeaderMap, StatusCode},
            routing::post as route,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/callback", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let key = "synthetic-callback-binding-key-for-test";
        let expected = event("device", 17);
        let (received, observed) = tokio::sync::mpsc::channel(1);
        let app = Router::new().route(
            "/callback",
            route(move |headers: HeaderMap, body: Bytes| {
                let expected = expected.clone();
                let received = received.clone();
                async move {
                    assert_eq!(headers["x-velune-event-id"], expected.event_id);
                    let timestamp = headers["x-velune-timestamp"]
                        .to_str()
                        .unwrap()
                        .parse()
                        .unwrap();
                    assert_eq!(
                        headers["x-velune-signature"],
                        sign(key.as_bytes(), timestamp, &body)
                    );
                    assert_eq!(serde_json::from_slice::<Event>(&body).unwrap(), expected);
                    received.send(()).await.unwrap();
                    StatusCode::NO_CONTENT
                }
            }),
        );
        let server = tokio::spawn(async { axum::serve(listener, app).await.unwrap() });
        post(
            &reqwest::Client::new(),
            &Webhook {
                url,
                key: key.into(),
            },
            &event("device", 17),
        )
        .await
        .unwrap();
        let mut observed = observed;
        assert_eq!(observed.recv().await, Some(()));
        server.abort();
    }
}

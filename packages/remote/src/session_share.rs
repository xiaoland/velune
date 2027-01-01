use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use velune_application_api::{Command, DeliveryClass};

use crate::{
    DeviceIdentity, EndpointConfig, MAX_FRAME_BYTES, RemoteAccessService, RemoteError, Result,
    endpoint::{NetworkGeneration, bind_transport},
    identity::random_id,
    store::parse_peer,
    wire::{read_frame, write_frame},
};

pub(crate) const ALPN: &[u8] = b"velune/session-share/2";
const REQUEST_LIMIT: usize = 72 * 1024;
const RESPONSE_LIMIT: usize = 512 * 1024;
const MAX_RECEIPTS: usize = 4096;

#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedSession {
    pub runtime_id: String,
    pub conversation_id: String,
}

pub use velune_mcp::SessionAccess as SharedActions;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedGrant {
    pub id: String,
    pub sessions: BTreeMap<String, SharedActions>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum SharedRequest {
    Inspect,
    InspectControl,
    Control {
        grant: String,
        operation: Option<String>,
        #[serde(default)]
        use_composer_target: bool,
        command: Box<Command>,
    },
    ControlReceipt {
        grant: String,
        operation: String,
    },
    Read {
        grant: String,
        session: String,
    },
    Send {
        grant: String,
        session: String,
        operation: String,
        text: String,
    },
    Stop {
        grant: String,
        session: String,
        operation: String,
        turn: String,
    },
    Receipt {
        grant: String,
        session: String,
        operation: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum SharedReply {
    Grant(SharedGrant),
    ControlGrant(String),
    Details(Value),
    Pending,
    Completed(std::result::Result<Value, SharedError>),
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum SharedError {
    #[error("session share or action is not authorized")]
    Unauthorized,
    #[error("this request conflicts with a previous operation or current turn")]
    Conflict,
    #[error("session share is temporarily unavailable")]
    Unavailable,
    #[error("invalid session share request")]
    Invalid,
    #[error("{0}")]
    Application(velune_application_api::Failure),
}

pub type SharedFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = std::result::Result<Value, SharedError>> + Send + 'a>,
>;

pub trait SharedSessionHandler: Send + Sync {
    fn mcp_event_changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        None
    }
    fn mcp(
        &self,
        _caller: crate::McpContext,
        _request: velune_mcp::Request,
    ) -> crate::McpFuture<'_> {
        Box::pin(async { Err(crate::mcp::unsupported()) })
    }
    fn read(&self, session: SharedSession) -> SharedFuture<'_>;
    fn send(&self, session: SharedSession, text: String) -> SharedFuture<'_>;
    fn stop(&self, session: SharedSession, turn: String) -> SharedFuture<'_>;
}

/// The wire flag only affects SendTurn. All other commands execute as supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendTarget {
    Command,
    Composer,
}

pub trait SharedControlHandler: Send + Sync {
    fn mcp_event_changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        None
    }
    fn mcp(
        &self,
        _caller: crate::McpContext,
        _request: velune_mcp::Request,
    ) -> crate::McpFuture<'_> {
        Box::pin(async { Err(crate::mcp::unsupported()) })
    }
    fn execute(&self, command: Command, target: SendTarget) -> SharedFuture<'_>;
}

pub fn permits_session_control(command: &Command) -> bool {
    matches!(
        command,
        Command::ReadConfiguration
            | Command::LoadMoreConversations { .. }
            | Command::ShowArchivedConversations { .. }
            | Command::SearchConversations { .. }
            | Command::FindConversation { .. }
            | Command::ReadRuntimeModels { .. }
            | Command::ReadRuntimeHomeDirectory { .. }
            | Command::ListRuntimeWorkspaces { .. }
            | Command::OpenConversation { .. }
            | Command::ReadConversation { .. }
            | Command::ReadMessagePayloads { .. }
            | Command::ReadComposerTargetBasis { .. }
            | Command::ReadComposerChoices
            | Command::SetNextTurnIntent { .. }
            | Command::CreateConversation { .. }
            | Command::SendTurn { .. }
            | Command::ForkConversation { .. }
            | Command::EditMessage { .. }
            | Command::UploadAttachment { .. }
            | Command::ReadAttachment { .. }
            | Command::Cancel { .. }
    )
}

type Reply = std::result::Result<SharedReply, SharedError>;

#[derive(Default)]
pub(crate) struct SessionShares(pub(crate) Mutex<GatewayGrants>);

#[derive(Default)]
pub(crate) struct GatewayGrants {
    sessions: BTreeMap<String, Arc<Grant>>,
    controls: BTreeMap<String, Arc<Grant>>,
    configurations: BTreeMap<String, Arc<Grant>>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, uniffi::Record)]
pub struct McpGatewayAuthorization {
    pub session_share: bool,
    pub session_control: bool,
    pub device_configuration: bool,
}

impl GatewayGrants {
    pub(crate) fn revoke_gateway(&mut self, gateway_id: &str) {
        for grant in [
            self.sessions.remove(gateway_id),
            self.controls.remove(gateway_id),
            self.configurations.remove(gateway_id),
        ]
        .into_iter()
        .flatten()
        {
            grant.revoke();
        }
    }

    pub(crate) fn authorization(&self, gateway_id: &str) -> McpGatewayAuthorization {
        McpGatewayAuthorization {
            session_share: self.sessions.contains_key(gateway_id),
            session_control: self.controls.contains_key(gateway_id),
            device_configuration: self.configurations.contains_key(gateway_id),
        }
    }
}

struct Grant {
    id: String,
    mode: GrantMode,
    revoked: tokio::sync::watch::Sender<bool>,
    receipts: Mutex<BTreeMap<String, Receipt>>,
}

impl Grant {
    fn revoke(&self) {
        self.revoked.send_replace(true);
    }
}

enum GrantMode {
    Sessions {
        sessions: BTreeMap<String, (SharedSession, SharedActions)>,
        handler: Arc<dyn SharedSessionHandler>,
    },
    Control(Arc<dyn SharedControlHandler>),
}

struct Receipt {
    session: Option<String>,
    fingerprint: [u8; 32],
    result: Option<std::result::Result<Value, SharedError>>,
}

mod client;
mod grants;
mod mcp_access;

pub use client::SessionShareClient;
pub use grants::DeviceGrant;
pub(crate) use mcp_access::PreparedMcp;

fn identifier(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

enum Work {
    Send(Arc<dyn SharedSessionHandler>, SharedSession, String),
    Stop(Arc<dyn SharedSessionHandler>, SharedSession, String),
    Control(Arc<dyn SharedControlHandler>, Box<Command>, SendTarget),
}

fn fingerprint(request: &SharedRequest) -> std::result::Result<[u8; 32], SharedError> {
    let body = serde_json::to_vec(request).map_err(|_| SharedError::Invalid)?;
    Ok(Sha256::digest(body).into())
}

impl SessionShares {
    fn prepare(
        &self,
        caller: &str,
        request: SharedRequest,
        fingerprint: Option<[u8; 32]>,
    ) -> std::result::Result<Prepared, SharedError> {
        let grants = self.0.lock().map_err(|_| SharedError::Unavailable)?;
        if matches!(
            request,
            SharedRequest::InspectControl
                | SharedRequest::Control { .. }
                | SharedRequest::ControlReceipt { .. }
        ) {
            let grant = grants
                .controls
                .get(caller)
                .ok_or(SharedError::Unauthorized)?;
            let GrantMode::Control(handler) = &grant.mode else {
                unreachable!()
            };
            return match &request {
                SharedRequest::InspectControl => Ok(Prepared::Immediate(
                    SharedReply::ControlGrant(grant.id.clone()),
                )),
                SharedRequest::ControlReceipt {
                    grant: id,
                    operation,
                } if id == &grant.id => grant.receipt(None, operation),
                SharedRequest::Control {
                    grant: id,
                    operation,
                    use_composer_target,
                    command,
                } if id == &grant.id && permits_session_control(command) => {
                    match (command.delivery_class(), operation) {
                        (DeliveryClass::Observation, None) => {
                            Ok(Prepared::ControlRead(handler.clone(), command.clone()))
                        }
                        (DeliveryClass::Effect, Some(operation)) => grant.admit(
                            None,
                            operation,
                            fingerprint.ok_or(SharedError::Invalid)?,
                            Work::Control(
                                handler.clone(),
                                command.clone(),
                                if *use_composer_target
                                    && matches!(**command, Command::SendTurn { .. })
                                {
                                    SendTarget::Composer
                                } else {
                                    SendTarget::Command
                                },
                            ),
                        ),
                        _ => Err(SharedError::Invalid),
                    }
                }
                SharedRequest::ControlReceipt { .. } => {
                    Ok(Prepared::Immediate(SharedReply::Unknown))
                }
                _ => Err(SharedError::Unauthorized),
            };
        }
        let grant = grants
            .sessions
            .get(caller)
            .ok_or(SharedError::Unauthorized)?;
        let GrantMode::Sessions { sessions, handler } = &grant.mode else {
            unreachable!()
        };
        if matches!(request, SharedRequest::Inspect) {
            return Ok(Prepared::Immediate(SharedReply::Grant(SharedGrant {
                id: grant.id.clone(),
                sessions: sessions
                    .iter()
                    .map(|(id, (_, actions))| (id.clone(), *actions))
                    .collect(),
            })));
        }
        let (grant_id, session_id) = match &request {
            SharedRequest::Read { grant, session }
            | SharedRequest::Send { grant, session, .. }
            | SharedRequest::Stop { grant, session, .. }
            | SharedRequest::Receipt { grant, session, .. } => (grant, session),
            _ => unreachable!(),
        };
        if grant_id != &grant.id {
            return if matches!(request, SharedRequest::Receipt { .. }) {
                Ok(Prepared::Immediate(SharedReply::Unknown))
            } else {
                Err(SharedError::Unauthorized)
            };
        }
        let (session, actions) = sessions.get(session_id).ok_or(SharedError::Unauthorized)?;
        match &request {
            SharedRequest::Read { .. } if actions.read => {
                Ok(Prepared::Read(handler.clone(), session.clone()))
            }
            SharedRequest::Receipt { operation, .. } => grant.receipt(Some(session_id), operation),
            SharedRequest::Send {
                operation, text, ..
            } if actions.send => {
                if text.trim().is_empty() || text.len() > 64 * 1024 {
                    return Err(SharedError::Invalid);
                }
                grant.admit(
                    Some(session_id),
                    operation,
                    fingerprint.ok_or(SharedError::Invalid)?,
                    Work::Send(handler.clone(), session.clone(), text.clone()),
                )
            }
            SharedRequest::Stop {
                operation, turn, ..
            } if actions.stop => {
                if !identifier(turn, 512) {
                    return Err(SharedError::Invalid);
                }
                grant.admit(
                    Some(session_id),
                    operation,
                    fingerprint.ok_or(SharedError::Invalid)?,
                    Work::Stop(handler.clone(), session.clone(), turn.clone()),
                )
            }
            _ => Err(SharedError::Unauthorized),
        }
    }
}

fn receipt_reply(receipt: &Receipt) -> SharedReply {
    receipt
        .result
        .as_ref()
        .map_or(SharedReply::Pending, |r| SharedReply::Completed(r.clone()))
}

enum Prepared {
    Immediate(SharedReply),
    Read(Arc<dyn SharedSessionHandler>, SharedSession),
    ControlRead(Arc<dyn SharedControlHandler>, Box<Command>),
    Effect(Arc<Grant>, String, Work),
}

impl Grant {
    fn receipt(
        &self,
        session: Option<&str>,
        operation: &str,
    ) -> std::result::Result<Prepared, SharedError> {
        let receipts = self.receipts.lock().map_err(|_| SharedError::Unavailable)?;
        let reply = receipts
            .get(operation)
            .filter(|receipt| receipt.session.as_deref() == session)
            .map_or(SharedReply::Unknown, receipt_reply);
        Ok(Prepared::Immediate(reply))
    }

    fn admit(
        self: &Arc<Self>,
        session: Option<&str>,
        operation: &str,
        fingerprint: [u8; 32],
        work: Work,
    ) -> std::result::Result<Prepared, SharedError> {
        if !identifier(operation, 128) {
            return Err(SharedError::Invalid);
        }
        let mut receipts = self.receipts.lock().map_err(|_| SharedError::Unavailable)?;
        if let Some(previous) = receipts.get(operation) {
            if previous.fingerprint != fingerprint {
                return Err(SharedError::Conflict);
            }
            return Ok(Prepared::Immediate(receipt_reply(previous)));
        }
        if receipts.len() >= MAX_RECEIPTS {
            return Err(SharedError::Unavailable);
        }
        receipts.insert(
            operation.into(),
            Receipt {
                session: session.map(str::to_owned),
                fingerprint,
                result: None,
            },
        );
        Ok(Prepared::Effect(self.clone(), operation.into(), work))
    }
}

impl Prepared {
    async fn execute(self) -> Reply {
        match self {
            Self::Immediate(reply) => Ok(reply),
            Self::Read(handler, session) => Ok(SharedReply::Details(handler.read(session).await?)),
            Self::ControlRead(handler, command) => Ok(SharedReply::Details(
                handler.execute(*command, SendTarget::Command).await?,
            )),
            Self::Effect(grant, operation, work) => {
                tokio::spawn(async move {
                    let result = match work {
                        Work::Send(handler, session, text) => handler.send(session, text).await,
                        Work::Stop(handler, session, turn) => handler.stop(session, turn).await,
                        Work::Control(handler, command, target) => {
                            handler.execute(*command, target).await
                        }
                    };
                    if let Ok(mut receipts) = grant.receipts.lock()
                        && let Some(receipt) = receipts.get_mut(&operation)
                    {
                        receipt.result = Some(result);
                    }
                });
                Ok(SharedReply::Pending)
            }
        }
    }
}

pub(crate) async fn serve(network: &NetworkGeneration, connection: iroh::endpoint::Connection) {
    let peer = connection.remote_id().to_string();
    let limit = network
        .service
        .session_shares
        .0
        .lock()
        .ok()
        .and_then(|grants| {
            if grants.controls.contains_key(&peer) {
                Some(MAX_FRAME_BYTES)
            } else {
                grants.sessions.contains_key(&peer).then_some(REQUEST_LIMIT)
            }
        });
    let Some(limit) = limit else {
        connection.close(1u8.into(), b"session share unavailable");
        return;
    };
    let _ = tokio::time::timeout(network.timeout, async {
        let (mut send, mut recv) = connection
            .accept_bi()
            .await
            .map_err(|_| RemoteError::Unavailable)?;
        let request = read_frame::<SharedRequest>(&mut recv, limit).await?;
        let (request, fingerprint) = if matches!(
            request,
            SharedRequest::Send { .. }
                | SharedRequest::Stop { .. }
                | SharedRequest::Control {
                    operation: Some(_),
                    ..
                }
        ) {
            tokio::task::spawn_blocking(move || {
                let hash = fingerprint(&request).ok();
                (request, hash)
            })
            .await
            .map_err(|_| RemoteError::Unavailable)?
        } else {
            (request, None)
        };
        let preparation = {
            let access = network.service.access()?;
            crate::service::ServiceState::check_generation(&access, network.id)?;
            network
                .service
                .session_shares
                .prepare(&peer, request, fingerprint)
        };
        let result = match preparation {
            Ok(prepared) => prepared.execute().await,
            Err(error) => Err(error),
        };
        write_frame(&mut send, result).await?;
        let _ = send.stopped().await;
        Ok::<(), RemoteError>(())
    })
    .await;
}

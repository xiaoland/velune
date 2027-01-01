use std::sync::Arc;

use serde_json::{Value, json};
use velune_application::ApplicationService;
use velune_application_api::{
    ApplicationReply, ClientViewId, Command, ComposerContextKey, ComposerTargetChoices,
    ComposerTargetRequest, DeliveredBlock, ExecutionContext, Failure, NextTurn, Response,
    conversation::MessageRole, resolve_next_turn,
};
use velune_remote::{
    McpContext, McpFuture, SendTarget, SharedActions, SharedControlHandler, SharedError,
    SharedFuture, SharedSession, SharedSessionHandler,
};

use super::{
    VeluneRemoteEndpoint,
    session_control::{SessionControl, SessionGrant},
};
use crate::BindingError;

#[cfg(all(test, unix))]
#[path = "session_share_tests.rs"]
mod tests;

#[derive(Clone, uniffi::Record)]
pub struct BindingSessionShare {
    pub runtime_id: String,
    pub conversation_id: String,
    pub read: bool,
    pub send: bool,
    pub stop: bool,
}

#[derive(Clone, uniffi::Record)]
pub struct BindingMcpGatewayAuthorization {
    pub session_share: bool,
    pub session_control: bool,
    pub device_configuration: bool,
}

#[uniffi::export]
pub fn normalize_mcp_gateway_url(value: String) -> Result<String, BindingError> {
    Ok(velune_remote::validate_mcp_gateway_url(&value)?.into())
}

#[uniffi::export]
pub fn normalize_mcp_gateway(
    config: velune_remote::McpGatewayConfig,
) -> Result<velune_remote::McpGatewayConfig, BindingError> {
    Ok(config.validated(None)?)
}

#[uniffi::export]
impl VeluneRemoteEndpoint {
    pub fn read_mcp_gateway(&self) -> Result<velune_remote::McpGatewayState, BindingError> {
        Ok(self.owner.service.mcp_gateway_state()?)
    }

    pub fn update_mcp_gateway(
        &self,
        config: Option<velune_remote::McpGatewayConfig>,
        expected_revision: Option<u64>,
    ) -> Result<velune_remote::McpGatewayState, BindingError> {
        Ok(self
            .owner
            .service
            .update_mcp_gateway(config, expected_revision)?)
    }

    pub fn share_sessions_with_gateway(
        &self,
        gateway_id: String,
        sessions: Vec<BindingSessionShare>,
        expected_gateway_revision: u64,
    ) -> Result<String, BindingError> {
        let application = self
            .owner
            .shared_application
            .clone()
            .ok_or_else(BindingError::unavailable)?;
        let control = SessionControl::new(
            application.clone(),
            sessions
                .iter()
                .map(|item| SessionGrant {
                    runtime_id: item.runtime_id.clone(),
                    conversation_id: item.conversation_id.clone(),
                })
                .collect(),
            ClientViewId("session-share".into()),
        )
        .map_err(|_| BindingError::invalid("所选会话共享无效"))?;
        if self
            .owner
            .runtime
            .block_on(control.list())
            .map_err(|_| BindingError::unavailable())?
            .len()
            != sessions.len()
        {
            return Err(BindingError::invalid("部分所选会话已不存在"));
        }
        let sessions = sessions
            .into_iter()
            .map(|item| {
                (
                    SharedSession {
                        runtime_id: item.runtime_id,
                        conversation_id: item.conversation_id,
                    },
                    SharedActions {
                        read: item.read,
                        send: item.send,
                        stop: item.stop,
                    },
                )
            })
            .collect();
        Ok(self.owner.service.grant_sessions_expected(
            &gateway_id,
            sessions,
            Arc::new(Host(control, application)),
            Some(expected_gateway_revision),
        )?)
    }

    pub fn allow_mcp_session_control(
        &self,
        gateway_id: String,
        expected_gateway_revision: u64,
    ) -> Result<String, BindingError> {
        let application = self
            .owner
            .shared_application
            .clone()
            .ok_or_else(BindingError::unavailable)?;
        let view = ClientViewId(format!("mcp-session-control:{gateway_id}"));
        Ok(self.owner.service.grant_device_expected(
            &gateway_id,
            Arc::new(DeviceControl { application, view }),
            velune_remote::DeviceGrant::SessionControl,
            Some(expected_gateway_revision),
        )?)
    }

    pub fn allow_mcp_device_configuration(
        &self,
        gateway_id: String,
        expected_gateway_revision: u64,
    ) -> Result<String, BindingError> {
        let application = self
            .owner
            .shared_application
            .clone()
            .ok_or_else(BindingError::unavailable)?;
        let view = ClientViewId(format!("mcp-device-configuration:{gateway_id}"));
        Ok(self.owner.service.grant_device_expected(
            &gateway_id,
            Arc::new(DeviceControl { application, view }),
            velune_remote::DeviceGrant::DeviceConfiguration,
            Some(expected_gateway_revision),
        )?)
    }

    pub fn revoke_mcp_device_configuration(&self, gateway_id: String) -> Result<(), BindingError> {
        Ok(self
            .owner
            .service
            .revoke_device_configuration(&gateway_id)?)
    }

    pub fn mcp_gateway_authorization(
        &self,
        gateway_id: String,
    ) -> Result<BindingMcpGatewayAuthorization, BindingError> {
        let state = self.owner.service.mcp_gateway_authorization(&gateway_id)?;
        Ok(BindingMcpGatewayAuthorization {
            session_share: state.session_share,
            session_control: state.session_control,
            device_configuration: state.device_configuration,
        })
    }

    pub fn revoke_mcp_gateway_access(&self, gateway_id: String) -> Result<(), BindingError> {
        Ok(self.owner.service.revoke_gateway_access(&gateway_id)?)
    }

    pub fn revoke_mcp_session_control(&self, gateway_id: String) -> Result<(), BindingError> {
        Ok(self.owner.service.revoke_session_control(&gateway_id)?)
    }

    pub fn revoke_gateway_session_share(&self, gateway_id: String) -> Result<(), BindingError> {
        Ok(self.owner.service.revoke_session_grant(&gateway_id)?)
    }
}

struct Host(SessionControl, ApplicationService);

fn project_failure(error: Failure) -> SharedError {
    SharedError::Application(error)
}

impl SharedSessionHandler for Host {
    fn mcp_event_changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        Some(self.1.mcp_event_changes())
    }

    fn mcp(&self, caller: McpContext, request: velune_mcp::Request) -> McpFuture<'_> {
        Box::pin(self.1.call_mcp(
            velune_application::McpCaller::remote(caller.principal, caller.scope),
            request,
        ))
    }

    fn read(&self, session: SharedSession) -> SharedFuture<'_> {
        Box::pin(async move {
            let snapshot = self
                .0
                .detail(&session.conversation_id)
                .await
                .map_err(project_failure)?;
            let messages = snapshot.messages.iter().filter(|m| matches!(m.role, MessageRole::User | MessageRole::Assistant))
                .rev().filter_map(|message| {
                    let text = message.blocks.iter().filter_map(|block| match block {
                        DeliveredBlock::Text { text } => Some(text.chars().take(1500).collect::<String>()),
                        _ => None,
                    }).take(4).collect::<Vec<_>>().join("\n");
                    if text.is_empty() { return None; }
                    Some(json!({"role":message.role,"id":message.id,"text":text,"complete":message.completed}))
                }).take(12).collect::<Vec<_>>();
            Ok(json!({
                "id": snapshot.conversation.id,
                "title": snapshot.conversation.title,
                "state": snapshot.run_state,
                "active_turn": snapshot.transcript_turns.iter().rev().find(|turn| turn.is_running).map(|turn| &turn.id),
                "awaiting_user": !snapshot.pending_interactions.is_empty(),
                "recent_messages": messages.into_iter().rev().collect::<Vec<_>>()
            }))
        })
    }

    fn send(&self, session: SharedSession, text: String) -> SharedFuture<'_> {
        Box::pin(async move {
            let message_id = self
                .0
                .send(&session.conversation_id, text, None)
                .await
                .map_err(project_failure)?;
            Ok(json!({"state":"accepted", "message_id":message_id}))
        })
    }

    fn stop(&self, session: SharedSession, turn: String) -> SharedFuture<'_> {
        Box::pin(async move {
            self.0
                .stop_shared_turn(&session.conversation_id, turn)
                .await
                .map_err(project_failure)?;
            Ok(json!({"state":"stop_requested"}))
        })
    }
}

struct DeviceControl {
    application: ApplicationService,
    view: ClientViewId,
}

impl SharedControlHandler for DeviceControl {
    fn mcp_event_changes(&self) -> Option<tokio::sync::watch::Receiver<()>> {
        Some(self.application.mcp_event_changes())
    }

    fn mcp(&self, caller: McpContext, request: velune_mcp::Request) -> McpFuture<'_> {
        Box::pin(self.application.call_mcp(
            velune_application::McpCaller::remote(caller.principal, caller.scope),
            request,
        ))
    }

    fn execute(&self, command: Command, target: SendTarget) -> SharedFuture<'_> {
        let application = self.application.clone();
        let view = self.view.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                control::execute(application, view, command, target)
            })
            .await
            .map_err(|_| SharedError::Unavailable)?
        })
    }
}

mod control;

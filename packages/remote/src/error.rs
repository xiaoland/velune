use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "camelCase")]
pub enum RemoteError {
    #[error("远控配置无效")]
    Configuration,
    #[error("连接设置已被另一调用修改，请重新读取")]
    ConfigurationConflict,
    #[error("MCP 网关已被另一调用修改，当前修订号为 {current_revision}")]
    McpGatewayConflict { current_revision: u64 },
    #[error("无法读取或安全保存设备身份")]
    IdentityStorage,
    #[error("远控状态无法读取或保存；不兼容格式需要显式迁移，应用不会自动清空旧状态")]
    StateStorage,
    #[error("配对事务未授权、已失效或不可查询")]
    PairingUnavailable,
    #[error("无法生成设备随机材料")]
    Randomness,
    #[error("配对邀请无效或已使用")]
    InvalidInvitation,
    #[error("配对邀请已过期")]
    ExpiredInvitation,
    #[error("设备未获授权或授权已撤销")]
    Unauthorized,
    #[error("对端身份与预期设备不符，可能存在地址冲突或中间人干扰")]
    PeerMismatch,
    #[error("远控连接不可用")]
    Unavailable,
    #[error("远控请求超时；已接纳的业务可能仍在执行")]
    Timeout,
    #[error("远控协议数据无效")]
    Protocol,
    #[error("远控协议版本不兼容")]
    IncompatibleVersion,
    #[error("对端 wire {peer}，本机 wire {local}。请用同一 develop 构建两端。")]
    ApplicationWireMismatch { local: u16, peer: u16 },
    #[error("对端未报告应用 wire，本机 wire {local}。请用同一 develop 构建两端。")]
    ApplicationWireUnreported { local: u16 },
    #[error("执行端已重启，旧请求结果未知；不得自动重发")]
    ServerRestarted,
    #[error("远控请求标识无效")]
    InvalidRequestId,
    #[error("同一请求标识已用于不同的命令")]
    RequestIdConflict,
    #[error("远控容量已满，请稍后重试或复用已有请求会话")]
    Capacity,
    #[error("远控帧超过大小上限")]
    FrameTooLarge,
    #[error("远控连接已断开")]
    Closed,
    #[error("对端已关闭远程控制，请在该设备的设备设置中打开后重试")]
    IngressDisabled,
    #[error("请在对方设备的“端口转发”中允许可信设备发起转发")]
    PortForwardDisabled,
    #[error("请输入 1 到 65535 的端口号，或使用 localhost、127.0.0.1 或 [::1] 的本地网页链接")]
    InvalidForwardTarget,
    #[error("本机服务端口须为 1 到 65535 的数字")]
    InvalidServicePort,
    #[error("监听端口须为 1 到 65535 的数字，留空可自动选择")]
    InvalidListenPort,
    #[error("无法监听该端口，请更换端口或留空自动选择")]
    ListenPortUnavailable,
    #[error("此端口已用于转发，不能再作为本机的目标服务")]
    PortForwardLoop,
    #[error("执行端未装配业务处理器")]
    NoHandler,
}

pub type Result<T> = std::result::Result<T, RemoteError>;

impl RemoteError {
    pub fn class(self, may_have_executed: bool) -> velune_application_api::FailureClass {
        use velune_application_api::FailureClass as Class;
        match self {
            Self::Closed | Self::Unavailable | Self::Timeout | Self::ServerRestarted
                if may_have_executed =>
            {
                Class::OutcomeUnknown
            }
            Self::Unavailable | Self::Timeout | Self::ServerRestarted => Class::Unavailable,
            Self::ConfigurationConflict
            | Self::McpGatewayConflict { .. }
            | Self::PairingUnavailable
            | Self::ExpiredInvitation => Class::Stale,
            Self::Capacity => Class::Busy,
            Self::Unauthorized | Self::PeerMismatch | Self::PortForwardDisabled => Class::NeedsAuth,
            Self::IngressDisabled => Class::Unsupported,
            Self::Configuration
            | Self::InvalidForwardTarget
            | Self::InvalidServicePort
            | Self::InvalidListenPort
            | Self::PortForwardLoop => Class::RejectedInput,
            Self::ListenPortUnavailable => Class::Busy,
            Self::IncompatibleVersion
            | Self::ApplicationWireMismatch { .. }
            | Self::ApplicationWireUnreported { .. } => Class::Unsupported,
            Self::IdentityStorage | Self::StateStorage => Class::Io,
            Self::Closed => Class::Closed,
            Self::Randomness
            | Self::InvalidInvitation
            | Self::Protocol
            | Self::InvalidRequestId
            | Self::RequestIdConflict
            | Self::FrameTooLarge
            | Self::NoHandler => Class::Defect,
        }
    }

    pub fn failure(self, may_have_executed: bool) -> velune_application_api::Failure {
        use velune_application_api::Failure;
        let mut failure = match self {
            Self::Configuration => Failure::rejected_input("远控配置", self.to_string()),
            Self::InvalidForwardTarget => Failure::rejected_input("目标服务", self.to_string()),
            Self::InvalidServicePort => Failure::rejected_input("本机服务端口", self.to_string()),
            Self::InvalidListenPort => Failure::rejected_input("监听端口", self.to_string()),
            Self::PortForwardLoop => Failure::rejected_input("端口转发", self.to_string()),
            _ => Failure::new(self.class(may_have_executed), self.to_string()),
        }
        .with_code(self.code());
        failure.phase = "remote".into();
        if let Self::McpGatewayConflict { current_revision } = self {
            failure.current_revision = Some(velune_application_api::Revision(current_revision));
        }
        failure
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::Configuration => "configuration",
            Self::ConfigurationConflict | Self::McpGatewayConflict { .. } => {
                "configuration_conflict"
            }
            Self::IdentityStorage => "identity_storage",
            Self::StateStorage => "state_storage",
            Self::PairingUnavailable => "pairing_unavailable",
            Self::Randomness => "randomness",
            Self::InvalidInvitation => "invalid_invitation",
            Self::ExpiredInvitation => "expired_invitation",
            Self::Unauthorized => "unauthorized",
            Self::PeerMismatch => "peer_mismatch",
            Self::Unavailable => "unavailable",
            Self::Timeout => "timeout",
            Self::Protocol => "protocol",
            Self::IncompatibleVersion => "incompatible_version",
            Self::ApplicationWireMismatch { .. } | Self::ApplicationWireUnreported { .. } => {
                "application_wire_mismatch"
            }
            Self::ServerRestarted => "server_restarted",
            Self::InvalidRequestId => "invalid_request_id",
            Self::RequestIdConflict => "request_id_conflict",
            Self::Capacity => "capacity",
            Self::PortForwardDisabled => "port_forward_disabled",
            Self::InvalidForwardTarget => "invalid_forward_target",
            Self::InvalidServicePort => "invalid_service_port",
            Self::InvalidListenPort => "invalid_listen_port",
            Self::ListenPortUnavailable => "listen_port_unavailable",
            Self::PortForwardLoop => "port_forward_loop",
            Self::FrameTooLarge => "frame_too_large",
            Self::Closed => "closed",
            Self::IngressDisabled => "ingress_disabled",
            Self::NoHandler => "no_handler",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use velune_application_api::FailureClass;

    #[test]
    fn remote_failure_keeps_the_producers_reason_and_revision() {
        let configuration = RemoteError::Configuration.failure(false);
        assert_eq!(configuration.class(), FailureClass::RejectedInput);
        assert_eq!(configuration.message, "远控配置无效");
        assert_eq!(configuration.code, "configuration");

        let capacity = RemoteError::Capacity.failure(false);
        assert_eq!(capacity.class(), FailureClass::Busy);
        assert_eq!(
            capacity.message,
            "远控容量已满，请稍后重试或复用已有请求会话"
        );

        assert_eq!(
            RemoteError::IngressDisabled.failure(false).class(),
            FailureClass::Unsupported
        );
        assert_eq!(
            RemoteError::IngressDisabled.failure(false).message,
            "对端已关闭远程控制，请在该设备的设备设置中打开后重试"
        );
        assert_eq!(
            RemoteError::Unauthorized.failure(false).class(),
            FailureClass::NeedsAuth
        );
        assert_eq!(
            RemoteError::Unauthorized.failure(false).message,
            "设备未获授权或授权已撤销"
        );
        assert_eq!(
            RemoteError::PeerMismatch.failure(false).message,
            "对端身份与预期设备不符，可能存在地址冲突或中间人干扰"
        );

        let conflict = RemoteError::McpGatewayConflict {
            current_revision: 42,
        }
        .failure(true);
        assert_eq!(conflict.class(), FailureClass::Stale);
        assert_eq!(
            conflict.current_revision.map(|revision| revision.0),
            Some(42)
        );
    }
}

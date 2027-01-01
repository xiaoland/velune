use super::*;

pub(in crate::local) struct DiagnosticSessionIdentity {
    pub(in crate::local) logical_conversation_id_sha256: String,
    pub(in crate::local) logical_session_id: String,
    pub(in crate::local) native_identity_sha256: String,
    pub(in crate::local) native_session_id: String,
}

pub(in crate::local) fn diagnostic_session_identity(
    runtime_type: RuntimeKind,
    logical_id: &str,
    native_id: &str,
) -> DiagnosticSessionIdentity {
    let logical_session_id = logical_session_id_label(runtime_type, logical_id);
    let native_session_id = session_id_label(runtime_type, native_id);
    DiagnosticSessionIdentity {
        logical_conversation_id_sha256: identity_digest(logical_id),
        logical_session_id,
        native_identity_sha256: identity_digest(native_id),
        native_session_id,
    }
}

fn logical_session_id_label(runtime_type: RuntimeKind, identity: &str) -> String {
    let uuid = match runtime_type {
        RuntimeKind::Pi => pi_session_uuid(identity),
        RuntimeKind::ClaudeCode | RuntimeKind::Codex166 => runtime_session_uuid(identity),
        RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::DeepSeek | RuntimeKind::Cohub => None,
    }
    .or_else(|| {
        identity
            .rsplit_once(':')
            .and_then(|(_, token)| normalized_uuid(token))
    });
    uuid.unwrap_or_else(|| format!("sha256:{}", identity_digest(identity)))
}

fn session_id_label(runtime_type: RuntimeKind, identity: &str) -> String {
    let uuid = match runtime_type {
        RuntimeKind::Pi => pi_session_uuid(identity),
        RuntimeKind::ClaudeCode | RuntimeKind::Codex166 => runtime_session_uuid(identity),
        RuntimeKind::Acp | RuntimeKind::Devin | RuntimeKind::DeepSeek | RuntimeKind::Cohub => None,
    };
    uuid.unwrap_or_else(|| format!("sha256:{}", identity_digest(identity)))
}

fn runtime_session_uuid(identity: &str) -> Option<String> {
    let token = identity
        .strip_prefix("thread-")
        .or_else(|| identity.strip_prefix("thread_"))
        .unwrap_or(identity);
    normalized_uuid(token)
}

fn pi_session_uuid(identity: &str) -> Option<String> {
    let basename = Path::new(identity).file_name()?.to_str()?;
    let stem = basename.strip_suffix(".jsonl")?;
    let token = stem.rsplit_once('_').map_or(stem, |(_, token)| token);
    normalized_uuid(token)
}

fn normalized_uuid(token: &str) -> Option<String> {
    let bytes = token.as_bytes();
    (bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        }))
    .then(|| token.to_ascii_lowercase())
}

pub(super) fn identity_digest(identity: &str) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(identity.as_bytes()))
}

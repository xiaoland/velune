use super::*;

fn fnv1a64(input: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub(in crate::local) fn sanitize_conversation_id(id: &str) -> String {
    if !id.contains('/') && !id.contains('\\') {
        return id.to_owned();
    }
    let hash = fnv1a64(id);
    if let Some((prefix, _)) = id.split_once(':')
        && !prefix.is_empty()
        && !prefix.contains('/')
        && !prefix.contains('\\')
    {
        return format!("{prefix}:redacted:{hash:016x}");
    }
    format!("redacted:{hash:016x}")
}

pub(super) fn sanitize_reference_id(id: &str) -> String {
    if id.contains('/') || id.contains('\\') {
        sanitize_conversation_id(id)
    } else {
        id.to_owned()
    }
}

pub(super) fn sanitize_tool_label(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return "工具调用".into();
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.contains('"')
        || trimmed.contains('\'')
    {
        return "命令执行".into();
    }
    truncate_label(trimmed)
}

pub(super) fn compaction_status(text: &str) -> &'static str {
    if text.contains("取消") || text.contains("cancelled") || text.contains("canceled") {
        "cancelled"
    } else if text.contains("失败") || text.contains("未压缩") || text.contains("failed") {
        "failed"
    } else {
        "completed"
    }
}

pub(super) fn failure_label(failure: RuntimeFailureKind) -> &'static str {
    match failure {
        RuntimeFailureKind::ServerOverloaded => "上游过载",
        RuntimeFailureKind::RateLimited => "触发限流",
        RuntimeFailureKind::Unauthorized => "登录失效",
        RuntimeFailureKind::QuotaExceeded => "额度用尽",
        RuntimeFailureKind::ModelUnavailable => "模型不可用",
        RuntimeFailureKind::InputTooLarge => "输入过长",
        RuntimeFailureKind::Other => "运行时错误",
    }
}

pub(super) fn truncate_label(text: &str) -> String {
    let trimmed = text.trim();
    match trimmed.char_indices().nth(120) {
        Some((end, _)) => trimmed[..end].to_owned(),
        None => trimmed.to_owned(),
    }
}

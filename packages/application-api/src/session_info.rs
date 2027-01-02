//! A shared projection of the session facts available on its execution host.
use crate::{ConversationUsage, ListedConversation, LocalizedText, compact_tokens};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SessionInfoValue {
    Text {
        text: String,
    },
    Localized {
        text: LocalizedText,
    },
    PromptCache {
        cache: velune_conversation::PromptCache,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfoRow {
    pub id: String,
    pub label: LocalizedText,
    pub value: SessionInfoValue,
    pub copy_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfoSection {
    pub id: String,
    pub title: LocalizedText,
    pub rows: Vec<SessionInfoRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub conversation_id: String,
    pub sections: Vec<SessionInfoSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct NativeStore {
    pub path: String,
    pub bytes: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct SessionInfoSource {
    pub listed: ListedConversation,
    pub environment: Option<String>,
    pub usage: Option<ConversationUsage>,
    pub native_store: Option<NativeStore>,
    pub parent_title: Option<String>,
    pub utc_offset_minutes: i32,
}

struct Rows(Vec<SessionInfoRow>, &'static str);

impl Rows {
    fn put(&mut self, key: &str, label: &str, value: SessionInfoValue, copy_text: Option<String>) {
        self.0.push(SessionInfoRow {
            id: format!("{}.{key}", self.1),
            label: LocalizedText::plain(label),
            value,
            copy_text,
        });
    }

    fn text(&mut self, key: &str, label: &str, value: Option<&str>) {
        if let Some(text) = value.filter(|text| !text.trim().is_empty()) {
            self.put(
                key,
                label,
                SessionInfoValue::Text { text: text.into() },
                Some(text.into()),
            );
        }
    }

    fn shown(&mut self, key: &str, label: &str, text: String, copy: String) {
        self.put(key, label, SessionInfoValue::Text { text }, Some(copy));
    }
}

fn section(
    id: &'static str,
    title: &str,
    build: impl FnOnce(&mut Rows),
) -> Option<SessionInfoSection> {
    let mut rows = Rows(Vec::new(), id);
    build(&mut rows);
    (!rows.0.is_empty()).then(|| SessionInfoSection {
        id: id.into(),
        title: LocalizedText::plain(title),
        rows: rows.0,
    })
}

pub fn session_info(source: &SessionInfoSource) -> SessionInfo {
    let listed = &source.listed;
    let summary = &listed.conversation;
    let sections = [
        section("location", "所在位置", |rows| {
            rows.text("environment", "执行环境", source.environment.as_deref());
            rows.text("cwd", "工作目录", summary.cwd.as_deref());
            rows.text("project", "项目", listed.project.as_deref());
            let checkout = match (&listed.worktree_label, &listed.worktree_branch) {
                (Some(label), Some(branch)) => Some(format!("{label} ({branch})")),
                (Some(only), None) | (None, Some(only)) => Some(only.clone()),
                (None, None) => None,
            };
            rows.text("worktree", "Worktree／分支", checkout.as_deref());
            if let Some(parent) = &summary.parent_conversation_id {
                rows.shown(
                    "parent",
                    "父会话",
                    source
                        .parent_title
                        .clone()
                        .unwrap_or_else(|| parent.clone()),
                    parent.clone(),
                );
            }
            rows.text("fork", "分叉自", summary.fork_parent_id.as_deref());
        }),
        section("usage", "用量", |rows| {
            if let Some(ms) = summary.created_at_unix_ms {
                rows.text(
                    "created",
                    "创建时间",
                    Some(&format_time(ms, source.utc_offset_minutes)),
                );
            }
            if let Some(usage) = &source.usage {
                usage_rows(rows, usage);
            }
        }),
        section("identity", "标识与记录", |rows| {
            rows.text("nativeId", "原生 ID", Some(&listed.native_id));
            rows.text("uri", "xURL", listed.agents_uri.as_deref());
            if let Some(store) = source
                .native_store
                .as_ref()
                .filter(|store| !store.path.trim().is_empty())
            {
                let shown = store.bytes.map_or_else(
                    || store.path.clone(),
                    |bytes| format!("{} ({})", store.path, format_bytes(bytes)),
                );
                rows.shown("path", "原生记录位置", shown, store.path.clone());
            }
        }),
    ];
    SessionInfo {
        conversation_id: summary.id.clone(),
        sections: sections.into_iter().flatten().collect(),
    }
}

fn usage_rows(rows: &mut Rows, usage: &ConversationUsage) {
    if let Some(display) = usage.token_display() {
        rows.put(
            "tokens",
            "累计 Token",
            SessionInfoValue::Localized {
                text: display.shown,
            },
            Some(display.exact),
        );
    }
    if let Some(used) = usage.context_tokens {
        let context = match usage.context_window.filter(|window| *window > 0) {
            Some(window) => format!(
                "{} / {}（{}%）",
                compact_tokens(used),
                compact_tokens(window),
                u128::from(used) * 100 / u128::from(window)
            ),
            None => compact_tokens(used),
        };
        rows.shown("context", "上下文占用", context, used.to_string());
    }
    if let Some(cache) = usage.prompt_cache {
        rows.put(
            "promptCache",
            "提示缓存",
            SessionInfoValue::PromptCache { cache },
            None,
        );
    }
    if let Some(cost) = usage.session_cost_micro_usd {
        rows.shown("cost", "费用", format_cost(cost), cost.to_string());
    }
}

fn format_cost(micro_usd: u64) -> String {
    format!(
        "${}.{:04}",
        micro_usd / 1_000_000,
        (micro_usd % 1_000_000) / 100
    )
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// "YYYY-MM-DD HH:MM:SS" in the viewer's offset from UTC.
fn format_time(unix_ms: i64, utc_offset_minutes: i32) -> String {
    let seconds = unix_ms.div_euclid(1000) + i64::from(utc_offset_minutes) * 60;
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests;

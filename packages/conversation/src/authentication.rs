use crate::SettingOption;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LoginProgress {
    pub running: bool,
    pub events: Vec<AuthenticationEvent>,
}

impl LoginProgress {
    pub fn idle() -> Self {
        Self::default()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Enum)]
#[serde(tag = "type")]
pub enum AuthenticationEvent {
    #[serde(rename = "prompt")]
    Asked {
        id: String,
        prompt: AuthenticationPrompt,
    },
    #[serde(rename = "notify")]
    Notified {
        notification: AuthenticationNotification,
    },
    #[serde(rename = "result")]
    Finished {
        ok: bool,
        #[serde(default)]
        error: Option<String>,
        #[serde(default)]
        cancelled: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationPrompt {
    pub kind: String,
    pub text: String,
    pub options: Option<Vec<SettingOption>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationNotification {
    pub kind: String,
    pub id: Option<String>,
    pub text: Option<String>,
    pub url: Option<String>,
    pub instructions: Option<String>,
    pub user_code: Option<String>,
    pub verification_uri: Option<String>,
    pub poll_interval_seconds: Option<u32>,
    pub expires_at_unix_ms: Option<i64>,
}

impl AuthenticationEvent {
    pub fn result(ok: bool, error: Option<String>, cancelled: bool) -> Self {
        Self::Finished {
            ok,
            error,
            cancelled,
        }
    }

    pub fn notify(notification: AuthenticationNotification) -> Self {
        Self::Notified { notification }
    }

    pub fn succeeded(&self) -> bool {
        matches!(self, Self::Finished { ok: true, .. })
    }
}

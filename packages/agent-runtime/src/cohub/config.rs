use crate::{
    execution::ExecutionTarget,
    native::{Error, Result},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub struct CohubEndpointConfig {
    pub api_base_url: Option<String>,
    pub ws_url: Option<String>,
    pub auth_issuer: Option<String>,
    pub auth_client_id: Option<String>,
    pub auth_resource: Option<String>,
    pub auth_scope: Option<String>,
}

impl CohubEndpointConfig {
    pub fn validate(&self) -> Result<()> {
        validate_optional_url(self.api_base_url.as_deref(), &["http", "https"], "API 地址")?;
        validate_optional_url(
            self.ws_url.as_deref(),
            &["ws", "wss", "http", "https"],
            "WebSocket 地址",
        )?;
        validate_optional_url(
            self.auth_issuer.as_deref(),
            &["http", "https"],
            "OIDC Issuer",
        )?;
        for (label, value) in [
            ("OIDC Client ID", self.auth_client_id.as_deref()),
            ("OIDC Resource", self.auth_resource.as_deref()),
            ("OIDC Scope", self.auth_scope.as_deref()),
        ] {
            if let Some(value) = value
                && value.contains('\0')
            {
                return Err(Error::new(format!("{label} 无效")));
            }
        }
        Ok(())
    }
}

fn validate_optional_url(value: Option<&str>, schemes: &[&str], label: &str) -> Result<()> {
    let Some(raw) = value.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    endpoint_url(raw, schemes, label).map(drop)
}

fn endpoint_url(raw: &str, schemes: &[&str], label: &str) -> Result<url::Url> {
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(Error::new(format!("Cohub {label} 不能包含空白或空字符")));
    }
    let Some((_, rest)) = raw.split_once("://") else {
        return Err(Error::new(format!("Cohub {label} 必须包含协议头")));
    };
    let invalid = || {
        Error::new(format!(
            "Cohub {label} 必须是有效的地址，且不能包含认证信息、查询参数或片段"
        ))
    };
    // URL parsing repairs empty authorities, backslashes and empty userinfo.
    // Reject those spellings before the parser normalizes them.
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || authority.ends_with(':')
        || raw.contains('\\')
    {
        return Err(invalid());
    }
    let url = url::Url::parse(raw).map_err(|_| invalid())?;
    if !schemes.contains(&url.scheme()) {
        return Err(Error::new(format!("Cohub {label} 协议不受支持")));
    }
    if !url.has_host() || url.query().is_some() || url.fragment().is_some() {
        return Err(invalid());
    }
    Ok(url)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CohubConfig {
    pub execution: ExecutionTarget,
    pub environment_settings: crate::execution::RuntimeEnvironmentSettings,
    pub os_home: Option<PathBuf>,
    pub node_binary: PathBuf,
    pub config_dir: Option<PathBuf>,
    pub resources_directory: PathBuf,
    pub endpoint: CohubEndpointConfig,
}

impl CohubConfig {
    pub fn validate(&self) -> Result<()> {
        self.execution.validate()?;
        if self.execution.validate_path(&self.node_binary).is_err()
            || self
                .execution
                .validate_path(&self.resources_directory)
                .is_err()
        {
            return Err(Error::new(
                "Cohub 的 Node 可执行文件与资源目录必须为绝对路径",
            ));
        }
        if let Some(dir) = &self.config_dir
            && self.execution.validate_path(dir).is_err()
        {
            return Err(Error::new("Cohub 配置目录必须为绝对路径"));
        }
        if let Some(home) = &self.os_home
            && self.execution.validate_path(home).is_err()
        {
            return Err(Error::new("Cohub HOME 必须为绝对路径"));
        }
        self.endpoint.validate()
    }

    pub(crate) fn helper_request(&self, operation: &str) -> Value {
        json!({
            "operation": operation,
            "configDir": self.config_dir,
            "apiBaseUrl": self.endpoint.api_base_url,
            "wsUrl": self.endpoint.ws_url,
            "authIssuer": self.endpoint.auth_issuer,
            "authClientId": self.endpoint.auth_client_id,
            "authResource": self.endpoint.auth_resource,
            "authScope": self.endpoint.auth_scope,
        })
    }
}

pub fn session_web_url(
    native_id: &str,
    api_base_url: Option<&str>,
    web_base_url: Option<&str>,
) -> Result<url::Url> {
    let clean = |value: &str| {
        !value.is_empty()
            && !matches!(value, "." | "..")
            && !value.contains('/')
            && !value.chars().any(char::is_control)
    };
    let (space, session) = native_id
        .split_once('/')
        .filter(|(space, session)| clean(space) && clean(session))
        .ok_or_else(|| Error::new("Cohub 会话缺少 Space 或会话标识"))?;
    let api = api_base_url.map(|value| value.trim_end_matches('/'));
    let base = web_base_url.unwrap_or(match api {
        None | Some("https://api.cohub.live") => "https://cohub.live",
        Some("https://api-dev.cohub.live") => "https://dev.cohub.live",
        Some(custom) => custom,
    });
    let mut url = endpoint_url(base, &["http", "https"], "网页地址")?;
    url.path_segments_mut()
        .map_err(|_| Error::new("Cohub 网页地址无效"))?
        .pop_if_empty()
        .extend(["spaces", space, "sessions", session]);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cohub_rejects_invalid_endpoints_before_starting_the_helper() {
        for raw in [
            "https://example.test:bad",
            "https://example.test:65536",
            "https://[::1",
            "https://user:secret@example.test",
            "https:///example.test",
            "https://@host",
            "https://host/path?token=secret",
            "https://host/#secret",
            "https://host\\path",
        ] {
            let config = CohubEndpointConfig {
                api_base_url: Some(raw.into()),
                ..Default::default()
            };
            let error = config.validate().unwrap_err();
            assert!(!error.to_string().contains("secret"));
            assert!(session_web_url("a/b", None, Some(raw)).is_err());
        }
        CohubEndpointConfig {
            ws_url: Some("wss://[::1]:444/socket".into()),
            ..Default::default()
        }
        .validate()
        .unwrap();
    }

    #[test]
    fn cohub_session_web_url_preserves_the_deployment_and_both_ids() {
        let id = "space-1/chat-2";
        for (api, web, expected) in [
            (
                None,
                None,
                "https://cohub.live/spaces/space-1/sessions/chat-2",
            ),
            (
                Some("https://api.cohub.live/"),
                None,
                "https://cohub.live/spaces/space-1/sessions/chat-2",
            ),
            (
                Some("https://api-dev.cohub.live"),
                None,
                "https://dev.cohub.live/spaces/space-1/sessions/chat-2",
            ),
            (
                Some("https://self.example/cohub/"),
                None,
                "https://self.example/cohub/spaces/space-1/sessions/chat-2",
            ),
            (
                Some("https://api.self.example"),
                Some("https://chat.self.example/"),
                "https://chat.self.example/spaces/space-1/sessions/chat-2",
            ),
        ] {
            assert_eq!(session_web_url(id, api, web).unwrap().as_str(), expected);
        }
        assert_eq!(
            session_web_url("space#1/chat?two", None, None)
                .unwrap()
                .as_str(),
            "https://cohub.live/spaces/space%231/sessions/chat%3Ftwo"
        );
        assert!(session_web_url("chat-2", None, None).is_err());
        assert!(session_web_url("../chat-2", None, None).is_err());
        assert!(session_web_url(id, None, Some("https://name:secret@example.com")).is_err());
    }
}

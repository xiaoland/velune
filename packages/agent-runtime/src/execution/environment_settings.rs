use std::{ffi::OsStr, fmt, process::Command};

use serde::{Deserialize, Serialize};

use super::{Error, Result};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeEnvironmentSettings {
    pub proxy: Option<RuntimeProxySettings>,
    pub timezone: Option<String>,
    pub locale: Option<String>,
    pub compute_profile: Option<RuntimeComputeProfile>,
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeProxySettings {
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub all_proxy: Option<String>,
    pub no_proxy: Option<String>,
}

impl fmt::Debug for RuntimeProxySettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RuntimeProxySettings")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeComputeProfile {
    pub instance_type: Option<String>,
    pub cpu_cores: Option<u32>,
    pub memory_mib: Option<u32>,
    pub disk_gib: Option<u32>,
}

impl RuntimeEnvironmentSettings {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(proxy) = &self.proxy {
            for raw in [&proxy.http_proxy, &proxy.https_proxy, &proxy.all_proxy]
                .into_iter()
                .flatten()
            {
                let valid = is_token(raw)
                    && raw.contains("://")
                    && url::Url::parse(raw).is_ok_and(|url| {
                        matches!(
                            url.scheme(),
                            "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
                        ) && url.host().is_some()
                    });
                if !valid {
                    return Err(Error::new("运行环境代理 URL 无效".into()));
                }
            }
            if proxy
                .no_proxy
                .as_deref()
                .is_some_and(|raw| raw.chars().any(char::is_control))
            {
                return Err(Error::new("运行环境代理绕过配置无效".into()));
            }
        }
        if self.timezone.as_deref().is_some_and(|raw| !is_token(raw)) {
            return Err(Error::new("运行环境时区无效".into()));
        }
        if self.locale.as_deref().is_some_and(|raw| {
            raw.is_empty()
                || !raw.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'@')
                })
        }) {
            return Err(Error::new("运行环境区域设置无效".into()));
        }
        if let Some(profile) = &self.compute_profile
            && (profile
                .instance_type
                .as_deref()
                .is_some_and(|raw| !is_token(raw))
                || [profile.cpu_cores, profile.memory_mib, profile.disk_gib].contains(&Some(0)))
        {
            return Err(Error::new("运行环境算力配置无效".into()));
        }
        Ok(())
    }

    pub(super) fn variables<'a>(
        &'a self,
        command: &'a Command,
    ) -> Result<Vec<(&'static str, &'a OsStr)>> {
        self.validate()?;
        let mut variables = Vec::new();
        if let Some(proxy) = &self.proxy {
            for (upper, lower, value) in [
                ("HTTP_PROXY", "http_proxy", &proxy.http_proxy),
                ("HTTPS_PROXY", "https_proxy", &proxy.https_proxy),
                ("ALL_PROXY", "all_proxy", &proxy.all_proxy),
                ("NO_PROXY", "no_proxy", &proxy.no_proxy),
            ] {
                if let Some(value) = value {
                    let upper_override = explicit(command, upper);
                    let lower_override = explicit(command, lower);
                    let value = OsStr::new(value);
                    variables.push((upper, upper_override.or(lower_override).unwrap_or(value)));
                    variables.push((lower, lower_override.or(upper_override).unwrap_or(value)));
                }
            }
        }
        if let Some(timezone) = &self.timezone
            && explicit(command, "TZ").is_none()
        {
            variables.push(("TZ", OsStr::new(timezone)));
        }
        if let Some(locale) = &self.locale {
            let lang = explicit(command, "LANG");
            let lc_all = explicit(command, "LC_ALL");
            let locale = OsStr::new(locale);
            variables.push(("LANG", lang.or(lc_all).unwrap_or(locale)));
            variables.push(("LC_ALL", lc_all.or(lang).unwrap_or(locale)));
        }
        Ok(variables)
    }
}

fn explicit<'a>(command: &'a Command, key: &str) -> Option<&'a OsStr> {
    command.get_envs().find_map(|(name, value)| {
        let matches = if cfg!(windows) {
            name.eq_ignore_ascii_case(OsStr::new(key))
        } else {
            name == key
        };
        matches
            .then_some(value)
            .flatten()
            .filter(|value| !value.is_empty())
    })
}

fn is_token(raw: &str) -> bool {
    !raw.is_empty() && !raw.chars().any(|ch| ch.is_whitespace() || ch.is_control())
}

#[cfg(test)]
#[path = "environment_settings_tests.rs"]
mod tests;

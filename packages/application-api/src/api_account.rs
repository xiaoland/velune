#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiAccountService {
    DeepSeek,
    MoonshotCn,
    MoonshotGlobal,
    OpenRouter,
}
impl ApiAccountService {
    /// A key's spending limit and an account's CNY balance cannot back a USD reserve.
    fn can_report_usd_balance(self) -> bool {
        match self {
            Self::DeepSeek | Self::MoonshotGlobal => true,
            Self::MoonshotCn | Self::OpenRouter => false,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::DeepSeek => "DeepSeek",
            Self::MoonshotCn | Self::MoonshotGlobal => "Moonshot",
            Self::OpenRouter => "OpenRouter",
        }
    }
    pub fn host(self) -> &'static str {
        match self {
            Self::DeepSeek => "api.deepseek.com",
            Self::MoonshotCn => "api.moonshot.cn",
            Self::MoonshotGlobal => "api.moonshot.ai",
            Self::OpenRouter => "openrouter.ai",
        }
    }
}
pub fn can_report_usd_balance(source: crate::config::ProviderQuotaSource, endpoint: &str) -> bool {
    source == crate::config::ProviderQuotaSource::ApiAccount
        && api_account_service(endpoint).is_some_and(ApiAccountService::can_report_usd_balance)
}

pub fn api_account_service(endpoint: &str) -> Option<ApiAccountService> {
    let rest = endpoint.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?.to_ascii_lowercase();
    [
        ApiAccountService::DeepSeek,
        ApiAccountService::MoonshotCn,
        ApiAccountService::MoonshotGlobal,
        ApiAccountService::OpenRouter,
    ]
    .into_iter()
    .find(|service| service.host() == authority)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_key_limit_or_cny_account_cannot_back_a_usd_reserve() {
        use crate::config::ProviderQuotaSource::{ApiAccount, None};
        let global = "https://api.moonshot.ai/v1";
        assert!(can_report_usd_balance(ApiAccount, global));
        assert!(!can_report_usd_balance(None, global));
        for endpoint in [
            "https://api.openai.com/v1",
            "https://api.moonshot.cn/v1",
            "https://openrouter.ai/api/v1",
        ] {
            assert!(!can_report_usd_balance(ApiAccount, endpoint));
        }
    }
    #[test]
    fn only_exact_official_origins() {
        assert_eq!(
            api_account_service("https://API.DeepSeek.com/v1"),
            Some(ApiAccountService::DeepSeek)
        );
        assert_eq!(
            api_account_service("https://openrouter.ai/api/v1"),
            Some(ApiAccountService::OpenRouter)
        );
        for other in [
            "http://api.deepseek.com",
            "https://api.deepseek.com.example.com",
            "https://user@api.deepseek.com",
            "https://api.deepseek.com:8443",
            "https://relay.example.com/api.deepseek.com",
            "https://api.kimi.com/coding/",
        ] {
            assert_eq!(api_account_service(other), None, "{other}");
        }
    }
}

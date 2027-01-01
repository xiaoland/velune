use super::*;

#[uniffi::export]
pub fn provider_templates() -> Result<Vec<ProviderTemplate>, BindingError> {
    Ok(velune_application_api::provider_templates())
}

#[cfg(feature = "local-runtime")]
#[uniffi::export]
pub fn default_codex_client_version() -> String {
    velune_application::default_codex_client_version().to_owned()
}

/// "42 秒" / "3 分 05 秒": the one wording for an agent's elapsed time.
#[uniffi::export]
pub fn agent_duration_label(millis: u64) -> String {
    velune_application_api::duration_label(millis)
}

#[uniffi::export]
pub fn acp_session_model(options: Vec<AcpConfigOption>) -> Option<ModelSelection> {
    velune_application_api::acp_session_model(options)
}

#[uniffi::export]
pub fn is_acp_auto_compaction_option(option: AcpConfigOption) -> bool {
    option.is_auto_compaction()
}

#[uniffi::export]
pub fn can_bind_acp_auto_compaction_option(option: AcpConfigOption) -> bool {
    option.can_bind_auto_compaction()
}

#[uniffi::export]
pub fn acp_auto_compaction_accepts(option: AcpConfigOption, value: AcpConfigValue) -> bool {
    option.can_bind_auto_compaction() && option.accepts(&value)
}

#[uniffi::export]
pub fn runtime_new_conversation_choice(
    runtime: RuntimeInstance,
) -> Result<NewConversationChoice, BindingError> {
    velune_application_api::runtime_new_conversation_choice(runtime).map_err(Into::into)
}

#[uniffi::export]
pub fn runtime_default_permission(
    runtime: RuntimeInstance,
) -> Result<AgentPermissionDefault, BindingError> {
    runtime.default_permission().map_err(Into::into)
}

#[uniffi::export]
pub fn runtime_with_default_permission(
    mut runtime: RuntimeInstance,
    permission: AgentPermissionDefault,
) -> Result<RuntimeInstance, BindingError> {
    runtime.set_default_permission(permission)?;
    Ok(runtime)
}

#[uniffi::export]
pub fn runtime_with_new_conversation_choice(
    runtime: RuntimeInstance,
    choice: NewConversationChoice,
) -> Result<RuntimeInstance, BindingError> {
    velune_application_api::runtime_with_new_conversation_choice(runtime, choice)
        .map_err(Into::into)
}

#[uniffi::export]
pub fn runtime_model_auto_compactions(
    runtime: RuntimeInstance,
) -> Result<Vec<ModelAutoCompaction>, BindingError> {
    runtime.model_auto_compactions().map_err(Into::into)
}

#[uniffi::export]
pub fn runtime_start_choice(
    runtime: RuntimeInstance,
    last: Option<RuntimeComposerChoices>,
) -> Result<TurnChoice, BindingError> {
    velune_application_api::runtime_start_choice(runtime, last).map_err(Into::into)
}

#[uniffi::export]
pub fn provider_subscription_template(
    execution_backend: ExecutionBackend,
    request_profile: RequestProfile,
    authentication_source: ProviderAuthenticationSource,
    quota_source: ProviderQuotaSource,
) -> Option<ProviderTemplate> {
    velune_application_api::provider_subscription_template(
        &execution_backend,
        request_profile,
        authentication_source,
        quota_source,
    )
}

#[uniffi::export]
pub fn provider_quota_sources(
    execution_backend: ExecutionBackend,
    authentication_source: ProviderAuthenticationSource,
) -> Vec<ProviderQuotaSource> {
    velune_application_api::provider_quota_sources(execution_backend, authentication_source)
}

#[uniffi::export]
pub fn api_account_service_name(endpoint: String) -> Option<String> {
    velune_application_api::api_account_service(&endpoint).map(|service| service.name().into())
}

#[uniffi::export]
pub fn can_report_usd_balance(source: ProviderQuotaSource, endpoint: String) -> bool {
    velune_application_api::can_report_usd_balance(source, &endpoint)
}

#[uniffi::export]
pub fn provider_billing_service(endpoint: String) -> Option<BillingService> {
    velune_application_api::billing_service(&endpoint)
}

use super::*;
use crate::provider_configuration::ProviderEdit;
impl CoreRuntime {
    pub(super) fn session_uses_gateway(&self, gateway_id: &str) -> bool {
        self.session
            .gateway()
            .is_some_and(|gateway| gateway.config().id == gateway_id)
    }

    pub(super) fn provider_in_use(&self, gateway_id: &str, provider_id: &str) -> bool {
        std::iter::once(&self.session)
            .chain(&self.parked)
            .any(|session| {
                session.executing()
                    && session
                        .gateway()
                        .map(|gateway| gateway.config())
                        .is_some_and(|gateway| {
                            gateway.id == gateway_id
                                && gateway
                                    .providers
                                    .iter()
                                    .any(|provider| provider.id == provider_id)
                        })
            })
    }

    pub(super) fn cleanup_retired_provider(&self, provider: &crate::config::ProviderDefinition) {
        use crate::provider_authentication::AuthenticationMaterial;
        let material = &provider.authentication.material;
        let referenced = self
            .gateways
            .iter()
            .flat_map(|gateway| &gateway.providers)
            .any(
                |current| match (material, &current.authentication.material) {
                    (
                        AuthenticationMaterial::CodexSubscription {
                            credential_id: old, ..
                        },
                        AuthenticationMaterial::CodexSubscription {
                            credential_id: current,
                            ..
                        },
                    )
                    | (
                        AuthenticationMaterial::ClaudeCli {
                            credential_id: old, ..
                        },
                        AuthenticationMaterial::ClaudeCli {
                            credential_id: current,
                            ..
                        },
                    ) => old == current,
                    _ => false,
                },
            );
        if referenced {
            return;
        }
        let result = match material {
            AuthenticationMaterial::CodexSubscription { credential_id, .. } => {
                crate::subscription_auth::remove(&self.options.home_directory, credential_id)
            }
            AuthenticationMaterial::ClaudeCli {
                credential_id,
                configured,
                ..
            } => {
                if *configured
                    && let crate::config::ExecutionBackend::ClaudeCli { binary } =
                        &provider.execution_backend
                {
                    let result = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(RuntimeError::from)
                        .and_then(|runtime| {
                            runtime
                                .block_on(crate::claude_cli::logout(
                                    binary,
                                    &crate::claude_cli::directory(
                                        &self.options.home_directory,
                                        credential_id,
                                    ),
                                ))
                                .map_err(|()| RuntimeError::invalid("旧订阅认证清理失败"))
                        });
                    if let Err(error) = result {
                        tracing::warn!(event = "subscription_cleanup_failed", detail = %error);
                    }
                }
                crate::claude_cli::remove(&self.options.home_directory, credential_id)
                    .map_err(RuntimeError::from)
            }
            _ => Ok(()),
        };
        if let Err(error) = result {
            tracing::warn!(event = "subscription_cleanup_failed", detail = %error);
        }
    }

    pub(super) fn invalidate_gateway_execution(
        &mut self,
        gateway_id: &str,
    ) -> Result<bool, RuntimeError> {
        let mut invalidated = false;
        self.for_each_session(|core| {
            if core.session_uses_gateway(gateway_id) {
                if core.session.executing() {
                    core.session.configuration_changed = true;
                } else {
                    core.invalidate_execution()?;
                    invalidated = true;
                }
            }
            Ok(())
        })?;
        Ok(invalidated)
    }

    pub(crate) fn provider_billing(
        &self,
        gateway_id: String,
        provider_id: String,
        refresh: bool,
    ) -> Result<crate::ProviderBillingStatus, RuntimeError> {
        let provider = self.provider(&gateway_id, &provider_id)?;
        Ok(self.billing.query(&gateway_id, provider, refresh))
    }
    pub(crate) fn save_provider_billing(
        &mut self,
        gateway_id: String,
        provider_id: String,
        configuration: Option<crate::BillingConfiguration>,
        authentication_edit: crate::BillingAuthenticationEdit,
        confirmed: bool,
    ) -> Result<crate::ProviderBillingStatus, RuntimeError> {
        let gateway_index = self
            .gateways
            .iter()
            .position(|g| g.id == gateway_id)
            .ok_or_else(|| RuntimeError::not_found("网关", &gateway_id))?;
        let provider_index = self.gateways[gateway_index]
            .providers
            .iter()
            .position(|p| p.id == provider_id)
            .ok_or_else(|| RuntimeError::not_found("提供商", &provider_id))?;
        let provider = &self.gateways[gateway_index].providers[provider_index];
        let previous = provider.billing.clone();
        let mut pending = previous.clone();
        pending.apply(provider, configuration, authentication_edit, confirmed)?;
        self.gateways[gateway_index].providers[provider_index].billing = pending;
        if let Err(error) = self.persist() {
            self.gateways[gateway_index].providers[provider_index].billing = previous;
            return Err(error);
        }
        self.billing.configure(&self.gateways);
        self.provider_billing(gateway_id, provider_id, false)
    }
    pub(crate) fn provider_quota(
        &self,
        gateway_id: String,
        provider_id: String,
        refresh: bool,
    ) -> Result<crate::ProviderQuotaStatus, RuntimeError> {
        let mut status = if refresh {
            self.subscription_quota
                .refresh_provider(&gateway_id, &provider_id)?
        } else {
            self.subscription_quota
                .query(&gateway_id, &provider_id, false)?
        };
        // Daily usage belongs to the account, even when only a route has a daily rule.
        // Keep rule selection at the consumer: no route's threshold leaks into direct use.
        if status.observation.freshness == crate::QuotaFreshness::Fresh
            && let Some(gateway) = self.gateways.iter().find(|g| g.id == gateway_id)
            && let Some(provider) = gateway.providers.iter().find(|p| p.id == provider_id)
        {
            let daily = provider
                .quota_limits
                .iter()
                .chain(
                    gateway
                        .routes
                        .iter()
                        .filter_map(|r| r.quota_limits.get(&provider_id))
                        .flatten(),
                )
                .filter(|v| v.daily_percent.is_some())
                .map(|v| v.window_id.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            if !daily.is_empty() {
                let source = self.subscription_quota.source(&gateway_id);
                for w in &mut status.observation.windows {
                    if daily.contains(w.id.as_str()) {
                        w.policy = Some(super::composer_quota::observe_policy(
                            source.as_ref(),
                            &provider_id,
                            w,
                            true,
                            None,
                        ));
                    }
                }
            }
        }
        Ok(status)
    }

    pub(crate) fn provider_account(
        &self,
        gateway_id: &str,
        provider_id: &str,
        refresh: bool,
    ) -> Result<velune_application_api::ProviderAccountStatus, RuntimeError> {
        self.provider_account
            .query(gateway_id, provider_id, refresh)
    }

    pub(crate) fn provider_account_analysis(
        &self,
        gateway_id: &str,
        provider_id: &str,
        refresh: bool,
    ) -> Result<velune_application_api::ProviderAccountStatus, RuntimeError> {
        self.provider_account
            .query_analysis(gateway_id, provider_id, refresh)
    }

    pub(crate) fn quota_alerts(&self, since: u64) -> Result<crate::QuotaAlerts, RuntimeError> {
        Ok(self.subscription_quota.alerts(since))
    }

    pub(crate) fn provider_quota_history(
        &self,
        gateway_id: String,
        provider_id: String,
        since_ms: i64,
    ) -> Result<crate::ProviderQuotaHistory, RuntimeError> {
        self.subscription_quota
            .history(&gateway_id, &provider_id, since_ms)
    }

    pub(crate) fn clear_provider_quota_history(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<crate::ProviderQuotaHistory, RuntimeError> {
        self.subscription_quota
            .clear_history(&gateway_id, &provider_id)
    }

    pub(crate) fn read_provider_api_key(
        &self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<String, RuntimeError> {
        let provider = self.provider(&gateway_id, &provider_id)?;
        crate::authentication_resolver::read_api_key(provider, &self.options)
    }

    pub(crate) fn save_provider(
        &mut self,
        gateway_id: String,
        provider: crate::ProviderDraft,
        authentication: crate::AuthenticationEdit,
        quota_authentication: Option<crate::QuotaAuthenticationEdit>,
    ) -> Result<crate::GatewayUpdate, RuntimeError> {
        self.edit_gateway(
            &gateway_id,
            ProviderEdit::Save {
                provider,
                authentication,
                quota_authentication,
            },
        )
    }

    pub(crate) fn delete_provider(
        &mut self,
        gateway_id: String,
        provider_id: String,
    ) -> Result<crate::GatewayUpdate, RuntimeError> {
        self.edit_gateway(&gateway_id, ProviderEdit::Delete { provider_id })
    }

    pub(crate) fn preview_model_route(
        &self,
        gateway_id: String,
        mut route: crate::config::ModelRoute,
    ) -> Result<Vec<crate::config::RouteDecision>, RuntimeError> {
        let mut config = self
            .gateways
            .iter()
            .find(|g| g.id == gateway_id)
            .cloned()
            .ok_or_else(|| RuntimeError::invalid("找不到网关"))?;
        if route.record_key.is_empty() {
            route.record_key = crate::new_record_key()
        }
        let id = route.record_key.clone();
        config.routes.retain(|r| r.record_key != id);
        config.routes.push(route);
        config.prune_route_limits(Some(&id));
        self.preview_gateway_route(&config, &id)
    }

    pub(super) fn preview_gateway_route(
        &self,
        config: &crate::config::GatewayConfig,
        id: &str,
    ) -> Result<Vec<crate::config::RouteDecision>, RuntimeError> {
        let gateway_id = &config.id;
        let source = self.subscription_quota.source(gateway_id);
        let recent = self.scheduling_state.recent(gateway_id, id);
        let decisions = velune_gateway::runtime::preview_route(
            &config.to_gateway_config()?,
            id,
            &self.scheduling_state,
            source.as_ref(),
        )
        .map_err(RuntimeError::invalid)?;
        Ok(decisions
            .into_iter()
            .map(|d| crate::config::RouteDecision {
                last_used_ms: recent
                    .as_ref()
                    .filter(|(m, _, _)| *m == d.model)
                    .map(|(_, at, _)| *at),
                last_reason: recent
                    .as_ref()
                    .filter(|(m, _, _)| *m == d.model)
                    .map(|(_, _, reason)| reason.clone()),
                model: d.model,
                path: d.path,
                rank: d.rank,
                reason: d.reason,
                active: d.active as u64,
                latency_ms: d.latency_ms,
                margin: d.margin,
                reset_at_ms: d.reset_at_ms,
                depleted_windows: d.depleted_windows,
                daily_used: d.daily_used,
                blocked_limit: d.blocked_limit,
                retry_at_ms: d.retry_at_ms,
                cents: d.cents,
            })
            .collect())
    }
    pub(crate) fn save_model_route(
        &mut self,
        gateway_id: String,
        route: crate::config::ModelRoute,
    ) -> Result<crate::GatewayUpdate, RuntimeError> {
        self.edit_gateway(&gateway_id, ProviderEdit::SaveRoute { route })
    }

    pub(crate) fn delete_model_route(
        &mut self,
        gateway_id: String,
        route_record_key: String,
    ) -> Result<crate::GatewayUpdate, RuntimeError> {
        self.edit_gateway(&gateway_id, ProviderEdit::DeleteRoute { route_record_key })
    }

    pub(super) fn prepare_gateway_edit(
        &self,
        gateway_id: &str,
        edit: ProviderEdit,
    ) -> Result<Vec<crate::config::GatewayConfig>, RuntimeError> {
        let availability_only = crate::provider_configuration::availability_only_save(
            &self.gateways,
            gateway_id,
            &edit,
        );
        if !availability_only
            && (self
                .authentication
                .as_ref()
                .is_some_and(authentication::Login::is_running)
                || self
                    .subscription_login
                    .as_ref()
                    .is_some_and(crate::provider_login::Login::is_running))
        {
            return Err(RuntimeError::invalid(
                "请先完成登录，再修改提供商或模型配置",
            ));
        }
        let mut pending = self.gateways.clone();
        let runtimes = &self.runtime_instances;
        crate::provider_configuration::edit_provider(&mut pending, gateway_id, edit, &|login| {
            crate::claude_cli::linked_directory(login, runtimes)
        })?;
        Ok(pending)
    }

    pub(crate) fn edit_gateway(
        &mut self,
        gateway_id: &str,
        edit: ProviderEdit,
    ) -> Result<crate::GatewayUpdate, RuntimeError> {
        let mut pending = self.prepare_gateway_edit(gateway_id, edit)?;
        let previous = self.gateways.clone();
        let previous_runtimes = self.runtime_instances.clone();
        link_claude_logins(&previous, &mut pending)?;
        self.gateways = pending;
        if let Err(error) = self.persist() {
            self.gateways = previous;
            self.runtime_instances = previous_runtimes;
            return Err(error);
        }
        self.sync_scheduling(&previous);
        let availability_only = crate::config::availability_only_change(&previous, &self.gateways);
        let reconnect = if availability_only {
            let replacement = self
                .gateways
                .iter()
                .find(|gateway| gateway.id == gateway_id)
                .cloned();
            if let Some(replacement) = replacement {
                self.for_each_session(|core| {
                    if let Some(gateway) = core.session.gateway()
                        && gateway.config().id == gateway_id
                    {
                        gateway.replace_availability(&replacement)?;
                    }
                    Ok(())
                })?;
            }
            false
        } else {
            previous != self.gateways && self.invalidate_gateway_execution(gateway_id)?
        };
        Ok(crate::GatewayUpdate {
            gateways: self.public_gateways(),
            execution_invalidated: reconnect,
        })
    }

    pub(crate) fn save_model_template(
        &mut self,
        template: crate::config::ModelTemplate,
    ) -> Result<Vec<crate::config::ModelTemplate>, RuntimeError> {
        let mut pending = self.model_templates.clone();
        crate::provider_configuration::save_template(&mut pending, template)?;
        self.store_model_templates(pending)
    }

    pub(crate) fn delete_model_template(
        &mut self,
        id: String,
    ) -> Result<Vec<crate::config::ModelTemplate>, RuntimeError> {
        let mut pending = self.model_templates.clone();
        pending.retain(|template| template.id != id);
        self.store_model_templates(pending)
    }

    fn store_model_templates(
        &mut self,
        templates: Vec<crate::config::ModelTemplate>,
    ) -> Result<Vec<crate::config::ModelTemplate>, RuntimeError> {
        let previous = std::mem::replace(&mut self.model_templates, templates);
        if let Err(error) = self.persist() {
            self.model_templates = previous;
            return Err(error);
        }
        Ok(self.model_templates.clone())
    }
}

fn link_claude_logins(
    previous: &[crate::config::GatewayConfig],
    pending: &mut [crate::config::GatewayConfig],
) -> Result<(), RuntimeError> {
    use crate::provider_authentication::AuthenticationMaterial;
    let mut linked = Vec::new();
    for provider in pending.iter_mut().flat_map(|g| g.providers.iter_mut()) {
        let unchanged = previous.iter().flat_map(|g| &g.providers).any(|p| {
            p.id == provider.id && p.authentication.material == provider.authentication.material
        });
        if !unchanged
            && matches!(
                provider.authentication.material,
                AuthenticationMaterial::ClaudeCliLinked { .. }
            )
            && let crate::config::ExecutionBackend::ClaudeCli { binary } =
                &provider.execution_backend
        {
            let binary = binary.clone();
            crate::claude_cli::refresh_linked(&mut provider.authentication.material, &binary)?;
            linked.push(provider.id.clone());
        }
    }
    for id in &linked {
        crate::claude_cli::reject_duplicate_account(pending, id)?;
    }
    Ok(())
}

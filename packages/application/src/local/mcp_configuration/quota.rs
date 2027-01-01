use super::*;
use crate::{
    config::{GatewayConfig, ProviderDefinition},
    provider_configuration::ProviderEdit,
};
use collaboration::mcp_failure;

pub(super) fn patch(
    draft: &mut ProviderDraft,
    patch: Option<api::BudgetPatch>,
    limits: Option<Vec<velune_ai::QuotaLimit>>,
    clear: bool,
) -> Result<()> {
    let bad = |reason| Error::new(Code::InvalidArgument, reason);
    if clear && patch.is_some() {
        return Err(bad("清空预算时不能同时修改预算"));
    }
    if limits.is_none() && patch.is_none() && !clear {
        return Err(bad("请指定要修改的限额或预算字段"));
    }
    if let Some(limits) = limits {
        draft.quota_limits = limits;
    }
    if clear {
        draft.budget = None;
    }
    let Some(patch) = patch else { return Ok(()) };
    if patch.free_models.is_none()
        && patch.rates.is_none()
        && patch.credits.is_none()
        && !patch.clear_credits
    {
        return Err(bad("请指定预算字段，清空预算用 clear_budget"));
    }
    let budget = draft.budget.get_or_insert_default();
    if let Some(models) = patch.free_models {
        budget.free_models = models;
    }
    if let Some(rates) = patch.rates {
        budget.rates = rates;
    }
    if let Some(update) = patch.credits {
        if update.reserve_cents.is_none()
            && update.balance_cents.is_none()
            && update.as_of_ms.is_none()
            && update.expires_at_ms.is_none()
            && !update.clear_expiry
            && !update.use_provider_balance
        {
            return Err(bad("请指定余额字段，清空余额保护用 clearCredits"));
        }
        if patch.clear_credits {
            return Err(bad("不能同时修改和清空余额保护"));
        }
        if update.balance_cents.is_some() != update.as_of_ms.is_some() {
            return Err(bad("请同时提供 balanceCents 和 asOfMs"));
        }
        if update.clear_expiry && update.expires_at_ms.is_some()
            || update.use_provider_balance
                && (update.balance_cents.is_some() || update.expires_at_ms.is_some())
        {
            return Err(bad("手动余额或到期时间的设置冲突"));
        }
        if budget.credits.is_none() && update.reserve_cents.is_none() {
            return Err(bad("首次启用余额保护时请提供 reserveCents"));
        }
        let credits = budget.credits.get_or_insert_default();
        if let Some(reserve) = update.reserve_cents {
            credits.reserve_cents = reserve;
        }
        if update.use_provider_balance || update.balance_cents.is_some() {
            credits.balance_cents = update.balance_cents;
            credits.as_of_ms = update.as_of_ms;
        }
        if update.use_provider_balance || update.clear_expiry || update.expires_at_ms.is_some() {
            credits.expires_at_ms = update.expires_at_ms;
        }
    } else if patch.clear_credits {
        budget.credits = None;
    }
    if budget
        .credits
        .as_ref()
        .is_some_and(|b| b.balance_cents.is_some())
    {
        let missing: Vec<_> = draft
            .models
            .iter()
            .map(|m| &m.provider_model_id)
            .filter(|id| {
                !budget.free_models.contains(id) && !budget.rates.iter().any(|r| &r.model_id == *id)
            })
            .collect();
        if !missing.is_empty() {
            return Err(
                bad("手动余额需要覆盖所有计费模型，请补齐单价或标记免费").with_details(json!({
                    "missing_model_ids":missing,"unit":"USD cents per million tokens"
                })),
            );
        }
    }
    Ok(())
}

fn reference(device: &str, object: Object) -> String {
    Reference::new(device, object).to_string()
}

fn model_provider<'a>(g: &'a GatewayConfig, model: &str) -> Option<&'a ProviderDefinition> {
    g.providers
        .iter()
        .find(|p| p.models.iter().any(|m| m.record_key == model))
}

impl CoreRuntime {
    pub(crate) fn mcp_funding(&self, key: &str, fact: &mut Value) -> Result<()> {
        let (gateway, id) = provider_identity(key);
        let p = self.mcp_provider(key).ok_or_else(missing)?;
        let service = crate::billing::supported(p);
        fact["can_report_usd_balance"] = json!(velune_application_api::can_report_usd_balance(
            p.effective_quota_source(),
            &p.endpoint
        ));
        if let Some(service) = service {
            let status = self
                .provider_billing(gateway.into(), id.into(), false)
                .map_err(mcp_failure)?;
            // Only the billing scope and totals belong in this projection, never query credentials.
            fact["billing"] = json!({
                "service":service,
                "configured": status.authentication.configured,
                "binding_confirmed":status.authentication.binding_confirmed,
                "scope":status.configuration,
                "refreshing":status.refreshing,
                "stale":status.stale,
                "problem":status.problem,
                "report":status.report.map(|r|json!({
                    "observed_at_ms":r.observed_at_ms, "from_ms":r.starting_at_ms,"to_ms":r.ending_at_ms,
                    "usage":r.usage,"costs":r.costs, "spend_limit":r.spend_limit,"problems":r.problems
                })),
                "reports_credit_balance":false
            });
        }
        fact["credit_protection"] = self.credit_protection(gateway, p);
        Ok(())
    }

    fn credit_protection(&self, gateway: &str, p: &ProviderDefinition) -> Value {
        let Some(b) = p.budget.as_ref().and_then(|b| b.credits.as_ref()) else {
            return Value::Null;
        };
        let amount = self.subscription_quota.source(gateway).usd_cents(&p.id, b);
        let state = if b
            .expires_at_ms
            .is_some_and(|end| end <= chrono::Utc::now().timestamp_millis())
        {
            "expired"
        } else {
            match amount {
                Some(n) if n <= b.reserve_cents => "credit_reserve",
                Some(_) => "available",
                None => "credit_unknown",
            }
        };
        json!({
            "blocks_paid_models":state != "available",
            "source":if b.balance_cents.is_some() {"manual_estimate"}else{"provider_balance"},
            "currency":"USD","state":state,"balance_cents":amount,"reserve_cents":b.reserve_cents,
            "spendable_cents":amount.map(|n|n.saturating_sub(b.reserve_cents)),
            "as_of_ms":b.as_of_ms,"expires_at_ms":b.expires_at_ms,
        })
    }

    pub(crate) fn mcp_route_decisions(
        &self,
        device: &str,
        key: &str,
        fact: &mut Value,
    ) -> Result<()> {
        let (gateway, id) = provider_identity(key);
        let g = self
            .gateways
            .iter()
            .find(|g| g.id == gateway)
            .ok_or_else(missing)?;
        fact["preview"] = self.route_decisions(device, g, id)?;
        Ok(())
    }

    fn route_decisions(&self, device: &str, g: &GatewayConfig, id: &str) -> Result<Value> {
        let decisions = self.preview_gateway_route(g, id).map_err(mcp_failure)?;
        let mut rows = Vec::new();
        for decision in decisions {
            let p = model_provider(g, &decision.model).ok_or_else(missing)?;
            let model = p
                .models
                .iter()
                .find(|m| m.record_key == decision.model)
                .ok_or_else(missing)?;
            let mut row = json!(decision);
            let provider_ref = reference(device, Object::Provider(provider_key(&g.id, &p.id)));
            row["provider_ref"] = json!(provider_ref);
            row["provider_id"] = json!(p.id);
            row["provider_name"] = json!(p.name);
            row["model_id"] = json!(model.provider_model_id);
            let path: Vec<_> = decision
                .path
                .iter()
                .filter_map(|key| g.route(key))
                .collect();
            let limits = velune_ai::ModelRoute::effective_limits_with_source(
                path.iter().copied(),
                &p.id,
                &p.quota_limits,
            );
            row["limits"] = Value::Array(
                limits
                    .into_iter()
                    .map(|(rule, owner)| {
                        let owner = owner
                            .map(|key| reference(device, Object::Route(provider_key(&g.id, key))))
                            .unwrap_or_else(|| provider_ref.clone());
                        json!({"rule":rule,"source_ref":owner,"usage_scope":"provider",
                       "blocked":decision.blocked_limit.as_ref()==Some(rule)})
                    })
                    .collect(),
            );
            if decision.reason == "quota_pending" {
                let q = self
                    .provider_quota(g.id.clone(), p.id.clone(), false)
                    .map_err(mcp_failure)?
                    .observation;
                row["quota_status"] = json!({
                    "freshness":q.freshness,"refreshing":q.refreshing,"problem":q.problem,
                    "last_observed_at_ms":q.windows.iter().filter_map(|w|w.observed_at_ms).max(),
                });
            }
            if let Some(b) = p
                .budget
                .as_ref()
                .filter(|b| !b.free_models.contains(&model.provider_model_id))
                .and_then(|b| b.credits.as_ref())
            {
                row["reserve_cents"] = json!(b.reserve_cents);
                row["balance_source"] = json!(if b.balance_cents.is_some() {
                    "manual_estimate"
                } else {
                    "provider_balance"
                });
                row["expires_at_ms"] = json!(b.expires_at_ms);
            }
            rows.push(row);
        }
        Ok(Value::Array(rows))
    }
}

fn change_set(device: &str, old: &GatewayConfig, new: &GatewayConfig) -> Value {
    let mut changes = Vec::new();
    for p in &new.providers {
        let Some(before) = old.providers.iter().find(|v| v.id == p.id) else {
            continue;
        };
        for (field, from, to) in [
            ("limits", json!(before.quota_limits), json!(p.quota_limits)),
            ("budget", json!(before.budget), json!(p.budget)),
        ] {
            if from != to {
                changes.push(json!({"ref":reference(device,Object::Provider(provider_key(&new.id,&p.id))),"field":field,"before":from,"after":to}));
            }
        }
    }
    for r in &new.routes {
        if let Some(before) = old.route(&r.record_key)
            && before != r
        {
            let from = json!(before.clone().into_spec());
            let to = json!(r.clone().into_spec());
            let keys = from
                .as_object()
                .unwrap()
                .keys()
                .chain(to.as_object().unwrap().keys())
                .collect::<BTreeSet<_>>();
            for key in keys {
                if from[key] != to[key] {
                    changes.push(json!({"ref":reference(device,Object::Route(provider_key(&new.id,&r.record_key))),"field":key,"before":from[key],"after":to[key]}));
                }
            }
        }
    }
    Value::Array(changes)
}

impl CoreRuntime {
    pub(crate) fn mcp_gateway_snapshot(&self, object: &Object) -> Option<GatewayConfig> {
        let (Object::Route(key) | Object::Provider(key)) = object else {
            return None;
        };
        let (gateway, _) = provider_identity(key);
        self.gateways.iter().find(|g| g.id == gateway).cloned()
    }

    pub(crate) fn mcp_gateway_receipt(
        &self,
        device: &str,
        object: &Object,
        old: &GatewayConfig,
        receipt: &mut Value,
    ) {
        if let Some(saved) = self.gateways.iter().find(|g| g.id == old.id) {
            self.describe_gateway_edit(device, object, old, saved, receipt, false);
        }
    }

    pub(crate) fn mcp_gateway_preview(
        &self,
        device: &str,
        object: &Object,
        value: api::GatewayEdit,
    ) -> Result<Value> {
        let old = self.mcp_gateway_snapshot(object).ok_or_else(missing)?;
        let edit = match self.mcp_gateway_edit(object, value)? {
            Command::SaveModelRoute { route, .. } => ProviderEdit::SaveRoute { route },
            Command::SaveProvider {
                provider,
                authentication_edit,
                quota_authentication_edit,
                ..
            } => ProviderEdit::Save {
                provider,
                authentication: authentication_edit,
                quota_authentication: quota_authentication_edit,
            },
            Command::MoveQuotaLimit {
                provider_id,
                route_id,
                window_id,
                to_route,
                ..
            } => ProviderEdit::MoveQuotaLimit {
                provider_id,
                route_id,
                window_id,
                to_route,
            },
            _ => return Err(invalid()),
        };
        let pending = self
            .prepare_gateway_edit(&old.id, edit)
            .map_err(mcp_failure)?;
        let g = pending
            .iter()
            .find(|g| g.id == old.id)
            .ok_or_else(missing)?;
        let mut fact = json!({});
        self.describe_gateway_edit(device, object, &old, g, &mut fact, true);
        Ok(fact)
    }

    fn describe_gateway_edit(
        &self,
        device: &str,
        object: &Object,
        old: &GatewayConfig,
        g: &GatewayConfig,
        fact: &mut Value,
        preview: bool,
    ) {
        fact["changes"] = change_set(device, old, g);
        let mut affected = Vec::new();
        let target = match object {
            Object::Provider(key) => {
                let (_, id) = provider_identity(key);
                let Some(provider) = g.providers.iter().find(|p| p.id == id) else {
                    return;
                };
                fact["credit_protection"] = self.credit_protection(&g.id, provider);
                provider
                    .models
                    .iter()
                    .map(|m| m.record_key.as_str())
                    .collect::<BTreeSet<_>>()
            }
            Object::Route(key) => BTreeSet::from([provider_identity(key).1]),
            _ => return,
        };
        for route in &g.routes {
            let id = &route.record_key;
            if !target.contains(id.as_str())
                && !g.member_paths(id).iter().any(|(model, path)| {
                    target.contains(model.as_str())
                        || path.iter().any(|r| target.contains(r.record_key.as_str()))
                })
            {
                continue;
            }
            let mut item = json!({"ref":reference(device,Object::Route(provider_key(&g.id,id))),"name":route.name,"enabled":route.enabled});
            if preview && route.enabled {
                match self.route_decisions(device, g, id) {
                    Ok(rows) => item["preview"] = rows,
                    Err(error) => item["preview_error"] = json!(error),
                }
            }
            affected.push(item);
        }
        fact["routes"] = Value::Array(affected);
    }
}

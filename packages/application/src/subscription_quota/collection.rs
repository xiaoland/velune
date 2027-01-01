use super::*;
use serde_json::Value;

fn observation(
    windows: Vec<QuotaWindow>,
    available: Option<bool>,
    observed: i64,
    expires: i64,
) -> Observation {
    Observation {
        windows,
        balances: Vec::new(),
        available,
        observed_at_ms: observed,
        expires_at_ms: expires,
    }
}
pub(super) fn collect(
    home: PathBuf,
    binding: &Binding,
    mut cancel: tokio::sync::watch::Receiver<bool>,
    ttl_ms: i64,
) -> ObservationResult {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| ())?;
    runtime.block_on(async {
        if *cancel.borrow() { return Err(()); }
        tokio::select! {
            result = async {
                match binding.source {
                    crate::config::ProviderQuotaSource::CodexUsage => {
                        let version = binding.codex_client_version.as_deref().ok_or(())?;
                        let response = crate::subscription_auth::read_usage(
                            home, binding.id.clone(), binding.generation, version,
                        )
                        .await
                        .map_err(|_| ())?;
                        parse_windows(&response, ttl_ms)
                    },
                    crate::config::ProviderQuotaSource::ClaudeCliUsage => { let owned=crate::claude_cli::directory(&home,&binding.id); let dir=match &binding.directory { LoginDirectory::Owned=>Some(owned.as_path()), LoginDirectory::Linked(dir)=>dir.as_deref().map(std::path::Path::new) }; let windows=crate::claude_quota::read(binding.binary.as_deref().ok_or(())?,dir,ttl_ms).await?; let observed=windows.first().ok_or(())?.observed_at_ms; let expires=windows.iter().map(|window|window.expires_at_ms).min().ok_or(())?; Ok(observation(windows,None,observed,expires)) },
                    ProviderQuotaSource::DevinCliUsage => {
                        let windows = crate::devin_quota::read(binding.binary.as_deref().ok_or(())?, binding.ssh_destination.as_deref(), ttl_ms).await?;
                        let observed = windows.first().ok_or(())?.observed_at_ms;
                        let expires = windows.iter().map(|w| w.expires_at_ms).min().ok_or(())?;
                        Ok(observation(windows, None, observed, expires))
                    },
                    ProviderQuotaSource::AntigravityCliUsage => {
                        let launcher = crate::antigravity_cli::Launcher::new(binding.binary.clone().ok_or(())?, binding.ssh_destination.clone());
                        let windows = launcher.quota_windows(ttl_ms).await?;
                        let observed = windows.first().ok_or(())?.observed_at_ms;
                        let expiries = windows.iter().map(|window| window.expires_at_ms);
                        let expires = expiries
                            .clone()
                            .filter(|expiry| *expiry > observed)
                            .min()
                            .or_else(|| expiries.min())
                            .ok_or(())?;
                        Ok(observation(windows, None, observed, expires))
                    },
                    crate::config::ProviderQuotaSource::ArkCodingUsage => { let observed=now_ms(); let windows=binding.ark.as_ref().ok_or(())?.windows(observed,ttl_ms).await?; let expires=windows.iter().map(|w|w.expires_at_ms).min().ok_or(())?; Ok(observation(windows,None,observed,expires)) },
                    crate::config::ProviderQuotaSource::ApiAccount => { let observed=now_ms(); let found=binding.account.as_ref().ok_or(())?.observe(observed,ttl_ms).await?; let expires=found.windows.iter().map(|w|w.expires_at_ms).min().unwrap_or(observed+ttl_ms); Ok(Observation { windows: found.windows, balances: found.balances, available: found.available, observed_at_ms: observed, expires_at_ms: expires }) },
                    crate::config::ProviderQuotaSource::None | crate::config::ProviderQuotaSource::KimiUsage => Err(()),
                }
            } => result,
            _ = cancel.changed() => Err(()),
        }
    })
}

fn parse_windows(value: &Value, ttl_ms: i64) -> ObservationResult {
    let rate = value
        .get("rate_limit")
        .filter(|v| v.is_object())
        .ok_or(())?;
    let available = match rate.get("allowed") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(value)) => Some(*value),
        _ => return Err(()),
    };
    let observed = now_ms();
    if observed <= 0 {
        return Err(());
    }
    let mut windows = Vec::new();
    for field in ["primary_window", "secondary_window"] {
        let Some(window) = rate.get(field).filter(|v| !v.is_null()) else {
            continue;
        };
        let used = window["used_percent"]
            .as_f64()
            .filter(|n| n.is_finite() && (0.0..=100.0).contains(n))
            .ok_or(())?;
        let span = window["limit_window_seconds"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or(())?;
        let reset_at_ms = match window.get("reset_at") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_i64()
                    .filter(|n| *n > 0)
                    .and_then(|n| n.checked_mul(1000))
                    .ok_or(())?,
            ),
        };
        let model_ids = match window.get("model_ids") {
            None | Some(Value::Null) => None,
            Some(Value::Array(ids)) if !ids.is_empty() => Some(
                ids.iter()
                    .map(|id| {
                        id.as_str()
                            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
                            .map(str::to_owned)
                            .ok_or(())
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ => return Err(()),
        };
        let id = format!("window:{span}");
        if windows
            .iter()
            .any(|w: &QuotaWindow| w.id == id && w.model_ids == model_ids)
        {
            return Err(());
        }
        windows.push(QuotaWindow {
            id,
            model_ids,
            used_percent: used,
            reset_at_ms,
            window_ms: i64::try_from(span).ok().and_then(|s| s.checked_mul(1000)),
            observed_at_ms: observed,
            expires_at_ms: reset_at_ms
                .map_or(observed + ttl_ms, |reset| reset.min(observed + ttl_ms)),
        });
    }
    if windows.is_empty() && available != Some(false) {
        return Err(());
    }
    let expires = windows
        .iter()
        .map(|w| w.expires_at_ms)
        .min()
        .unwrap_or(observed + ttl_ms);
    Ok(observation(windows, available, observed, expires))
}

pub(super) fn collect_kimi(
    capture: &crate::kimi_quota::Capture,
    verified: Option<crate::kimi_quota::Owner>,
    mut cancel: tokio::sync::watch::Receiver<bool>,
    ttl: i64,
) -> (Option<crate::kimi_quota::Owner>, ObservationResult) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return (None, Err(()));
    };
    runtime.block_on(async {
        if *cancel.borrow() { return (None,Err(())); }
        let owner=tokio::select! { result=async { match verified { Some(owner)=>Ok(owner),None=>capture.owner().await } }=>result.ok(), _=cancel.changed()=>None };
        let Some(owner)=owner else { return (None,Err(())); };
        let observed=now_ms();
        let result=tokio::select! { result=capture.windows(observed,ttl)=>result.map(|windows| { let expires=windows.iter().map(|w|w.expires_at_ms).min().expect("nonempty windows"); observation(windows,None,observed,expires) }), _=cancel.changed()=>Err(()) };
        (Some(owner),result)
    })
}

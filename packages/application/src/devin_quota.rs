//! Read the plan attached to the CLI login without starting an inference turn.
//! For SSH the credential and the full account response stay on the target.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{io::Read, path::Path, time::Duration};
use velune_agent_runtime::{
    execution::{ExecutionTarget, RuntimeEnvironmentSettings},
    probe::ProbeBudget,
};
use velune_gateway::QuotaWindow;

const SERVER: &str = "https://server.codeium.com";
const METHOD: &str = "/exa.seat_management_pb.SeatManagementService/GetUserStatus";
const TIMEOUT: Duration = Duration::from_secs(10);
const RESPONSE_LIMIT: usize = 1024 * 1024;

#[derive(Deserialize)]
struct Login {
    api_server_url: String,
    windsurf_api_key: String,
}

fn local_key(home: Option<&Path>) -> Result<String, ()> {
    let path = crate::devin_cli::login_path(home).ok_or(())?;
    let file = std::fs::File::open(path).map_err(|_| ())?;
    let mut text = String::new();
    file.take(65537).read_to_string(&mut text).map_err(|_| ())?;
    if text.len() > 65536 {
        return Err(());
    }
    let login: Login = toml_edit::de::from_str(&text).map_err(|_| ())?;
    if login.api_server_url.trim_end_matches('/') != SERVER
        || login.windsurf_api_key.trim().is_empty()
    {
        return Err(());
    }
    Ok(login.windsurf_api_key)
}

async fn local_plan(home: Option<&Path>) -> Result<Value, ()> {
    let mut metadata = metadata();
    metadata["apiKey"] = Value::String(local_key(home)?);
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
        .map_err(|_| ())?;
    let mut response = client
        .post(format!("{SERVER}{METHOD}"))
        .header("content-type", "application/json")
        .header("connect-protocol-version", "1")
        .body(json!({"metadata": metadata}).to_string())
        .send()
        .await
        .map_err(|_| ())?;
    if !response.status().is_success() {
        return Err(());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if bytes.len() + chunk.len() > RESPONSE_LIMIT {
            return Err(());
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut response: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
    response
        .pointer_mut("/userStatus/planStatus")
        .map(Value::take)
        .ok_or(())
}

fn metadata() -> Value {
    json!({
        "ideName": "velune", "ideVersion": env!("CARGO_PKG_VERSION"),
        "extensionName": "velune", "extensionVersion": env!("CARGO_PKG_VERSION")
    })
}

fn helper() -> std::process::Command {
    let mut helper = velune_process::command("python3");
    helper
        .args(["-I", "-c", include_str!("devin_quota.py"), SERVER, METHOD])
        .arg(metadata().to_string());
    helper
}

// A native agent may have a private HOME or target-specific proxy settings.
// Use the runtime's execution context, never a provider with a matching name.
pub(super) fn read_native(
    target: &ExecutionTarget,
    home: Option<&Path>,
    settings: &RuntimeEnvironmentSettings,
    ttl: i64,
    budget: &ProbeBudget,
) -> Result<Vec<QuotaWindow>, ()> {
    let plan = if target.is_local() && settings.proxy.is_none() {
        if budget.finished() {
            return Err(());
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| ())?
            .block_on(local_plan(home))?
    } else {
        let mut command = helper();
        command.envs(velune_agent_runtime::devin::environment(target, home));
        let output = target
            .probe_output_with_settings(command, None, home, settings, budget)
            .map_err(|_| ())?;
        serde_json::from_slice(&output).map_err(|_| ())?
    };
    windows(&plan, crate::local::unix_ms_now(), ttl)
}

pub(super) async fn read(
    binary: &str,
    destination: Option<&str>,
    ttl: i64,
) -> Result<Vec<QuotaWindow>, ()> {
    let target = crate::acp_subscription::target(binary, destination).map_err(|_| ())?;
    let plan = if target.is_local() {
        local_plan(None).await?
    } else {
        let prepared = target.prepare_helper(helper()).map_err(|_| ())?;
        let output =
            crate::credential_helper::execute_prepared_timeout(prepared, Duration::from_secs(15))
                .await
                .map_err(|_| ())?;
        serde_json::from_str(&output).map_err(|_| ())?
    };
    windows(&plan, crate::local::unix_ms_now(), ttl)
}

pub(super) fn windows(plan: &Value, now: i64, ttl: i64) -> Result<Vec<QuotaWindow>, ()> {
    // Both limits apply to the same allowance. A partial report could hide
    // the tighter limit from a route, so publish the two windows together.
    [("daily", 86400), ("weekly", 604800)]
        .into_iter()
        .map(|(period, seconds)| {
            // GetUserStatus uses ProtoJSON. A zero scalar can be omitted.
            // Still require both reset timestamps and reject malformed values.
            let remaining = plan
                .get(format!("{period}QuotaRemainingPercent"))
                .map_or(Some(0.0), Value::as_f64)
                .filter(|p| (0.0..=100.0).contains(p))
                .ok_or(())?;
            let reset = &plan[format!("{period}QuotaResetAtUnix")];
            let reset = reset
                .as_i64()
                .or_else(|| reset.as_str()?.parse().ok())
                .and_then(|s| s.checked_mul(1000))
                .filter(|&ms| ms > now && ms <= now + seconds * 1000 + 60_000)
                .ok_or(())?;
            Ok(QuotaWindow {
                id: format!("window:{seconds}"),
                model_ids: None,
                used_percent: 100.0 - remaining,
                reset_at_ms: Some(reset),
                window_ms: Some(seconds * 1000),
                observed_at_ms: now,
                expires_at_ms: (now + ttl).min(reset),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remaining_becomes_usage_and_a_reset_expires_the_reading() {
        let now = 1_800_000_000_000;
        let plan = json!({
            "dailyQuotaRemainingPercent": 58, "dailyQuotaResetAtUnix": "1800000005",
            "weeklyQuotaRemainingPercent": 0, "weeklyQuotaResetAtUnix": 1800200000,
            "overageBalanceMicros": "10000000"
        });
        let report = windows(&plan, now, 60_000).unwrap();
        assert_eq!(report.len(), 2);
        assert_eq!(report[0].id, "window:86400");
        assert_eq!(report[0].used_percent, 42.);
        assert_eq!(report[0].expires_at_ms, now + 5_000);
        assert_eq!(report[1].id, "window:604800");
        assert_eq!(report[1].used_percent, 100.);
        assert_eq!(report[1].reset_at_ms, Some(1_800_200_000_000));
        assert_eq!(report[1].expires_at_ms, now + 60_000);
        assert!(windows(&plan, now + 5_000, 60_000).is_err());
        for (key, value) in [
            ("dailyQuotaRemainingPercent", json!(-1)),
            ("weeklyQuotaRemainingPercent", json!(101)),
            ("weeklyQuotaRemainingPercent", Value::Null),
            ("weeklyQuotaResetAtUnix", json!("1800200000000")),
            ("dailyQuotaResetAtUnix", json!(i64::MAX)),
        ] {
            let mut invalid = plan.clone();
            invalid[key] = value;
            assert!(windows(&invalid, now, 60_000).is_err(), "{invalid}");
        }
    }
    #[test]
    fn omitted_zero_remaining_preserves_both_resets_and_the_other_reading() {
        let mut plan = json!({
            "dailyQuotaRemainingPercent": 40, "dailyQuotaResetAtUnix": "1798876800",
            "weeklyQuotaResetAtUnix": "1798963200",
        });
        let read = |plan: &Value| windows(plan, 1_798_862_579_048, 60_000);
        let report = read(&plan).unwrap();
        assert_eq!(report[0].used_percent, 60.);
        assert_eq!(report[1].used_percent, 100.);
        assert_eq!(report[1].reset_at_ms, Some(1_798_963_200_000));
        plan.as_object_mut()
            .unwrap()
            .remove("dailyQuotaRemainingPercent");
        assert!(read(&plan).unwrap().iter().all(|w| w.used_percent == 100.));
        plan.as_object_mut()
            .unwrap()
            .remove("weeklyQuotaResetAtUnix");
        assert!(read(&plan).is_err());
    }

    #[test]
    fn an_explicit_agent_home_uses_its_own_login_only_on_the_official_server() {
        let home = tempfile::tempdir().unwrap();
        let directory = home.path().join(".local/share/devin");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("credentials.toml");
        assert!(local_key(Some(home.path())).is_err());
        for server in [
            "https://server.codeium.com.invalid",
            "https://server.codeium.com",
        ] {
            std::fs::write(
                &path,
                format!("windsurf_api_key = \"isolated-token\"\napi_server_url = \"{server}\""),
            )
            .unwrap();
            let key = local_key(Some(home.path()));
            if server == SERVER {
                assert_eq!(key.unwrap(), "isolated-token");
            } else {
                assert!(key.is_err());
            }
        }
    }
}

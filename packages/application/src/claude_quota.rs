use serde_json::Value;
use std::path::Path;
use velune_agent_runtime::native::{CLAUDE_USAGE_ARGS, CLAUDE_USAGE_REQUEST};
use velune_gateway::QuotaWindow;

const SESSION: (&str, i64) = ("window:18000", 18_000_000);
const WEEK: (&str, i64) = ("window:604800", 604_800_000);

pub(crate) async fn read(
    binary: &str,
    directory: Option<&Path>,
    ttl_ms: i64,
) -> Result<Vec<QuotaWindow>, ()> {
    let mut command = crate::claude_cli::command(binary, directory);
    command.args(CLAUDE_USAGE_ARGS);
    let output = crate::credential_helper::execute_with_prefix(
        command,
        CLAUDE_USAGE_REQUEST.to_vec(),
        std::time::Duration::from_secs(30),
    )
    .await
    .map_err(|_| ())?;
    parse_control(output.as_bytes(), ttl_ms)
}

pub(crate) fn parse_control(output: &[u8], ttl_ms: i64) -> Result<Vec<QuotaWindow>, ()> {
    let output = std::str::from_utf8(output).map_err(|_| ())?;
    let mut reply = None;
    for line in output.lines().filter(|line| !line.trim().is_empty()) {
        let record: Value = serde_json::from_str(line).map_err(|_| ())?;
        match record["type"].as_str() {
            Some("user" | "assistant") => return Err(()),
            Some("result") if record["is_error"] != false || record["num_turns"] != 0 => {
                return Err(());
            }
            Some("control_response") if record["response"]["request_id"] == "quota" => {
                match reply {
                    None => reply = Some(record),
                    Some(_) => return Err(()),
                }
            }
            _ => {}
        }
    }
    let reply = reply.ok_or(())?;
    let envelope = &reply["response"];
    let report = &envelope["response"];
    let session = &report["session"];
    if envelope["subtype"] != "success"
        || report["rate_limits_available"] != true
        || session["total_cost_usd"].as_f64() != Some(0.0)
        || !(session["model_usage"].is_null()
            || session["model_usage"]
                .as_object()
                .is_some_and(|usage| usage.is_empty()))
    {
        return Err(());
    }
    let rate = &report["rate_limits"];
    let observed = crate::local::unix_ms_now();
    if observed <= 0 {
        return Err(());
    }
    let windows = [
        ("five_hour", "session", SESSION),
        ("seven_day", "weekly_all", WEEK),
    ]
    .into_iter()
    .filter_map(|(key, kind, period)| {
        let (used, reset) = meter(&rate[key], "utilization").or_else(|| {
            let mut rows = rate["limits"]
                .as_array()?
                .iter()
                .filter(|row| row["kind"] == kind)
                .filter_map(|row| meter(row, "percent"));
            let first = rows.next()?;
            rows.all(|other| other == first).then_some(first)
        })?;
        Some(window(period, used, reset, observed, ttl_ms))
    })
    .collect::<Vec<_>>();
    (!windows.is_empty()).then_some(windows).ok_or(())
}

fn meter(value: &Value, percent: &str) -> Option<(f64, Option<i64>)> {
    let used = value[percent]
        .as_f64()
        .filter(|used| (0.0..=100.0).contains(used))?;
    let reset = value["resets_at"]
        .as_str()
        .and_then(|stamp| chrono::DateTime::parse_from_rfc3339(stamp).ok())
        .map(|stamp| stamp.timestamp_millis())
        .filter(|stamp| *stamp > 0);
    Some((used, reset))
}

fn window(
    (id, period): (&str, i64),
    used: f64,
    reset: Option<i64>,
    observed: i64,
    ttl_ms: i64,
) -> QuotaWindow {
    QuotaWindow {
        id: id.into(),
        model_ids: None,
        used_percent: used,
        reset_at_ms: reset,
        window_ms: Some(period),
        observed_at_ms: observed,
        expires_at_ms: observed + ttl_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn structured_quota_keeps_exact_resets_and_ignores_model_specific_windows() {
        let rates = json!({
            "five_hour": {"utilization": 0, "resets_at": null},
            "limits": [
                {"kind": "session", "percent": 85},
                {"kind": "weekly_sonnet", "percent": 4},
                {"kind": "weekly_all", "percent": 71, "resets_at": "2031-04-03T19:00:59.997007+09:00"},
            ],
        });
        let reply = json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": "quota",
            "response": {"rate_limits_available": true,
                "session": {"total_cost_usd": 0, "model_usage": {}}, "rate_limits": rates}
        }});
        let output = reply.to_string();
        let windows = parse_control(output.as_bytes(), 60_000).unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].used_percent, 0.0);
        assert_eq!(windows[0].reset_at_ms, None);
        assert_eq!(windows[1].used_percent, 71.0);
        assert_eq!(
            windows[1].reset_at_ms,
            Some(
                chrono::DateTime::parse_from_rfc3339("2031-04-03T10:00:59.997Z")
                    .unwrap()
                    .timestamp_millis()
            ),
        );

        let unexpected =
            format!("{output}\n{{\"type\":\"result\",\"is_error\":false,\"num_turns\":1}}\n");
        assert!(parse_control(unexpected.as_bytes(), 60_000).is_err());
        assert!(parse_control(format!("{output}\n{output}\n").as_bytes(), 60_000).is_err());
    }
}

//! Codex's `wham/usage` endpoint: rate-limit groups, each with its own
//! verdict and up to two windows, read without guessing which window is
//! which or forcing a verdict into a percentage.

use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::model::{Limit, LimitScope, Measurement};

pub(crate) const USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";
pub(crate) const ACCOUNT_HEADER: &str = "ChatGPT-Account-Id";
pub(crate) const FEDRAMP_HEADER: (&str, &str) = ("X-OpenAI-Fedramp", "true");

fn seconds(value: Option<&Value>) -> Option<Duration> {
    value.and_then(Value::as_u64).map(Duration::from_secs)
}

fn named(value: &Value, key: &str) -> bool {
    value[key].as_str().is_some_and(|s| !s.trim().is_empty())
}

/// An object counts as a group even without windows. A verdict alone
/// supplies no percentage, and a plan cannot vouch for malformed groups.
pub(crate) fn parse_usage(body: &Value, observed_at: SystemTime) -> Option<Measurement> {
    let object = body.as_object()?;
    let mut limits = Vec::new();
    let mut recognized = false;
    let mut group = |details: &Value, scope| {
        if !details.is_object() {
            return;
        }
        recognized = true;
        for key in ["primary_window", "secondary_window"] {
            let Some(window) = details[key].as_object() else {
                continue;
            };
            let resets_at = window
                .get("reset_at")
                .and_then(Value::as_i64)
                .and_then(crate::time::from_epoch_seconds)
                .or_else(|| observed_at.checked_add(seconds(window.get("reset_after_seconds"))?));
            limits.push(Limit {
                scope,
                inactive: false,
                used_percent: window
                    .get("used_percent")
                    .and_then(Value::as_f64)
                    .filter(|value| value.is_finite()),
                duration: seconds(window.get("limit_window_seconds")),
                resets_at,
            });
        }
    };
    group(&body["rate_limit"], LimitScope::Main);
    if let Some(additional) = body["additional_rate_limits"].as_array() {
        for entry in additional {
            if named(entry, "limit_name") && named(entry, "metered_feature") {
                group(&entry["rate_limit"], LimitScope::Other);
            }
        }
    }
    let malformed = object.get("rate_limit").is_some_and(|v| !v.is_null())
        || object
            .get("additional_rate_limits")
            .is_some_and(|v| !v.is_null() && !matches!(v, Value::Array(rows) if rows.is_empty()));
    if !recognized && (!named(body, "plan_type") || malformed) {
        return None;
    }
    Some(Measurement {
        observed_at,
        limits,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    #[test]
    fn groups_keep_windows_and_ignore_verdicts() {
        let body = serde_json::json!({
            "plan_type": "pro",
            "rate_limit": {
                "allowed": true, "limit_reached": false,
                "primary_window": {"used_percent": 12, "limit_window_seconds": 18000,
                                   "reset_after_seconds": 600, "reset_at": 1_791_378_000},
                "secondary_window": null
            },
            "additional_rate_limits": [
                {"limit_name": "codex_other", "metered_feature": "cloud",
                 "rate_limit": {"allowed": false, "limit_reached": true,
                                "primary_window": null, "secondary_window": null}}
            ],
            "rate_limit_reached_type": {"type": "something_new"}
        });
        let measurement = parse_usage(&body, UNIX_EPOCH).expect("usage");
        assert_eq!(measurement.limits.len(), 1);
        let primary = &measurement.limits[0];
        assert_eq!(primary.scope, LimitScope::Main);
        assert_eq!(primary.used_percent, Some(12.0));
        assert_eq!(primary.duration, Some(Duration::from_secs(18_000)));
        assert_eq!(
            primary.resets_at,
            Some(UNIX_EPOCH + Duration::from_secs(1_791_378_000))
        );
        let mut changed = body;
        changed["plan_type"] = serde_json::json!("other");
        changed["rate_limit"]["allowed"] = serde_json::json!(false);
        changed["additional_rate_limits"][0]["limit_name"] = serde_json::json!("changed");
        assert_eq!(parse_usage(&changed, UNIX_EPOCH), Some(measurement));
    }

    #[test]
    fn additional_windows_need_both_names_and_resolve_relative_time_at_receipt() {
        let mut body = serde_json::json!({"additional_rate_limits":[{
            "limit_name":"group", "metered_feature":"feature",
            "rate_limit":{"secondary_window":{"reset_after_seconds":120}}
        }]});
        let at = UNIX_EPOCH + Duration::from_secs(600);
        let measurement = parse_usage(&body, at).expect("additional");
        let limit = &measurement.limits[0];
        assert_eq!(limit.scope, LimitScope::Other);
        assert_eq!(limit.resets_at, Some(at + Duration::from_secs(120)));
        body["additional_rate_limits"][0]["metered_feature"] = serde_json::json!(" ");
        assert!(parse_usage(&body, at).is_none());
    }

    #[test]
    fn missing_fields_stay_unknown() {
        let body = serde_json::json!({"rate_limit": {"primary_window": {}}});
        let measurement = parse_usage(&body, UNIX_EPOCH).expect("usage");
        assert_eq!(measurement.limits[0].used_percent, None);
    }

    #[test]
    fn a_body_with_nothing_recognizable_is_a_failure() {
        let mut plan = serde_json::json!({"plan_type": "pro"});
        assert!(
            parse_usage(&plan, UNIX_EPOCH)
                .expect("withdrawal")
                .limits
                .is_empty()
        );
        plan["additional_rate_limits"] = serde_json::json!([{}]);
        assert!(parse_usage(&plan, UNIX_EPOCH).is_none());
        assert_eq!(parse_usage(&serde_json::json!({}), UNIX_EPOCH), None);
        assert_eq!(parse_usage(&serde_json::json!("x"), UNIX_EPOCH), None);
    }
}

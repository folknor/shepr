//! Display the merged account names, readings and any announced reset. The identity used
//! for merging stays on the host, even when several logins share a label.
use serde_json::{Value, json};
use shepr_client::usage::{
    Account, CODEX_RESETS_URL, RESET_SOURCE, explanation, limit, reply_age, reset_notice,
    reset_visible,
};
use shepr_protocol::usage::{CodexReset, Health};

pub(super) fn snapshot(accounts: &[Account], reset: Option<CodexReset>) -> Value {
    let rows: Vec<_> = accounts.iter().map(account).collect();
    let notice = reset.filter(|r| reset_visible(*r)).map(|reset| {
        let (title, when) = reset_notice(reset);
        json!({"title":title, "when":when, "source":RESET_SOURCE, "url":CODEX_RESETS_URL})
    });
    json!({"type":"usage", "accounts":rows, "codexReset":notice, "codexResetCheck":reset.map(|r| r.check)})
}

fn account(a: &Account) -> Value {
    let hosts: Vec<_> = a
        .hosts
        .iter()
        .map(|(name, health)| json!({"name":name, "message":explanation(*health)}))
        .collect();
    let r = &a.reading;
    let mut windows = Vec::new();
    let mut reason = None;
    if r.health == Health::Current {
        reason = r.missing_percent_reason();
        for (index, w) in r.windows.iter().enumerate() {
            let detail = limit(r, index);
            windows.push(json!({
                "label":detail.name, "left":detail.left, "reset":match detail.minutes {
                    None => "Reset unknown".to_owned(),
                    Some(0) => "Reset due".to_owned(),
                    Some(_) => format!("Resets in {}", detail.reset),
                },
                "low":shepr_protocol::usage::low(detail.left),
                "age":reply_age(w, r.minute)
            }));
        }
    }
    json!({"label":a.label, "hosts":hosts, "windows":windows, "reason":reason})
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_protocol::usage::{
        Announcement, Provider, Reading, ResetCheck, ResetTime, Scope, Window,
    };

    #[test]
    fn codex_reset_can_appear_and_clear_without_an_account_change() {
        let notice = CodexReset {
            check: ResetCheck::Checked,
            announcement: Some(Announcement::Banked(ResetTime::In(
                std::num::NonZeroU64::new(30).expect("minutes"),
            ))),
        };
        let shown = snapshot(&[], Some(notice));
        assert_eq!(
            shown["codexReset"],
            json!({"title":"Codex banked reset","when":"in 30m","source":RESET_SOURCE,"url":CODEX_RESETS_URL})
        );
        let failed = snapshot(
            &[],
            Some(CodexReset {
                check: ResetCheck::Failed,
                announcement: None,
            }),
        );
        assert_eq!(failed["codexReset"]["when"], "Check failed");
        let cleared = snapshot(
            &[],
            Some(CodexReset {
                announcement: None,
                ..notice
            }),
        );
        assert_eq!(cleared["codexResetCheck"], "Checked");
        assert_eq!(snapshot(&[], None)["codexResetCheck"], Value::Null);
        assert_eq!(cleared["codexReset"], Value::Null);
        assert_eq!(cleared["accounts"], shown["accounts"]);
    }

    #[test]
    fn only_current_unexpired_limits_reach_the_browser() {
        let mut a = Account {
            label: "Claude".into(),
            hosts: vec![
                ("first".into(), Health::Current),
                ("second".into(), Health::Expired),
            ],
            other_samples: vec![],
            reading: Reading {
                provider: Provider::Claude,
                identity: Some([42; 32]),
                health: Health::Current,
                minute: 20,
                observed_at: None,
                windows: vec![Window {
                    scope: Scope::Main,
                    seconds: Some(18000),
                    remaining_percent: Some(0),
                    reset_at: Some(1500),
                    inactive: false,
                    reply_at: Some(1080),
                }],
            },
        };
        let row = account(&a);
        assert_eq!(
            row["windows"][0],
            json!({"label":"5h","left":0,"reset":"Resets in 5m","low":true,"age":"2m ago"})
        );
        assert_eq!(row["hosts"][1]["message"], explanation(Health::Expired));
        assert!(row.get("identity").is_none());
        for (left, expected) in [
            (Some(9), true),
            (Some(10), true),
            (Some(11), false),
            (None, false),
        ] {
            a.reading.windows[0].remaining_percent = left;
            assert_eq!(account(&a)["windows"][0]["low"], expected);
        }
        a.reading.windows[0].remaining_percent = Some(9);
        a.reading.minute = 25;
        let due = account(&a);
        assert_eq!(due["reason"], "reset - awaiting update");
        assert!(due["windows"][0]["left"].is_null());
        assert_eq!(due["windows"][0]["reset"], "Reset due");
        assert_eq!(due["windows"][0]["low"], false);
        a.reading.windows[0].reset_at = None;
        assert_eq!(account(&a)["windows"][0]["reset"], "Reset unknown");
        a.reading.health = Health::Stale;
        assert_eq!(account(&a)["windows"], json!([]));
        assert_eq!(snapshot(&[], None)["accounts"], json!([]));
    }
}

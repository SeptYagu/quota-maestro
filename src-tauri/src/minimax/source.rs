use super::{request, Client, Error, Extras, Result, Value};
use crate::codex::{QuotaSnapshot, RawCodexUsage};
use std::collections::HashSet;

fn integer(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn window(status: &Value, used: &Value, end: &Value, mins: u32) -> (QuotaSnapshot, bool) {
    if integer(status) == Some(3) {
        return (QuotaSnapshot::default(), true);
    }
    let percent = used.as_f64().or_else(|| {
        let text = used.as_str()?.trim();
        text.strip_suffix('%')
            .unwrap_or(text)
            .trim()
            .parse::<f64>()
            .ok()
    });
    let Some(used) = percent.filter(|p| (0.0..=100.0).contains(p)) else {
        return (QuotaSnapshot::default(), false);
    };
    let resets_at = integer(end)
        .filter(|ms| (1_000_000_000_000..=253_402_300_799_999).contains(ms))
        .map(|ms| ms / 1000);
    (
        QuotaSnapshot {
            used_percent: Some(used),
            resets_at,
            window_duration_mins: Some(mins),
        },
        false,
    )
}

pub(super) fn quota(data: &Value, identity: &str, now: i64) -> Result<RawCodexUsage> {
    let buckets = data["model_remains"].as_array().ok_or(Error::Response)?;
    let bucket = buckets
        .iter()
        .find(|row| row["model_name"] == "general")
        .ok_or(Error::Response)?;
    let (five_hour, five_hour_unlimited) = window(
        &bucket["current_interval_status"],
        &bucket["current_interval_used_percent"],
        &bucket["end_time"],
        300,
    );
    let (weekly, week_unlimited) = window(
        &bucket["current_weekly_status"],
        &bucket["current_weekly_used_percent"],
        &bucket["weekly_end_time"],
        10080,
    );
    if !five_hour_unlimited
        && !week_unlimited
        && five_hour.used_percent.is_none()
        && weekly.used_percent.is_none()
    {
        return Err(Error::Response);
    }
    Ok(RawCodexUsage {
        account_id: Some(identity.into()),
        weekly_only: false,
        five_hour,
        weekly,
        minimax: Extras {
            five_hour_unlimited,
            week_unlimited,
            bonus_credits_display: None,
        },
        credits_display: "—".into(),
        credits_balance: None,
        has_credits: false,
        fetched_at: now,
        antigravity_weekly: None,
        notification_five_hour: None,
        captured_windows: None,
        quota_pool: None,
    })
}

// Points are decimal, not currency. Keep two places without floating point accumulation.
fn hundredths(value: &Value) -> Option<u64> {
    let text = if value.is_number() {
        value.to_string()
    } else {
        value.as_str()?.trim().replace(',', "")
    };
    let (whole, frac) = text.split_once('.').unwrap_or((&text, ""));
    if frac.len() > 2 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let cents = match frac.len() {
        0 => 0,
        1 => frac.parse::<u64>().ok()? * 10,
        _ => frac.parse().ok()?,
    };
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(cents)
}

#[derive(Default)]
pub(super) struct Ledger {
    purchased: u64,
    free: u64,
    total: Option<usize>,
    seen: HashSet<String>,
}

impl Ledger {
    fn page(&mut self, data: &Value, now: i64) -> Result<bool> {
        let page = data["details"].as_array().ok_or(Error::Response)?;
        let total = integer(&data["total_count"])
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(Error::Response)?;
        if total > 5000 || self.total.is_some_and(|n| n != total) || page.len() > 100 {
            return Err(Error::Response);
        }
        self.total = Some(total);
        let before = self.seen.len();
        for row in page {
            if !self.seen.insert(row.to_string()) {
                continue;
            }
            let pool = match integer(&row["credit_type"]) {
                Some(1) => &mut self.purchased,
                Some(2) => &mut self.free,
                _ => continue,
            };
            let expires = integer(&row["expire_at_ms"]).ok_or(Error::Response)?;
            if expires > 0 && expires <= now {
                continue;
            }
            let amount = hundredths(&row["remaining_amount"]).ok_or(Error::Response)?;
            *pool = pool.checked_add(amount).ok_or(Error::Response)?;
        }
        if self.seen.len() == total {
            return Ok(true);
        }
        if self.seen.len() > total || self.seen.len() == before {
            return Err(Error::Response);
        }
        Ok(false)
    }
    pub(super) fn apply(self, raw: &mut RawCodexUsage) {
        let points = |n: u64| format!("{}.{:02}", n / 100, n % 100);
        raw.credits_display = points(self.purchased);
        raw.credits_balance = Some(raw.credits_display.clone());
        raw.minimax.bonus_credits_display = Some(points(self.free));
        raw.has_credits = self.free > 0 || self.purchased > 0;
    }
}

pub(super) async fn credits(http: &Client, token: &str) -> Result<Ledger> {
    let mut ledger = Ledger::default();
    let now = chrono::Utc::now().timestamp_millis();
    for page in 1..=50 {
        let url = format!(
            "https://agent.minimax.cn/minimax-cloud/api/v1/credit/details?page_number={page}&page_size=100"
        );
        let data = request(http.get(url).bearer_auth(token)).await?;
        if ledger.page(&data, now)? {
            return Ok(ledger);
        }
    }
    Err(Error::Response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn sample() -> Value {
        json!({"model_remains":[{"model_name":"other"},{"model_name":"general","current_interval_status":1,"current_interval_used_percent":"12.34%","end_time":2000000000999_i64,"current_weekly_status":3,"current_weekly_used_percent":"100%","weekly_end_time":"2000100000000"}]})
    }
    #[test]
    fn precision_unlimited_unknown_and_seconds() {
        let mut data = sample();
        let raw = quota(&data, "test", 1900000000).unwrap();
        assert_eq!(raw.five_hour.used_percent, Some(12.34));
        assert_eq!(raw.weekly, QuotaSnapshot::default());
        let ui = raw.to_ui(None, None);
        assert_eq!(ui.five_hour_remaining_percent, Some(88));
        assert_eq!(ui.five_hour_resets_at, Some(2000000000));
        assert_eq!(serde_json::to_value(ui).unwrap()["weekUnlimited"], true);
        data["model_remains"][1]["current_interval_used_percent"] = json!("N/A");
        data["model_remains"][1]["current_weekly_status"] = json!(1);
        let raw = quota(&data, "test", 1900000000).unwrap();
        assert!(raw.five_hour.used_percent.is_none() && !raw.minimax.five_hour_unlimited);
        assert_eq!(raw.weekly.resets_at, Some(2000100000));
        data["model_remains"][1]["current_weekly_used_percent"] = json!("-2%");
        assert_eq!(quota(&data, "test", 1900000000), Err(Error::Response));
        assert!(quota(&json!({}), "test", 1900000000).is_err());
    }
    #[test]
    fn ledger_requires_complete_pages_and_skips_expired_grants() {
        let mut ledger = Ledger::default();
        let first = json!({"total_count":3,"details":[{"credit_type":2,"expire_at_ms":100,"remaining_amount":"999.00"},{"credit_type":2,"expire_at_ms":0,"remaining_amount":"1,000.1"}]});
        assert!(!ledger.page(&first, 100).unwrap());
        assert!(ledger.page(&first, 100).is_err());
        assert!(ledger.page(&json!({"details":[{"credit_type":1,"expire_at_ms":102,"remaining_amount":"12.34"}],"total_count":3}),100).unwrap());
        let mut raw = quota(&sample(), "fixture", 1900000000).unwrap();
        ledger.apply(&mut raw);
        assert_eq!(raw.credits_display, "12.34");
        assert_eq!(
            raw.minimax.bonus_credits_display.as_deref(),
            Some("1000.10")
        );
        assert_eq!(hundredths(&json!("N/A")), None);
    }
}

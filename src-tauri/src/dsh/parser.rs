//! Strict parsing of the public dsh-codex-subscription 3.2.3 projections.
//! No local Codex file, pipe, OAuth credential or alternate provider is consulted.
use super::{Account, AccountReading};
use crate::codex::{client::pro_plan, QuotaSnapshot, RawCodexUsage};
use serde_json::Value;
use std::collections::HashSet;

pub(super) fn text(value: &Value, max: usize) -> Result<String, String> {
    let text = value.as_str().ok_or("Malformed DSH text field")?;
    if text.is_empty() || text.len() > max || text.chars().any(char::is_control) {
        return Err("Malformed DSH text field".into());
    }
    Ok(text.into())
}

pub(super) fn rpc_response(value: Value, rpc_id: &str) -> Result<Value, String> {
    if value.get("type").and_then(Value::as_str) != Some("server-response")
        || value.get("rpcId").and_then(Value::as_str) != Some(rpc_id)
    {
        return Err("DSH RPC response identity mismatch".into());
    }
    // Remote error messages may contain URLs or authentication material; never
    // forward them to the frontend, logs, or persisted settings.
    let result = value.get("result").ok_or("Malformed DSH RPC response")?;
    if result.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err("DSH RPC request was rejected".into());
    }
    result
        .get("value")
        .cloned()
        .ok_or_else(|| "Missing DSH RPC value".into())
}

pub(super) fn accounts(value: &Value) -> Result<Vec<Account>, String> {
    if value.get("authenticated").and_then(Value::as_bool) != Some(true)
        || value.get("provider").and_then(Value::as_str) != Some("openai-codex")
    {
        return Err("DSH Codex subscription is not authenticated".into());
    }
    let rows = value
        .get("accounts")
        .and_then(Value::as_array)
        .ok_or("Missing DSH account identities")?;
    if rows.is_empty() || rows.len() > 256 {
        return Err("Invalid DSH account list".into());
    }
    let mut ids = HashSet::new();
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let id = text(&row["id"], 256)?;
        if !ids.insert(id.clone()) {
            return Err("Duplicate DSH account identity".into());
        }
        result.push(Account {
            id,
            label: text(&row["label"], 256)?,
            active: row["active"]
                .as_bool()
                .ok_or("Missing DSH active account state")?,
        });
    }
    if result.iter().filter(|account| account.active).count() != 1 {
        return Err("DSH must expose exactly one active Codex account".into());
    }
    Ok(result)
}

fn account_row<'a>(value: &'a Value, id: &str) -> Option<&'a Value> {
    value["accounts"].as_array()?.iter().find(|row| row["id"] == id)
}

// The status and quota projections can expose different account fields.
// Keep this signal local to the current poll, never in the connection cache.
pub(super) fn accounts_with_plan(value: &Value, requested: &str) -> Result<(Vec<Account>, bool), String> {
    let identities = accounts(value)?;
    let pro = account_row(value, requested)
        .is_some_and(|row| row["active"] == true && pro_plan(&[row]) == Some(true));
    Ok((identities, pro))
}

pub(super) fn active_account(accounts: &[Account], requested: &str) -> Result<String, String> {
    if requested.is_empty() {
        return Err("Select an explicit DSH active account".into());
    }
    match accounts.iter().find(|account| account.active) {
        Some(account) if account.id == requested => Ok(account.id.clone()),
        _ => Err("DSH account changed or is not active; select the current active account".into()),
    }
}

pub(super) fn consistent_identity(
    before: &[Account],
    after: &[Account],
    requested: &str,
) -> Result<(), String> {
    active_account(before, requested)?;
    active_account(after, requested)?;
    let before_ids: HashSet<_> = before.iter().map(|a| a.id.as_str()).collect();
    let after_ids: HashSet<_> = after.iter().map(|a| a.id.as_str()).collect();
    if before_ids != after_ids {
        return Err("DSH account identities changed during the request".into());
    }
    Ok(())
}

fn selected_usage<'a>(value: &'a Value, account_id: &str, expected: Option<&[Account]>) -> Result<&'a Value, String> {
    let rows = value["accounts"].as_array().ok_or("Missing DSH account usage list")?;
    if rows.is_empty() || rows.len() > 256 {
        return Err("Invalid DSH account usage list".into());
    }
    let mut seen = HashSet::new();
    let mut selected = None;
    for row in rows {
        let id = text(&row["id"], 256)?;
        if id == account_id { selected = Some(row); }
        if !seen.insert(id) {
            return Err("Duplicate DSH account usage identity".into());
        }
    }
    if expected.is_some_and(|accounts| accounts.len() != seen.len() || accounts.iter().any(|a| !seen.contains(&a.id))) {
        return Err("DSH usage account identities changed during the request".into());
    }
    selected.ok_or_else(|| "Selected DSH account has no usage response".into())
}

#[cfg(test)]
fn usage(value: &Value, account_id: &str, now_ms: i64) -> Result<RawCodexUsage, String> {
    parse_usage(selected_usage(value, account_id, None)?, account_id, now_ms, false).map(|(raw, _)| raw)
}

fn parse_usage(
    row: &Value, account_id: &str, now_ms: i64, verified_pro: bool,
) -> Result<(RawCodexUsage, i64), String> {
    if row.get("error").is_some() {
        return Err("Could not read the selected DSH account usage".into());
    }
    let reading = row
        .get("usage")
        .ok_or("Missing selected DSH account usage")?;
    let fetched_ms = reading["fetchedAt"]
        .as_i64()
        .ok_or("Invalid DSH usage fetchedAt")?;
    if fetched_ms < 1_577_836_800_000
        || fetched_ms > now_ms.saturating_add(5_000)
        || fetched_ms < now_ms.saturating_sub(300_000)
    {
        return Err("DSH usage timestamp is invalid or stale".into());
    }
    let fetched_at = fetched_ms / 1000;
    let limits = reading["rateLimits"]
        .as_array()
        .ok_or("Missing DSH Codex rate limits")?;
    let codex: Vec<_> = limits
        .iter()
        .filter(|limit| limit["id"] == "codex")
        .collect();
    if codex.len() != 1 {
        return Err("Missing or ambiguous DSH Codex rate limit".into());
    }
    let windows = codex[0]["windows"]
        .as_array()
        .ok_or("Missing DSH Codex rate-limit windows")?;
    if windows.is_empty() || windows.len() > 16 {
        return Err("Invalid DSH Codex rate-limit windows".into());
    }
    let mut five_hour = None;
    let mut weekly = None;
    let mut pro_placeholder = false;
    for window in windows {
        let seconds = window["windowSeconds"]
            .as_u64()
            .ok_or("Invalid DSH quota duration")?;
        let target = match seconds {
            18_000 => &mut five_hour,
            604_800 => &mut weekly,
            _ => return Err("Unsupported DSH Codex quota window duration".into()),
        };
        if target.is_some() || (seconds == 18_000 && pro_placeholder) {
            return Err("Duplicate DSH Codex quota window duration".into());
        }
        if seconds == 18_000 && window["usedPercent"].is_null()
            && window["remainingPercent"].is_null() && window["resetsAt"].is_null()
            && pro_plan(&[row, reading, codex[0]]).unwrap_or(verified_pro)
        {
            pro_placeholder = true;
            continue;
        }
        let used = window["usedPercent"]
            .as_f64()
            .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
            .ok_or("Invalid DSH quota percentage")?;
        if let Some(remaining) = window.get("remainingPercent") {
            let remaining = remaining
                .as_f64()
                .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
                .ok_or("Invalid DSH remaining quota percentage")?;
            if (used + remaining - 100.0).abs() > 0.000_001 {
                return Err("Inconsistent DSH quota percentages".into());
            }
        }
        let reset = match window.get("resetsAt") {
            // The subscription bridge omits a reset time when the source
            // supplies none. An explicit zero-usage 5H row is distinct from
            // an absent row or an invalid timestamp.
            None | Some(Value::Null) if seconds == 18_000 && used == 0.0 => None,
            Some(value) => Some(value.as_i64()
                .filter(|v| *v > fetched_at && *v <= fetched_at.saturating_add(seconds as i64 * 2))
                .ok_or("Invalid DSH quota reset timestamp")?),
            None => return Err("Missing DSH quota reset timestamp".into()),
        };
        *target = Some(QuotaSnapshot {
            used_percent: Some(used),
            resets_at: reset,
            window_duration_mins: Some((seconds / 60) as u32),
        });
    }
    if pro_placeholder && weekly.is_none() {
        return Err("Missing DSH weekly quota".into());
    }
    let mut credits_balance = None;
    let mut has_credits = false;
    let mut credits_display = "—".to_owned();
    if let Some(credits) = reading.get("credits") {
        let unlimited = credits["unlimited"]
            .as_bool()
            .ok_or("Invalid DSH credit projection")?;
        has_credits = true;
        if let Some(balance) = credits.get("balance") {
            let value = text(balance, 64)?;
            let number = value
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .ok_or("Invalid DSH credit balance")?;
            if !value.bytes().all(|c| c.is_ascii_digit() || c == b'.') || number > 1e15 {
                return Err("Invalid DSH credit balance".into());
            }
            credits_display = value.clone();
            credits_balance = Some(value);
        }
        if unlimited {
            credits_display = "Unlimited".into();
        }
    }
    Ok((RawCodexUsage {
        account_id: Some(account_id.into()),
        minimax: Default::default(),
        weekly_only: five_hour.is_none() && weekly.is_some(),
        five_hour: five_hour.unwrap_or_default(),
        weekly: weekly.unwrap_or_default(),
        credits_display,
        credits_balance,
        has_credits,
        fetched_at,
        antigravity_weekly: None,
        quota_pool: None, notification_five_hour: None, captured_windows: None,
    }, fetched_ms))
}

pub(super) fn fresh_usage(
    value: &Value,
    account_id: &str,
    now_ms: i64,
    started_ms: i64,
    previous_ms: Option<i64>,
    expected: &[Account],
    verified_pro: bool,
) -> Result<(RawCodexUsage, i64), String> {
    let row = selected_usage(value, account_id, Some(expected))?;
    let (raw, fetched_ms) = parse_usage(row, account_id, now_ms, verified_pro)?;
    // force:true still joins earlier flights; never relabel one as a new sample.
    if fetched_ms < started_ms || previous_ms.is_some_and(|previous| fetched_ms <= previous) {
        return Err(
            "DSH returned an earlier or duplicate quota observation; wait for the next refresh"
                .into(),
        );
    }
    Ok((raw, fetched_ms))
}

/// One line per account, in DSH's order. An account that cannot be read never
/// affects the others. The active account's own reading stays with `fresh_usage`.
pub(super) fn account_readings(
    value: &Value, status: &Value, accounts: Vec<Account>, active_id: &str, now_ms: i64,
) -> Result<Vec<AccountReading>, String> {
    selected_usage(value, active_id, Some(&accounts))?;
    Ok(accounts.into_iter().map(|account| {
        if account.active {
            return AccountReading { account, usage: None, failed: false };
        }
        let pro = account_row(status, &account.id).is_some_and(|row| pro_plan(&[row]) == Some(true));
        let usage = account_row(value, &account.id)
            .and_then(|row| parse_usage(row, &account.id, now_ms, pro).ok())
            .map(|(raw, _)| raw.to_ui(None, None));
        AccountReading { failed: usage.is_none(), account, usage }
    }).collect())
}

fn session_rows(value: &Value) -> Result<&Vec<Value>, String> {
    let rows = value["items"]
        .as_array()
        .ok_or("Malformed DSH session list")?;
    if rows.len() > 10_000 {
        return Err("DSH session list exceeds the limit".into());
    }
    let mut ids = HashSet::new();
    for row in rows {
        let id = text(&row["sessionId"], 256)?;
        if !ids.insert(id) {
            return Err("Duplicate DSH session identity".into());
        }
        if !row["running"].is_boolean()
            || !row["agentAvailable"].is_boolean()
            || !row["blank"].is_boolean()
        {
            return Err("Missing DSH session availability state".into());
        }
    }
    Ok(rows)
}
// The plugin exposes the active subscription and last-used provider. Some
// Hosts also expose an account on the projection. Never ignore a conflict,
// or infer a running route from the next model selection or a session title.
fn eligible(row: &Value, account_id: &str) -> bool {
    let projections = &row["projections"];
    let values = &projections["values"];
    let last = &values["modelSelection"]["lastUsed"];
    row["agentAvailable"] == true && row["blank"] == false && row["running"] == true
        && row["origin"].is_null() && row["parentSessionId"].is_null()
        && row.get("formatStatus").is_none_or(|value| value == "current")
        && [row, projections, values].iter().all(|value| value.get("archived").is_none_or(|v| v == false))
        && last["provider"] == "openai-codex"
        && [row, values, last].iter().all(|value| value.get("accountId").is_none_or(|v| v == account_id))
}

pub(super) fn pause_targets(value: &Value, account_id: &str) -> Result<Vec<String>, String> {
    session_rows(value)?.iter().filter(|row| eligible(row, account_id))
        .map(|row| text(&row["sessionId"], 256)).collect()
}

pub(super) fn pause_target(value: &Value, session_id: &str, account_id: &str) -> Result<bool, String> {
    Ok(session_rows(value)?.iter().any(|row| row["sessionId"] == session_id && eligible(row, account_id)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const NOW: i64 = 1_800_000_000_000;
    fn reading() -> Value {
        json!({"accounts":[{"id":"active-a","usage":{"fetchedAt":NOW-1000,"rateLimits":[{"id":"codex","windows":[
        {"windowSeconds":604800,"usedPercent":71.5,"remainingPercent":28.5,"resetsAt":NOW/1000+600000},
        {"windowSeconds":18000,"usedPercent":22,"remainingPercent":78,"resetsAt":NOW/1000+10000}]}]}}]})
    }
    fn identity() -> Vec<Account> {
        accounts(&json!({"authenticated":true,"provider":"openai-codex","accounts":[{"id":"active-a","label":"A","active":true},{"id":"b","label":"B","active":false}]})).unwrap()
    }
    #[test]
    fn maps_by_duration_not_ui_position_and_preserves_source_time() {
        let result = usage(&reading(), "active-a", NOW).unwrap();
        assert_eq!(result.five_hour.used_percent, Some(22.0));
        assert_eq!(result.weekly.used_percent, Some(71.5));
        assert_eq!(result.fetched_at, (NOW - 1000) / 1000);
        assert_eq!(result.account_id.as_deref(), Some("active-a"));
    }
    #[test]
    fn weekly_only_is_distinct_from_a_zero_five_hour_window() {
        let mut value = reading();
        assert!(!usage(&value, "active-a", NOW).unwrap().weekly_only());
        value["accounts"][0]["usage"]["rateLimits"][0]["windows"].as_array_mut().unwrap().pop();
        let parsed = usage(&value, "active-a", NOW).unwrap();
        assert!(parsed.weekly_only());
        let ui = parsed.to_ui(None, None);
        assert!(ui.weekly_only());
        assert_eq!(ui.five_hour_remaining_percent, None);
        assert_eq!(ui.week_remaining_percent, Some(29));
    }
    #[test]
    fn only_selected_pro_plan_metadata_can_explain_a_blank_dsh_short_window() {
        let mut data = reading();
        let short = json!({"windowSeconds":18000, "usedPercent":null});
        data["accounts"][0]["usage"]["rateLimits"][0]["windows"][1] = short.clone();
        data["accounts"][0]["label"] = json!("GPT Pro");
        assert!(usage(&data, "active-a", NOW).is_err());
        data["accounts"][0]["usage"]["planName"] = json!("GPT Pro");
        assert!(usage(&data, "active-a", NOW).unwrap().weekly_only());
        let mut duplicate = data.clone();
        duplicate["accounts"][0]["usage"]["rateLimits"][0]["windows"].as_array_mut().unwrap().push(short.clone());
        assert!(usage(&duplicate, "active-a", NOW).is_err());
        data["accounts"][0]["usage"]["rateLimits"][0]["windows"][1]["usedPercent"] = json!("bad");
        assert!(usage(&data, "active-a", NOW).is_err());
        data["accounts"][0]["usage"]["rateLimits"][0]["windows"] = json!([short]);
        assert!(usage(&data, "active-a", NOW).is_err());
    }

    #[test]
    fn status_plan_is_account_scoped_and_only_fills_missing_metadata() {
        let status = json!({"authenticated":true, "provider":"openai-codex", "accounts":[
            {"id":"active-a", "label":"Pro", "active":true},
            {"id":"b", "label":"B", "active":false, "planName":"ChatGPT Pro"}
        ]});
        for requested in ["active-a", "b"] {
            assert!(!accounts_with_plan(&status, requested).unwrap().1);
        }
        let mut status = status;
        status["accounts"][0]["plan"] = json!({"display_name":"GPT Pro"});
        let (accounts, pro) = accounts_with_plan(&status, "active-a").unwrap();
        assert!(pro);
        let parse = |data: &Value| fresh_usage(data, "active-a", NOW, NOW - 1000, None, &accounts[..1], pro);
        let mut data = reading();
        assert!(!parse(&data).unwrap().0.weekly_only());
        data["accounts"][0]["usage"]["rateLimits"][0]["windows"][1] = json!({"windowSeconds":18000});
        assert!(parse(&data).unwrap().0.weekly_only());
        data["accounts"][0]["usage"]["planName"] = json!("Plus");
        assert!(parse(&data).is_err());
    }

    #[test]
    fn every_account_is_read_on_its_own_and_listed_in_dsh_order() {
        let status = json!({"authenticated":true, "provider":"openai-codex", "accounts":[
            {"id":"b", "label":"B", "active":false},
            {"id":"active-a", "label":"A", "active":true},
            {"id":"pro", "label":"C", "active":false, "planName":"ChatGPT Pro"},
            {"id":"broken", "label":"D", "active":false}
        ]});
        let row = |id: &str| {
            let mut row = reading()["accounts"][0].clone();
            row["id"] = json!(id);
            row
        };
        let mut data = json!({"accounts":[row("active-a"), row("b"), row("pro"), {"id":"broken","error":"offline"}]});
        // Only an account's own Pro plan can explain its blank five-hour window.
        data["accounts"][2]["usage"]["rateLimits"][0]["windows"][1] = json!({"windowSeconds":18000});
        let list = |data: &Value| account_readings(data, &status, accounts(&status).unwrap(), "active-a", NOW);
        let summary = |data: &Value| list(data).unwrap().into_iter().map(|line| {
            let usage = line.usage.map(|u| (u.five_hour_remaining_percent, u.week_remaining_percent, u.weekly_only()));
            (line.account.id, line.failed, usage)
        }).collect::<Vec<_>>();
        let expected = [
            ("b".to_owned(), false, Some((Some(78), Some(29), false))),
            ("active-a".to_owned(), false, None),
            ("pro".to_owned(), false, Some((None, Some(29), true))),
            ("broken".to_owned(), true, None),
        ];
        assert_eq!(summary(&data), expected);
        // The active account reports its own failure through `fresh_usage`.
        data["accounts"][0] = json!({"id":"active-a","error":"offline"});
        assert_eq!(summary(&data), expected);
        data["accounts"][1]["usage"]["rateLimits"][0]["windows"][1] = json!({"windowSeconds":18000});
        assert!(list(&data).unwrap()[0].failed);
        data["accounts"].as_array_mut().unwrap().pop();
        assert!(list(&data).is_err());
    }

    #[test]
    fn accounts_are_numbered_after_their_names_unless_that_is_ambiguous() {
        let numbers = |labels: [&str; 2]| {
            AccountReading::numbers(&labels.map(|label| AccountReading {
                account: Account { id: "id".into(), label: label.into(), active: false },
                usage: None,
                failed: false,
            }))
        };
        assert_eq!(numbers(["Account 1", "Account 2"]), [1, 2]);
        // Removing an account from DSH does not rename the others.
        assert_eq!(numbers(["Account 3", "Account 2"]), [3, 2]);
        for labels in [["Account 2", "Account 2"], ["Work", "Account 1"], ["Account 0", "Account 7"], ["Account 5", "Account 1000"]] {
            assert_eq!(numbers(labels), [1, 2], "{labels:?}");
        }
    }

    #[test]
    fn only_an_explicit_zero_five_hour_row_can_omit_the_reset_time() {
        let mut value = reading();
        let row = &mut value["accounts"][0]["usage"]["rateLimits"][0]["windows"][1];
        *row = json!({"windowSeconds":18000,"usedPercent":0,"remainingPercent":100});
        let idle = usage(&value, "active-a", NOW).unwrap();
        assert_eq!(idle.five_hour.used_percent, Some(0.0));
        assert_eq!(idle.five_hour.resets_at, None);
        assert_eq!(idle.weekly.used_percent, Some(71.5));

        value["accounts"][0]["usage"]["rateLimits"][0]["windows"][1]["resetsAt"] = json!(0);
        assert!(usage(&value, "active-a", NOW).is_err());
        value["accounts"][0]["usage"]["rateLimits"][0]["windows"][1] =
            json!({"windowSeconds":18000,"usedPercent":1,"remainingPercent":99});
        assert!(usage(&value, "active-a", NOW).is_err());
        let mut missing_weekly = reading();
        missing_weekly["accounts"][0]["usage"]["rateLimits"][0]["windows"][0] =
            json!({"windowSeconds":604800,"usedPercent":0,"remainingPercent":100});
        assert!(usage(&missing_weekly, "active-a", NOW).is_err());
    }

    #[test]
    fn rejects_wrong_account_duplicates_invalid_times_and_numbers() {
        assert!(usage(&reading(), "b", NOW).is_err());
        let mut value = reading();
        let duplicate = value["accounts"][0].clone();
        value["accounts"].as_array_mut().unwrap().push(duplicate);
        assert!(usage(&value, "active-a", NOW).is_err());
        for invalid in [json!(-1), json!(101), json!("NaN"), json!(null)] {
            let mut value = reading();
            value["accounts"][0]["usage"]["rateLimits"][0]["windows"][0]["usedPercent"] = invalid;
            assert!(usage(&value, "active-a", NOW).is_err());
        }
        for timestamp in [NOW + 5001, NOW - 300001, 0] {
            let mut value = reading();
            value["accounts"][0]["usage"]["fetchedAt"] = json!(timestamp);
            assert!(usage(&value, "active-a", NOW).is_err());
        }
        let mut value = reading();
        value["accounts"][0]["usage"]["rateLimits"][0]["windows"][0]["resetsAt"] = json!(0);
        assert!(usage(&value, "active-a", NOW).is_err());
        let mut value = reading();
        value["accounts"][0]["usage"]["rateLimits"][0]["windows"][0]["windowSeconds"] = json!(3600);
        assert!(usage(&value, "active-a", NOW).is_err());
    }
    #[test]
    fn account_switch_and_nonactive_selection_fail_closed() {
        let before = identity();
        let mut after = before.clone();
        after[0].active = false;
        after[1].active = true;
        assert!(consistent_identity(&before, &after, "active-a").is_err());
        assert!(consistent_identity(&before, &before, "b").is_err());
        assert!(consistent_identity(&before, &before, "").is_err());
        assert!(consistent_identity(&before, &before, "active-a").is_ok());
        let mut after = before.clone();
        after.pop();
        assert!(consistent_identity(&before, &after, "active-a").is_err());
    }
    #[test]
    fn all_three_responses_must_have_the_same_account_id_set() {
        let before = identity();
        assert!(selected_usage(&reading(), "active-a", Some(&before)).is_err());
        let mut complete = reading();
        complete["accounts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"b","error":"Unavailable"}));
        assert!(selected_usage(&complete, "active-a", Some(&before)).is_ok());
        complete["accounts"][1]["id"] = json!("unexpected");
        assert!(selected_usage(&complete, "active-a", Some(&before)).is_err());
    }
    #[test]
    fn rejects_earlier_flights_duplicate_and_backwards_observations() {
        assert!(fresh_usage(&reading(), "active-a", NOW, NOW, None, &identity()[..1], false).is_err());
        assert!(fresh_usage(&reading(), "active-a", NOW, NOW - 1000, Some(NOW - 1000), &identity()[..1], false).is_err());
        assert!(fresh_usage(&reading(), "active-a", NOW, NOW - 1000, Some(NOW), &identity()[..1], false).is_err());
        assert!(fresh_usage(&reading(), "active-a", NOW, NOW - 1000, Some(NOW - 1001), &identity()[..1], false).is_ok());
    }
    #[test]
    fn pause_targets_require_existing_running_ordinary_last_used_route() {
        let original = json!({"items":[{"sessionId":"ordinary","agentAvailable":true,"running":true,"blank":false,"formatStatus":"current","projections":{"kind":"cached","asOfSeq":1,"values":{"title":"Work","modelSelection":{"lastUsed":{"provider":"openai-codex"},"next":{"provider":"other"}}}}}]});
        assert!(pause_target(&original, "ordinary", "a").unwrap());
        assert!(!pause_target(&original, "missing", "a").unwrap());
        for (field, value) in [
            ("archived", json!(true)),
            ("accountId", json!("b")),
            ("running", json!(false)),
            ("agentAvailable", json!(false)),
            ("blank", json!(true)),
            ("origin", json!("subagent")),
            ("parentSessionId", json!("parent")),
            ("formatStatus", json!("migration-required")),
        ] {
            let mut listed = original.clone();
            listed["items"][0][field] = value;
            assert!(!pause_target(&listed, "ordinary", "a").unwrap());
        }
        for field in ["/projections/archived", "/projections/values/archived", "/projections/values/modelSelection/lastUsed/accountId"] {
            let mut listed = original.clone();
            let (parent, name) = field.rsplit_once('/').unwrap();
            listed["items"][0].pointer_mut(parent).unwrap()[name] = if name == "archived" { json!(true) } else { json!("b") };
            assert!(pause_targets(&listed, "a").unwrap().is_empty());
        }
        let mut listed = original.clone();
        listed["items"][0]["projections"]["values"]["modelSelection"]["lastUsed"] = json!(null);
        listed["items"][0]["projections"]["values"]["modelSelection"]["next"] =
            json!({"provider":"openai-codex"});
        assert!(!pause_target(&listed, "ordinary", "a").unwrap());
        let mut listed = original.clone();
        listed["items"][0]["projections"]["values"]["modelSelection"]["lastUsed"]["provider"] =
            json!("other");
        assert!(!pause_target(&listed, "ordinary", "a").unwrap());
    }
    #[test]
    fn validates_rpc_identity_and_redacts_server_errors() {
        let value =
            json!({"type":"server-response","rpcId":"a","result":{"ok":true,"value":{"x":1}}});
        assert_eq!(rpc_response(value.clone(), "a").unwrap(), json!({"x":1}));
        assert!(rpc_response(value, "b").is_err());
        let value = json!({"type":"server-response","rpcId":"a","result":{"ok":false,"error":{"message":"https://host?token=SECRET"}}});
        assert!(!rpc_response(value, "a").unwrap_err().contains("SECRET"));
    }
}

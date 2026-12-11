//! Pure templates and send-time absolute scheduling. No scheduler is called here.
use chrono::{Local, TimeZone};
use serde::Serialize;

pub const MAX_MESSAGE_LENGTH: usize = 2000;

pub fn valid_message(text: &str) -> bool {
    !text.trim().is_empty() && text.encode_utf16().count() <= MAX_MESSAGE_LENGTH
}

pub fn default_pause(language: &str) -> String {
    crate::pause_control::pause_message_for_language(language).to_owned()
}

/// The saved text, or the language's plain pause when it was never filled in
/// (unmigrated settings), so delivery never sends an empty or invalid prompt.
pub fn effective_message(text: &str, language: &str) -> String {
    if valid_message(text) { text.to_owned() } else { default_pause(language) }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Templates { pub pause: String, pub continuation: String }

pub fn templates(language: &str) -> Templates {
    let continuation = match crate::commands::resolve_locale(language) {
        "ru-RU" => concat!(
            "Кратко подведи итог работы и укажи следующий шаг. ",
            "Через automation_update настрой однократное продолжение в этом чате на {resume_at}. Если на это время уже есть активный таймер продолжения, используй его. ",
            "Если в чате есть запущенный Goal, поставь его на паузу. После итогов и настройки таймера немедленно остановись и заверши текущий ход.\n\n",
            "Текст heartbeat: «Возьми automation_id из контекста heartbeat, поставь вызвавший этот ход таймер на паузу и продолжи исходную работу со следующего шага из итогов».",
        ),
        "zh-CN" => concat!(
            "简要总结当前进度和下一步。",
            "用 automation_update 在本会话设置 {resume_at} 的一次性续跑定时器；若已有同一时刻的启用续跑定时器，就复用它。",
            "如果本会话有正在运行的 Goal，将它设为 paused。总结并设置定时器后，立即停止工作并结束本轮。\n\n",
            "心跳提示词：「用心跳中的 automation_id 暂停触发本轮的定时器，然后从总结的下一步继续原任务。」",
        ),
        "zh-Hant" => concat!(
            "簡要總結目前進度和下一步。",
            "用 automation_update 在本聊天設定 {resume_at} 的一次性續跑計時器；若已有同一時刻的啟用續跑計時器，就重用它。",
            "如果本聊天有執行中的 Goal，將它設為 paused。總結並設定計時器後，立即停止工作並結束本輪。\n\n",
            "心跳提示詞：「用心跳中的 automation_id 暫停觸發本輪的計時器，然後從總結的下一步繼續原任務。」",
        ),
        _ => concat!(
            "Briefly summarize the current progress and next step. ",
            "Use automation_update to set a one-time continuation timer in this chat for {resume_at}. Reuse an active continuation timer for the same time if one exists. ",
            "If this chat has a running Goal, set it to paused. After summarizing and setting the timer, stop immediately and end the current turn.\n\n",
            "Heartbeat prompt: “Use the automation_id from the heartbeat to pause the timer that triggered this turn, then resume the original work from the next step in the summary.”",
        ),
    };
    Templates { pause: default_pause(language), continuation: continuation.into() }
}

/// Update exact historical preset text only. Keep the preset's language and leave
/// even lightly customized text alone. Hashes are over the original UTF-8 strings
/// from 47c38a0/fb4c9ee, 56eca1f and eee17ea, respectively, within each locale.
pub fn upgrade_saved_continuation(text: &str) -> Option<String> {
    use sha2::{Digest, Sha256};

    if !text.contains("{resume_at}") || !valid_message(text) {
        return None;
    }
    let language = match format!("{:x}", Sha256::digest(text.as_bytes())).as_str() {
        "1122642092b7d084b5dc3555492e706870d2f46f5fa97940ba498fcc8cddca05"
        | "0a57d732143be44e600df416c39731ae3bae7b27880f449a12302aecb43775aa"
        | "6443e96d367ae718366f534caa47563dd939568c4350f6b1eb18e9852cdaaf16" => "en-US",
        "5f1a44ce1b9a5fdc36eca3f1f1b889a531026aadaafcd89f53d3422328dced40"
        | "c99532c728982235ca99aa6701c6454c7f48116551eeb9555e188589028816c3"
        | "90380cc3358d7970abf163a22f6006992779ad8f2c4f6da887d83dd8bbd23ff5" => "zh-CN",
        "027d0b96169dc3a5f40537ce40487f710cc676f7dca43362b210501bc5e9492d"
        | "2ca1f47e82727279217d4a296ed003e3e48cefa4fca4e58aebc89c08ff978b4e"
        | "6f8e3ca20e7fe74b5ffd181c652b422f937f248461e954a4271733b7d002201f" => "zh-Hant",
        "fc8ba375ce9ed66adaed790168a851cec15c117a6e8bbec99295564fa60b2a03"
        | "48853d13886ec831e11443705373d8c65c6fc8277c3f9c0b13dcce5ad37a61db"
        | "5d0d83ea54ec526492485d93cd5a4e5a20b4d77e60953e275b51d748b03f468f" => "ru-RU",
        _ => return None,
    };
    Some(templates(language).continuation)
}

/// The injected formatter makes overflow/expiry/zone failures deterministic in tests.
pub fn render_with(template: &str, reset: Option<i64>, now: i64, fallback: &str,
    format: impl FnOnce(i64) -> Option<String>) -> String {
    if !template.contains("{resume_at}") { return template.into(); }
    let target = reset.filter(|reset| *reset > now).and_then(|reset| reset.checked_add(120));
    target.and_then(format).map(|at| template.replace("{resume_at}", &at)).unwrap_or_else(|| fallback.into())
}

pub struct TimeZoneContext { zone:Option<String> }
impl TimeZoneContext {pub fn system()->Self {Self{zone:iana_time_zone::get_timezone().ok()}}}

pub fn render_five_hour(template: &str, reset: Option<i64>, now: i64, language: &str, context:&TimeZoneContext) -> String {
    render_with(template, reset, now, &default_pause(language), |target| {
        let zone=context.zone.as_ref()?;
        if iana_time_zone::get_timezone().ok().as_ref()!=Some(zone){return None;}
        let at=Local.timestamp_opt(target,0).single()?;
        if iana_time_zone::get_timezone().ok().as_ref()!=Some(zone){return None;}
        Some(format!("{} ({zone})",at.format("%Y-%m-%d %H:%M:%S %:z")))
    })
}

#[tauri::command]
pub fn get_pause_templates(language: String) -> Templates { templates(&language) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absolute_target_is_reset_plus_120_not_send_time_and_replaces_every_variable() {
        for now in [1000, 1040, 1099] {
            assert_eq!(render_with("{resume_at} / {resume_at}",Some(1100),now,"Pause",|at|Some(at.to_string())),"1220 / 1220");
        }
        assert_eq!(render_with("fixed",None,1000,"Pause",|_|panic!("must not format")),"fixed");
    }
    #[test]
    fn invalid_times_or_unknown_zone_fall_back_without_residual_placeholders() {
        for reset in [None,Some(0),Some(1000),Some(i64::MAX)] {
            assert_eq!(render_with("at {resume_at}",reset,1000,"Pause",|_|Some("bad".into())),"Pause");
        }
        assert_eq!(render_with("{resume_at}",Some(1100),1000,"Pause",|_|None),"Pause");
    }
    #[test]
    fn unicode_message_limits_are_in_utf16_units() {
        assert!(valid_message(&"😀".repeat(1000)));
        assert!(!valid_message(&"😀".repeat(1001)));
        assert!(!valid_message(" \n"));
    }

    #[test]
    fn all_localized_presets_start_with_summary_then_schedule_and_stop() {
        for (locale, summarize, stop) in [
            ("en-US", "Briefly summarize", "stop immediately and end the current turn"),
            ("zh-CN", "简要总结", "立即停止工作并结束本轮"),
            ("zh-Hant", "簡要總結", "立即停止工作並結束本輪"),
            ("ru-RU", "Кратко подведи итог", "немедленно остановись и заверши текущий ход"),
        ] {
            let template = templates(locale).continuation;
            assert!(valid_message(&template), "{locale} exceeds the editor's limit");
            assert_eq!(template.matches("{resume_at}").count(), 1, "{locale}");
            let mut remaining = template.strip_prefix(summarize)
                .unwrap_or_else(|| panic!("{locale}: start with the summary, without a preamble"));
            let steps = ["automation_update", "{resume_at}", "Goal", stop, "automation_id"];
            for step in steps {
                remaining = remaining.split_once(step).unwrap_or_else(|| panic!("{locale}: missing or out of order: {step}")).1;
            }
        }
    }
}

#[cfg(test)]
mod calendar_tests {
    use super::*;
    #[test]
    fn exact_seconds_and_calendar_rollover_are_preserved() {
        let reset=chrono::DateTime::parse_from_rfc3339("2026-12-31T23:59:20-05:00").unwrap().timestamp();
        let result=render_with("at {resume_at}",Some(reset),reset-61,"Pause",|target| {
            Some(chrono::FixedOffset::west_opt(18000).unwrap().timestamp_opt(target,0).single().unwrap().format("%Y-%m-%d %H:%M:%S %:z").to_string())
        });
        assert_eq!(result,"at 2027-01-01 00:01:20 -05:00");
        let invalid=TimeZoneContext{zone:None};assert_eq!(render_five_hour("{resume_at}",Some(reset),reset-61,"en-US",&invalid),"Pause");
    }
}

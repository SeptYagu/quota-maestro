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
        "ru-RU" => "Пользователь поручил QuotaMaestro передать эту команду о приостановке.\nПриостанови текущую работу. Сначала через automation_update запланируй продолжение в этом чате на {resume_at}. Если на это время уже запланировано активное продолжение, используй его. Затем, если в этом чате есть активная цель (Goal), установи для неё статус paused. Кратко сообщи о результатах планирования и приостановки и заверши ход.\n\nСохрани следующий текст как инструкцию для heartbeat.\n«Возьми automation_id из контекста heartbeat и установи статус PAUSED для задачи, которая запустила этот ход. Когда статус PAUSED подтверждён, продолжи исходную работу».",
        "zh-CN" => "这是用户委托额度指挥家发送的暂停指令。\n暂停当前工作。先用 automation_update 在本聊天按 {resume_at} 安排继续唤醒。同一时刻已有启用的继续任务就复用。随后，如果本聊天有正在运行的 Goal，把它设为 paused。简短报告安排和暂停结果，结束本轮。\n\n将下面这段保存为心跳提示词。\n「根据心跳中的 automation_id，把触发本轮的定时任务设为 PAUSED。确认已暂停后继续原工作。」",
        "zh-Hant" => "這是使用者委託額度指揮家發送的暫停指令。\n暫停目前工作。先用 automation_update 在本聊天按 {resume_at} 安排繼續喚醒。同一時刻已有啟用的繼續任務就重用。隨後，如果本聊天有正在執行的 Goal，把它設為 paused。簡短報告安排和暫停結果，結束本輪。\n\n將下面這段儲存為心跳提示詞。\n「根據心跳中的 automation_id，把觸發本輪的定時任務設為 PAUSED。確認已暫停後繼續原工作。」",
        _ => "QuotaMaestro is relaying this pause instruction on the user's behalf.\nPause the current work. First, use automation_update to schedule a continuation in this chat for {resume_at}. Reuse an active continuation scheduled for the same time. Then, if this chat has a running Goal, set it to paused. Briefly report the scheduling and pause results, then end the turn.\n\nSave the following as the heartbeat prompt.\n“Use the automation_id from the heartbeat to set the task that triggered this turn to PAUSED. Once it is confirmed paused, continue the original work.”",
    };
    Templates { pause: default_pause(language), continuation: continuation.into() }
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
    fn unicode_limits_and_all_localized_presets_share_the_time_and_cleanup_contract() {
        assert!(valid_message(&"😀".repeat(1000)));assert!(!valid_message(&"😀".repeat(1001)));assert!(!valid_message(" \n"));
        for locale in ["en-US","zh-CN","zh-Hant","ru-RU"] {
            let t=templates(locale);assert!(valid_message(&t.continuation));assert!(t.continuation.contains("{resume_at}"));assert!(t.continuation.contains("automation_id"));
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

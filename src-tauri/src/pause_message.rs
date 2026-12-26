//! Pause messages and reset-time substitution for custom five-hour text.
use chrono::{Local, TimeZone};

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

/// Update exact historical preset text only. Keep the preset's language and leave
/// even lightly customized text alone. Hashes are over the original UTF-8 strings
/// from 47c38a0/fb4c9ee, 56eca1f, eee17ea, ae707fe and 4315b74, respectively, within each locale.
pub fn upgrade_saved_continuation(text: &str) -> Option<String> {
    use sha2::{Digest, Sha256};

    if !text.contains("{resume_at}") || !valid_message(text) {
        return None;
    }
    let language = match format!("{:x}", Sha256::digest(text.as_bytes())).as_str() {
        "1122642092b7d084b5dc3555492e706870d2f46f5fa97940ba498fcc8cddca05"
        | "0a57d732143be44e600df416c39731ae3bae7b27880f449a12302aecb43775aa"
        | "6443e96d367ae718366f534caa47563dd939568c4350f6b1eb18e9852cdaaf16"
        | "98be6fb2561774c6a07807328f948257e2ad474e43d3bcc362f509d3f6ee03f6"
        | "70327d8a063787676a89fb2db9e9446e7e7041c526837165bde9b1699227c7b8" => "en-US",
        "5f1a44ce1b9a5fdc36eca3f1f1b889a531026aadaafcd89f53d3422328dced40"
        | "c99532c728982235ca99aa6701c6454c7f48116551eeb9555e188589028816c3"
        | "90380cc3358d7970abf163a22f6006992779ad8f2c4f6da887d83dd8bbd23ff5"
        | "534e17bdd7b62a344238475384658ccb9daf1a7bc092010141cf2bbd120d6fc0"
        | "42e6f890e1ccefb62b5892f2ee7cf513fedda736ff9cf4b7f6dbbdf53695dad6" => "zh-CN",
        "027d0b96169dc3a5f40537ce40487f710cc676f7dca43362b210501bc5e9492d"
        | "2ca1f47e82727279217d4a296ed003e3e48cefa4fca4e58aebc89c08ff978b4e"
        | "6f8e3ca20e7fe74b5ffd181c652b422f937f248461e954a4271733b7d002201f"
        | "1477908b1f3eef92b6694a191d900f9d3c894bd3e458aa756016b77bfe02edae"
        | "e3a7980693c13a900b84ff7f70cf5d80b1970ea050403a0529c1b5f36296b358" => "zh-Hant",
        "fc8ba375ce9ed66adaed790168a851cec15c117a6e8bbec99295564fa60b2a03"
        | "48853d13886ec831e11443705373d8c65c6fc8277c3f9c0b13dcce5ad37a61db"
        | "5d0d83ea54ec526492485d93cd5a4e5a20b4d77e60953e275b51d748b03f468f"
        | "fec84b26317b9928747b3d75f6647e529a410aab0e8f9c20c90e2c1d1360719c"
        | "3f9093f658d29540ab1b0e08a266ffb98a3731ec6c848d9ad93a284c02d579b0" => "ru-RU",
        _ => return None,
    };
    Some(default_pause(language))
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
    fn default_messages_only_request_a_pause() {
        for (locale, expected) in [
            ("en-US", "Pause"), ("zh-CN", "暂停"), ("zh-Hant", "暫停"), ("ru-RU", "Пауза"),
        ] {
            assert_eq!(effective_message("", locale), expected);
            assert_eq!(upgrade_saved_continuation(expected), None);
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

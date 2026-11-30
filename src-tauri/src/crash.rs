//! Crash assistant: matches the failed run's log against rules from the server
//! (api/launcher/crash_rules.json) and turns known problems into plain Thai advice.
use regex::Regex;
use serde_json::Value;

/// rules: [{ "match": "<regex>", "hint": "<text, $1.. = capture groups>" }]
/// Every match of every rule gives a line (several missing mods = several lines), duplicates dropped.
pub fn hints(rules: &Value, text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in rules.as_array().into_iter().flatten() {
        let (Some(pat), Some(hint)) = (r["match"].as_str(), r["hint"].as_str()) else { continue };
        let Ok(re) = Regex::new(pat) else { continue }; // a broken rule on the server must not hide the others
        for caps in re.captures_iter(text) {
            let mut s = String::new();
            caps.expand(hint, &mut s);
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out.truncate(6); // keep the dialog readable
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_real_reports() {
        let rules: Value = serde_json::from_str(include_str!("../../server/crash_rules.json")).unwrap();
        // ERR-3FD524
        let log = "Failure message: Mod controlling requires searchables 1.0.1 or above\n\t\tCurrently, searchables is not installed\n";
        let h = hints(&rules, log);
        assert_eq!(h.len(), 1);
        assert!(h[0].contains("controlling") && h[0].contains("searchables"), "{h:?}");
        // ERR-030B1A
        assert_eq!(hints(&rules, "[error] ติดตั้ง NeoForge ไม่สำเร็จ (exit code: 0xc0000409)").len(), 1);
        // ERR-0FFBDF disk full, ERR-BED3F3 TLS drop, ERR-5E0402 installer timeout, ERR-7F2BAC heap crash, ERR-90EF96 / D92595 load race
        for (log, want) in [
            ("[error] โหลดไม่สำเร็จ: https://x/modules: There is not enough space on the disk. (os error 112)", "พื้นที่"),
            ("[error] โหลดไม่สำเร็จ: https://x/a.jar: error decoding response body: peer closed connection without sending TLS close_notify", "อินเทอร์เน็ต"),
            ("Failed to run processor: java.net.ConnectException:Connection timed out: connect", "อินเทอร์เน็ต"),
            ("[error] เกมปิดตัวเองผิดปกติ (exit code: 0xc0000374)", "shader"),
            ("Caused by: java.lang.NullPointerException: Cannot invoke \"net.neoforged.fml.ModList.isLoaded(String)\" because the return value of \"net.neoforged.fml.ModList.get()\" is null", "ชนกัน"),
            ("java.lang.RuntimeException: Key already registered creativecore", "ชนกัน"),
        ] {
            let h = hints(&rules, log);
            assert!(h.len() == 1 && h[0].contains(want), "{log} -> {h:?}");
        }
        // nothing known -> no advice
        assert!(hints(&rules, "all fine").is_empty());
        // a bad regex is skipped, not fatal
        assert!(hints(&serde_json::json!([{ "match": "(", "hint": "x" }]), "(").is_empty());
    }
}

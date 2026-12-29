use regex::Regex;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::LazyLock;

/// Reads the last `max_bytes` of a log. Wine output is not guaranteed to be valid UTF-8.
pub fn read_log_tail(path: &Path, max_bytes: u64) -> io::Result<String> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(max_bytes)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Removes login data, link parameters, account and game numbers, e-mails and home folder names, so logs can be shared publicly.
pub fn redact(text: &str) -> String {
    static RULES: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
        [
            (r#"\b(roblox-studio(?:-auth)?):[^\s"'<>]+"#, "$1:[removed]"),
            (r#"(https?://[^\s"'<>?]+)\?[^\s"'<>]+"#, "$1?[removed]"),
            (r#"_\|WARNING:-DO-NOT-SHARE[^\s"';]*"#, "[removed]"),
            (r"(?i)\b(bearer)\s+[^\s]+", "$1 [removed]"),
            (
                r#"(?i)\b((?:\w+_)?token|ticket|cookie|api_?key|roblosecurity|user_?(?:id|name))("?\s*[=:]\s*"?)[^\s"',;&]+"#,
                "$1$2[removed]",
            ),
            (r#"(?i)([/\\]{1,2}(?:home|users)[/\\]{1,2})[^/\\\s"']+"#, "${1}user"),
            (r"(://)[^\s/@]+@", "$1[removed]@"),
            (r"[\w.+-]+@[\w-]+\.[\w.-]+", "[email]"),
            (
                r#"(?i)\b(\w*(?:user|place|universe|session|creator|browser|game)\w*id\w*)("?\s*[=:]\s*"?)[0-9a-f][0-9a-f-]{4,}"#,
                "$1$2[removed]",
            ),
            (
                r"(?i)\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b",
                "[removed]",
            ),
            (r#"(?i)\b(ip)("?\s*[=:]\s*"?)[0-9a-f.:]{7,}"#, "$1$2[removed]"),
        ]
        .map(|(pattern, with)| (Regex::new(pattern).expect("valid pattern"), with))
        .into()
    });
    RULES.iter().fold(text.to_string(), |text, (rule, with)| {
        rule.replace_all(&text, *with).into_owned()
    })
}

/// Removes the given user and computer names wherever they appear as a whole word.
pub fn redact_names(text: &str, names: &[String]) -> String {
    let names = names.iter().map(|name| name.trim());
    let names: Vec<_> = names
        .filter(|name| name.len() >= 3)
        .map(regex::escape)
        .collect();
    if names.is_empty() {
        return text.to_string();
    }
    let rule = Regex::new(&format!(r"(?i)\b(?:{})\b", names.join("|"))).expect("escaped names");
    rule.replace_all(text, "user").into_owned()
}

/// Leaves out what the user's own game printed: it belongs to the game and rarely explains a problem.
pub fn without_game_output(studio_log: &str) -> String {
    static ENTRY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\d{4}-\d\d-\d\dT").expect("valid pattern"));
    let mut dropping = false;
    let mut kept = String::with_capacity(studio_log.len());
    for line in studio_log.lines() {
        // A message can continue on lines without a date.
        if ENTRY.is_match(line) {
            dropping = line.contains("[FLog::Output]");
        }
        if !dropping {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_removes_account_game_and_network_numbers() {
        let log = concat!(
            "placeid: 77712345 universeid_fromcontext: 77754321 PlaceSessionId: 777aaaa-bbbb\n",
            "devUserId=77799999 ip: 77.7.77.7 and ip: 2001:777::1\n",
            "[FLog::UserLoginTracker] Logged in User GUID is 777BFD5A-93AC-4C86-90A7-A5DB0BB474F6\n",
            "proxy http://joao:777secret@10.0.0.1/x\n",
        );
        let out = redact(log);
        assert!(
            !out.contains("777") && !out.contains("77.7") && !out.contains("joao"),
            "{out}"
        );
    }

    #[test]
    fn redact_names_only_touches_whole_words() {
        let names = ["ana".to_string(), "x".to_string()];
        assert_eq!(
            redact_names("ana@pc, banana x /ANA/", &names),
            "user@pc, banana x /user/"
        );
        assert_eq!(redact_names("same", &[]), "same");
    }

    #[test]
    fn game_output_is_left_out_with_its_continuation_lines() {
        let log = concat!(
            "2026-12-29T00:00:00Z,1 [FLog::Graphics] keep\n",
            "2026-12-29T00:00:01Z,1 [FLog::Output] secret\n",
            "still secret\n",
            "2026-12-29T00:00:02Z,1 [FLog::Error] keep too\n",
        );
        let out = without_game_output(log);
        assert!(!out.contains("secret") && out.lines().count() == 2, "{out}");
    }

    #[test]
    fn redact_removes_secrets_and_identity() {
        let log = concat!(
            "Exec roblox-studio-auth:/?code=SECRET1&state=SECRET2\n",
            "Exec roblox-studio:1+task:EditPlace+gameinfo:SECRET3+userid:55512345\n",
            "GET https://apis.roblox.com/oauth/v1/authorize?client_id=1&nonce=SECRET4 200\n",
            "Cookie: .ROBLOSECURITY=_|WARNING:-DO-NOT-SHARE-THIS.|_SECRET5; path=/\n",
            "{\"access_token\": \"SECRET6\", \"userId\": 55512345}\n",
            "Authorization: Bearer SECRET7.abc\n",
            "open /home/maria/.config and Z:\\\\home\\\\maria\\\\x and C:\\users\\maria\\AppData\n",
            "signed in as maria@example.com\n",
        );
        let out = redact(log);
        for leaked in ["SECRET", "maria", "55512345", "example.com"] {
            assert!(!out.contains(leaked), "{leaked} leaked in:\n{out}");
        }
        assert!(
            out.contains("https://apis.roblox.com/oauth/v1/authorize"),
            "{out}"
        );
        assert!(out.contains("/.config"), "{out}");
    }

    #[test]
    fn redact_keeps_what_helps_to_debug() {
        let log = concat!(
            "0024:err:seh:NtRaiseException Unhandled exception code c0000005 flags 0 addr 0x1400\n",
            "wine: Unhandled page fault, error code=0xc0000005\n",
            "info: DXVK: v3.2 device NVIDIA GeForce RTX 3050\n",
            "[FLog::StudioKeyEvents] login finished, token refresh ok\n",
            "linblox-studio: started version-f5b76192db064e09\n",
        );
        assert_eq!(redact(log), log);
    }

    #[test]
    fn log_tail_survives_invalid_and_split_characters() {
        let path = std::env::temp_dir().join(format!("linblox-tail-{}", std::process::id()));
        std::fs::write(
            &path,
            [b"start \xff ".as_slice(), "é".repeat(10).as_bytes()].concat(),
        )
        .unwrap();
        let tail = read_log_tail(&path, 5);
        let whole = read_log_tail(&path, 10_000);
        std::fs::remove_file(&path).unwrap();
        assert!(tail.unwrap().ends_with("éé"));
        assert!(whole.unwrap().starts_with("start "));
    }
}

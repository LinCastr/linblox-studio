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

/// Removes login data, link parameters, e-mails and the user's name, so logs can be shared publicly.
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
            (r"[\w.+-]+@[\w-]+\.[\w.-]+", "[email]"),
        ]
        .map(|(pattern, with)| (Regex::new(pattern).expect("valid pattern"), with))
        .into()
    });
    RULES.iter().fold(text.to_string(), |text, (rule, with)| {
        rule.replace_all(&text, *with).into_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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

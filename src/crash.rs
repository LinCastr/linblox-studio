//! Tells a crash of Studio from a normal exit, keeps its log and decides whether to open it again.

use std::fs;
use std::io;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::time::Duration;

/// The log of the last crash. `studio-latest.log` is replaced every time Studio opens.
pub const CRASH_LOG: &str = "studio-crash.log";
/// Slow computers need this long to show Studio's main window.
const OPENING: Duration = Duration::from_secs(30);
/// What Wine and the X library print when a program dies from a fault.
const FAILURES: [&str; 4] = [
    "Exception 0x",
    "Unhandled exception",
    "Unhandled page fault",
    "X Error of failed request",
];

/// The exit status is not enough: Wine ends a crashed Studio the same way as a user who kills it.
pub fn crashed(status: ExitStatus, wine_log: &str) -> bool {
    let asked_to_stop = matches!(
        status.signal(),
        Some(libc::SIGHUP | libc::SIGINT | libc::SIGTERM)
    );
    !status.success() && !asked_to_stop && FAILURES.iter().any(|text| wine_log.contains(text))
}

/// Only once, so a Studio that can't open never loops, and never after the user started working.
pub fn should_reopen(open_for: Duration, already_reopened: bool) -> bool {
    open_for <= OPENING && !already_reopened
}

pub fn keep_log(logs_dir: &Path) -> io::Result<PathBuf> {
    let kept = logs_dir.join(CRASH_LOG);
    fs::rename(logs_dir.join("studio-latest.log"), &kept)?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRIVER_FAULT: &str =
        "01d4:err:vulkan:vkQueueSubmit2 Exception 0xc0000005 in Unix call.\n";
    const X_ERROR: &str = "X Error of failed request:  BadWindow (invalid Window parameter)\n";

    #[test]
    fn a_crash_needs_a_bad_exit_and_a_failure_in_the_log() {
        let killed = ExitStatus::from_raw(9);
        let failed = ExitStatus::from_raw(1 << 8);
        assert!(crashed(killed, DRIVER_FAULT));
        assert!(crashed(failed, X_ERROR));
        assert!(crashed(failed, "wine: Unhandled page fault on read access"));

        assert!(
            !crashed(ExitStatus::from_raw(0), DRIVER_FAULT),
            "closed normally"
        );
        assert!(!crashed(killed, "all fine\n"), "the user killed it");
        for signal in [1, 2, 15] {
            let stopped = ExitStatus::from_raw(signal);
            assert!(!crashed(stopped, DRIVER_FAULT), "asked to stop: {signal}");
        }
        let logout = "X connection to :0 broken (explicit kill or server shutdown).\n";
        assert!(!crashed(failed, logout), "the desktop session ended");
    }

    #[test]
    fn studio_is_reopened_once_and_only_while_opening() {
        assert!(should_reopen(Duration::from_secs(7), false));
        assert!(!should_reopen(Duration::from_secs(7), true));
        assert!(!should_reopen(Duration::from_secs(31), false));
    }

    #[test]
    fn the_crash_log_survives_the_next_launch() {
        let dir = std::env::temp_dir().join(format!("linblox-crash-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(CRASH_LOG), "older crash").unwrap();
        fs::write(dir.join("studio-latest.log"), DRIVER_FAULT).unwrap();
        let kept = keep_log(&dir).unwrap();
        fs::write(dir.join("studio-latest.log"), "next launch").unwrap();
        let text = fs::read_to_string(kept).unwrap();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(text, DRIVER_FAULT);
    }
}

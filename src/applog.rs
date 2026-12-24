//! Plain-text activity log.
//!
//! Every task start, report and result is appended to
//! `%LOCALAPPDATA%\WinFixy\logs\winfixy.log` (falls back to the temp folder).
//! The log never leaves the PC; it exists so users can see exactly what
//! WinFixy did. It is rotated to `winfixy.log.old` once it passes ~1 MB.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

pub fn log_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("WinFixy")
        .join("logs")
}

pub fn log_file() -> PathBuf {
    log_dir().join("winfixy.log")
}

/// `YYYY-MM-DD HH:MM:SS UTC` for a unix timestamp (no external crates).
fn format_timestamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(mo <= 2);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02} UTC", y, mo, d, h, m, s)
}

fn now_string() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_timestamp(secs)
}

/// Creates the log folder, rotates an oversized log and writes a start marker.
pub fn init() {
    let _ = fs::create_dir_all(log_dir());
    let file = log_file();
    if fs::metadata(&file).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = fs::rename(&file, file.with_extension("log.old"));
    }
    log(&format!(
        "===== WinFixy {} started =====",
        env!("CARGO_PKG_VERSION")
    ));
}

/// Appends a (possibly multi-line) entry. Failures are ignored on purpose:
/// logging must never break a fix.
pub fn log(msg: &str) {
    let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file())
    else {
        return;
    };
    let ts = now_string();
    for (i, line) in msg.lines().enumerate() {
        let indent = if i == 0 { "" } else { "    " };
        let _ = writeln!(f, "{} {}{}", ts, indent, line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_format_correctly() {
        assert_eq!(format_timestamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_timestamp(1_700_000_000), "2023-11-14 22:13:20 UTC");
        // Leap day.
        assert_eq!(format_timestamp(1_709_164_800), "2024-02-29 00:00:00 UTC");
    }
}

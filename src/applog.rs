//! Application log persistence.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const APP_DIR_NAME: &str = "winfixy";

static LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn log_dir() -> PathBuf {
    std::env::var("APPDATA")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(APP_DIR_NAME)
        .join("logs")
}

pub fn init() {
    let dir = log_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = append_line(&format!("SESSION {}", timestamp()));
}

pub fn log(message: &str) {
    let line = format!("[{}] {}", timestamp(), message);
    let _ = append_line(&line);
}

fn append_line(line: &str) -> std::io::Result<()> {
    let _guard = LOG_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    fs::create_dir_all(log_dir())?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_dir().join("winfixy.log"))?;
    writeln!(file, "{line}")?;
    Ok(())
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_dir_is_under_app_directory() {
        assert_eq!(
            log_dir().file_name().and_then(|name| name.to_str()),
            Some("logs")
        );
        assert_eq!(
            log_dir()
                .parent()
                .and_then(|name| name.file_name())
                .and_then(|name| name.to_str()),
            Some(APP_DIR_NAME)
        );
    }

    #[test]
    fn log_appends_a_message() {
        let marker = format!("test marker {}", timestamp());
        log(&marker);
        let contents = fs::read_to_string(log_dir().join("winfixy.log")).unwrap();
        assert!(contents.contains(&marker));
    }
}

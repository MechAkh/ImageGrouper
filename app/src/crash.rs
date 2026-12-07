//! The panic hook: the release exe has no console, so every panic is
//! appended to `crash.log` as well.
//!
//! Decoder panics that are caught per file also pass through the hook, so
//! a line here is not always a crash. The log stops growing at
//! [`MAX_LOG_BYTES`].

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// The log is not appended to beyond this size.
pub const MAX_LOG_BYTES: u64 = 1024 * 1024;

/// One log entry (pure, for the test).
pub fn entry(secs: u64, thread: &str, message: &str, location: &str) -> String {
    format!("[{secs}] panic in thread '{thread}' at {location}: {message}\r\n")
}

/// Installs the hook. The default hook still runs after it (stderr in a
/// debug build).
pub fn install(log: PathBuf) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "(no message)".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown".into());
        let thread = std::thread::current();
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = entry(
            secs,
            thread.name().unwrap_or("unnamed"),
            &message,
            &location,
        );
        let small = std::fs::metadata(&log).map_or(true, |m| m.len() < MAX_LOG_BYTES);
        if small {
            if let Some(dir) = log.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log)
            {
                let _ = f.write_all(line.as_bytes());
            }
        }
        default(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_format() {
        assert_eq!(
            entry(5, "scan-1", "boom", "src/x.rs:3"),
            "[5] panic in thread 'scan-1' at src/x.rs:3: boom\r\n"
        );
    }
}

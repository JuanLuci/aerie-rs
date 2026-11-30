//! Crash reports: a panic hook that writes `crash-reports/crash-<time>.txt` with the error, the
//! stack, the phase of the run, the system details and the last lines of the log. Every report is
//! scrubbed before it reaches the disk, and it stays a local file: nothing is sent anywhere.
//!
//! Adapted from the MIT snapshot (`crates/horizon-client-render/src/crash.rs`): the panic hook
//! shape, the message and payload helpers, the backtrace-to-lines reader (`stack_lines`,
//! `short_path`) and the report's system details. Left out: the layout of another game's crash
//! report (comment line, "Description" and "Head" sections, the witty comments), the integrated
//! server and worker-thread cases, and the watchdog and memory-limit reports. The layout here is
//! Aerie's own.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

/// A run that panics in a loop must not fill the phone.
const MAX_REPORTS_PER_RUN: u32 = 5;
const KEEP_REPORTS: usize = 10;

static WRITTEN: AtomicU32 = AtomicU32::new(0);
static NOTES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Adds a line to the "Notes" of every report from now on (the graphics adapter, for one).
#[allow(dead_code)]
pub fn note(key: &str, value: &str) {
    let mut notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    notes.retain(|(k, _)| k != key);
    notes.push((key.to_owned(), value.to_owned()));
}

fn payload_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "Box<dyn Any>".into())
}

fn panic_message(info: &std::panic::PanicHookInfo) -> String {
    let text = payload_text(info.payload());
    match info.location() {
        Some(at) => format!("panicked at {at}:\n{text}"),
        None => format!("panicked:\n{text}"),
    }
}

/// A `std::backtrace` as one line a frame, `function (file:line:col)`. Captured in a panic hook
/// (`from_panic`), it starts at the frame that panicked: the hook's and the panic machinery's
/// frames go. Paths inside the workspace lose the build machine's prefix.
pub fn stack_lines(backtrace: &str, from_panic: bool) -> String {
    // The workspace as it was on the machine that built this binary (it need not exist here).
    let manifest = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
    let root = manifest
        .strip_suffix("crates/aerie-client")
        .unwrap_or(&manifest);
    let mut frames: Vec<(String, Option<String>)> = Vec::new();
    for line in backtrace.lines() {
        let line = line.trim();
        if let Some(at) = line.strip_prefix("at ") {
            if let Some(frame) = frames.last_mut() {
                frame.1 = Some(short_path(&at.replace('\\', "/"), root).to_owned());
            }
        } else if let Some((n, name)) = line.split_once(": ")
            && n.chars().all(|c| c.is_ascii_digit())
        {
            frames.push((name.to_owned(), None));
        }
    }
    let machinery = |name: &str| {
        [
            "std::panicking::",
            "core::panicking::",
            "std::sys::backtrace::",
            "__rustc::",
        ]
        .iter()
        .any(|p| name.starts_with(p))
            || name.contains("rust_begin_unwind")
    };
    // The hook's frames, then the panic machinery's, then the code that panicked.
    let top = frames.iter().take(30).position(|(name, _)| machinery(name));
    let first = match top.filter(|_| from_panic) {
        Some(start) => {
            start
                + frames[start..]
                    .iter()
                    .take_while(|(name, _)| machinery(name))
                    .count()
        }
        None => 0,
    };
    // Some platforms keep std's own capture frames (`<std::backtrace::Backtrace>::create`).
    let first = first
        + frames[first..]
            .iter()
            .take_while(|(name, _)| name.trim_start_matches('<').starts_with("std::backtrace"))
            .count();
    frames[first..]
        .iter()
        .map(|(name, at)| match at {
            Some(at) => format!("{name} ({at})\n"),
            None => format!("{name}\n"),
        })
        .collect()
}

/// A source path without the build machine's folders: relative to the workspace, or from the
/// crate's folder for dependencies (`winit-0.30.13/src/event_loop.rs:642:56`).
fn short_path<'a>(path: &'a str, root: &str) -> &'a str {
    if let Some(rest) = path.strip_prefix(root) {
        return rest;
    }
    if let Some(i) = path.find("/registry/src/") {
        let rest = &path[i + "/registry/src/".len()..];
        if let Some((_index, krate)) = rest.split_once('/') {
            return krate;
        }
    }
    path
}

/// The text of a report (not yet scrubbed).
pub struct Report {
    pub secs: u64,
    pub description: String,
    pub error: String,
    pub stack: String,
    pub thread: String,
    pub phase: String,
    pub log: Vec<String>,
}

impl Report {
    pub fn text(&self) -> String {
        let mut out = String::from("---- Aerie crash report ----\n");
        out += &format!("Time: {}\n", super::stamp::readable(self.secs));
        out += &format!("Description: {}\n", self.description);
        out += &format!("Thread: {}\n", self.thread);
        out += &format!("Last phase: {}\n\n", self.phase);
        out += &format!("-- Error --\n{}\n\n", self.error.trim_end());
        out += &format!("-- Stack --\n{}\n", self.stack);
        out += "-- System --\n";
        for (k, v) in super::stats::details() {
            out += &format!("{k}: {v}\n");
        }
        let notes = NOTES.lock().unwrap_or_else(|e| e.into_inner());
        if !notes.is_empty() {
            out += "\n-- Notes --\n";
            for (k, v) in notes.iter() {
                out += &format!("{k}: {v}\n");
            }
        }
        out += "\n-- Recent log --\n";
        for l in &self.log {
            out += l;
            out.push('\n');
        }
        out
    }

    /// Writes the report, scrubbed, into `dir/crash-reports`; its path. Old reports go.
    pub fn save(&self, dir: &Path) -> std::io::Result<PathBuf> {
        let folder = dir.join("crash-reports");
        std::fs::create_dir_all(&folder)?;
        let base = format!("crash-{}", super::stamp::file_stamp(self.secs));
        let mut path = folder.join(format!("{base}.txt"));
        let mut n = 1;
        while path.exists() {
            path = folder.join(format!("{base}-{n}.txt"));
            n += 1;
        }
        std::fs::write(&path, super::scrub::scrub(&self.text()))?;
        prune(&folder);
        Ok(path)
    }
}

/// Only the newest `KEEP_REPORTS` reports stay (names sort by time).
fn prune(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut names: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("crash-"))
        .map(|e| e.path())
        .collect();
    names.sort_by_key(|p| p.file_stem().map(|s| s.to_owned()));
    let excess = names.len().saturating_sub(KEEP_REPORTS);
    for old in names.into_iter().take(excess) {
        let _ = std::fs::remove_file(old);
    }
}

/// The newest report in `dir/crash-reports`.
#[allow(dead_code)]
pub fn newest(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir.join("crash-reports"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("crash-") && n.ends_with(".txt"))
        })
        .max_by_key(|p| p.file_stem().map(|s| s.to_owned()))
}

/// A report for an error that is not a panic (the loop gave an error back, say).
pub fn report_error(dir: &Path, description: &str, error: &str) -> Option<PathBuf> {
    let report = Report {
        secs: super::stamp::unix_secs(),
        description: description.to_owned(),
        error: error.to_owned(),
        stack: String::new(),
        thread: std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_owned(),
        phase: super::phase(),
        log: super::logfile::recent_lines(),
    };
    super::logfile::flush();
    report.save(dir).ok()
}

thread_local! {
    /// A panic while the hook runs must not run the hook again.
    static IN_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Reports every panic, on any thread: the error goes to the log, a report to the disk, and the
/// default hook still prints it. The first `MAX_REPORTS_PER_RUN` panics of a run get a report.
pub fn install(dir: PathBuf) {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        if IN_HOOK.with(|f| f.replace(true)) {
            return;
        }
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_owned();
        let message = panic_message(info);
        log::error!("thread {thread} {message}");
        if WRITTEN.fetch_add(1, Ordering::Relaxed) < MAX_REPORTS_PER_RUN {
            super::logfile::flush();
            let report = Report {
                secs: super::stamp::unix_secs(),
                description: "Unexpected error (panic)".into(),
                error: message,
                stack: stack_lines(
                    &std::backtrace::Backtrace::force_capture().to_string(),
                    true,
                ),
                thread,
                phase: super::phase(),
                log: super::logfile::recent_lines(),
            };
            match report.save(&dir) {
                Ok(path) => {
                    super::session_crashed(&dir, &path);
                    eprintln!("Aerie: crash report saved to {}", path.display());
                }
                Err(e) => eprintln!("Aerie: could not save a crash report: {e}"),
            }
        }
        IN_HOOK.with(|f| f.set(false));
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_written_scrubbed_and_listed() {
        let dir = std::env::temp_dir().join(format!("aerie-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        super::super::scrub::hide("hunter2-secret-value");
        let report = Report {
            secs: 1_795_998_181,
            description: "test".into(),
            error:
                "panicked at src/x.rs:1:1:\nbad hunter2-secret-value, see https://a.example/x?sig=9"
                    .into(),
            stack: "main (src/main.rs:3:1)\n".into(),
            thread: "main".into(),
            phase: "window".into(),
            log: vec!["12:00:00 INFO  [main] aerie_client: hello".into()],
        };
        let path = report.save(&dir).unwrap();
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            "crash-2026-11-30_00.23.01.txt"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("---- Aerie crash report ----"));
        assert!(text.contains("Time: 2026-11-30 00:23:01 UTC"));
        assert!(text.contains("Last phase: window"));
        assert!(text.contains("bad <secret>, see <link>"));
        assert!(!text.contains("hunter2"));
        assert!(text.contains("-- System --"));
        assert!(text.contains("Aerie client: "));
        assert!(text.contains("aerie_client: hello"));
        // A second one in the same second does not overwrite the first.
        let second = report.save(&dir).unwrap();
        assert_ne!(second, path);
        assert_eq!(newest(&dir), Some(second));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_newest_reports_stay() {
        let dir = std::env::temp_dir().join(format!("aerie-crash-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for i in 0..(KEEP_REPORTS as u64 + 4) {
            let r = Report {
                secs: 1_000_000_000 + i * 10,
                description: String::new(),
                error: String::new(),
                stack: String::new(),
                thread: String::new(),
                phase: String::new(),
                log: vec![],
            };
            r.save(&dir).unwrap();
        }
        let n = std::fs::read_dir(dir.join("crash-reports"))
            .unwrap()
            .count();
        assert_eq!(n, KEEP_REPORTS);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_stack_starts_where_the_panic_did() {
        let bt = "   0: std::backtrace::Backtrace::force_capture\n   1: hook\n   2: std::panicking::rust_panic_with_hook\n             at /rustc/abc/library/std/src/panicking.rs:1:1\n   3: core::panicking::panic_fmt\n   4: aerie_client::app::run\n             at /build/ws/crates/aerie-client/src/app.rs:10:5\n";
        let out = stack_lines(bt, true);
        assert_eq!(
            out,
            "aerie_client::app::run (/build/ws/crates/aerie-client/src/app.rs:10:5)\n"
        );
    }
}

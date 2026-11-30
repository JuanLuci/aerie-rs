//! Diagnostics: what is left on the disk to find out why a run went wrong.
//!
//! Everything lives in `diagnostics/` inside the app's data folder (on Android the app's private
//! storage, which only the app and a debugger can read; on a desktop the data folder):
//!
//! - `logs/aerie.log` and older runs `aerie.1.log` to `aerie.3.log`, rotated also by size;
//! - `crash-reports/crash-<time>.txt`, one per panic, the newest 10 kept;
//! - `session.txt`: the current run (phase, whether it ended cleanly, the report it wrote);
//! - `history.txt`: one line for each earlier run, how it ended (clean, crash report, or cut off
//!   with no word: the system or the user stopped it);
//! - `android-exits.txt`, `exit-<time>-*.txt`: what Android recorded about the earlier runs,
//!   including the summary of native crash tombstones (Android 11 and later).
//!
//! Every line that reaches these files is scrubbed first (`scrub`): tokens, the account file's
//! contents, links, addresses, the user's name. Nothing is ever sent anywhere; a person reads and
//! shares the files by hand.
//!
//! The pieces are adapted from the MIT snapshot of another project; `THIRD_PARTY_NOTICES.md`
//! lists which file comes from which.

pub mod crash;
pub mod exits;
pub mod logfile;
pub mod scrub;
pub mod stamp;
pub mod stats;
pub mod tombstone;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// History lines kept.
const HISTORY: usize = 30;

struct Session {
    dir: PathBuf,
    start: u64,
    phase: String,
    clean: bool,
    crash: Option<String>,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

impl Session {
    fn text(&self) -> String {
        format!(
            "pid={}\nstart={}\nphase={}\nclean={}\ncrash={}\n",
            std::process::id(),
            self.start,
            self.phase,
            u8::from(self.clean),
            self.crash.as_deref().unwrap_or("")
        )
    }

    fn save(&self) {
        let path = self.dir.join("session.txt");
        let partial = self.dir.join("session.partial");
        if std::fs::write(&partial, self.text()).is_ok() {
            let _ = std::fs::rename(partial, path);
        }
    }
}

/// What `session.txt` said about a run.
#[derive(Debug, PartialEq, Eq)]
struct Previous {
    start: u64,
    phase: String,
    clean: bool,
    crash: Option<String>,
}

fn parse_session(text: &str) -> Option<Previous> {
    let field = |k: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(k).and_then(|r| r.strip_prefix('=')))
    };
    Some(Previous {
        start: field("start")?.parse().ok()?,
        phase: field("phase")?.to_owned(),
        clean: field("clean")? == "1",
        crash: field("crash").filter(|c| !c.is_empty()).map(str::to_owned),
    })
}

/// How a run ended, in one line for the history.
fn outcome(p: &Previous) -> String {
    let when = stamp::readable(p.start);
    if let Some(report) = &p.crash {
        format!("{when}: crashed, report {report} (last phase: {})", p.phase)
    } else if p.clean {
        format!("{when}: ended normally")
    } else {
        let more = if cfg!(target_os = "android") {
            "; android-exits.txt says what the system recorded"
        } else {
            ""
        };
        format!(
            "{when}: ended with no word, last phase: {} (killed, stopped by the system, or died without a panic{more})",
            p.phase
        )
    }
}

/// Appends `line` to `history.txt`, keeping the last `HISTORY` lines.
fn append_history(dir: &Path, line: &str) {
    let path = dir.join("history.txt");
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect();
    lines.push(line.to_owned());
    let from = lines.len().saturating_sub(HISTORY);
    let mut text = lines[from..].join("\n");
    text.push('\n');
    let _ = std::fs::write(path, text);
}

/// The folder the diagnostics live in, under the app's data folder.
pub fn folder(root: &Path) -> PathBuf {
    root.join("diagnostics")
}

/// Starts it all: the log file (with `console` as the platform's own log), the record of the
/// previous run, the panic hook, the exit history on Android. `root` is the app's data folder.
/// Call it once, first thing.
pub fn start(root: &Path, console: Box<dyn log::Log>) {
    let dir = folder(root);
    let _ = std::fs::create_dir_all(&dir);
    hide_account(root);
    logfile::init(&dir.join("logs"), console);
    crash::install(dir.clone());
    // The previous run, as it left itself.
    let previous = std::fs::read_to_string(dir.join("session.txt"))
        .ok()
        .and_then(|t| parse_session(&t));
    if let Some(p) = &previous {
        let line = outcome(p);
        append_history(&dir, &line);
        if p.clean {
            log::info!("previous run: {line}");
        } else {
            log::warn!("previous run: {line}");
        }
    }
    let session = Session {
        dir: dir.clone(),
        start: stamp::unix_secs(),
        phase: "start".into(),
        clean: false,
        crash: None,
    };
    session.save();
    *SESSION.lock().unwrap_or_else(|e| e.into_inner()) = Some(session);
    log::info!(
        "Aerie client {} on {} ({}); diagnostics in {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        dir.display()
    );
    for (k, v) in stats::details() {
        log::info!("{k}: {v}");
    }
    #[cfg(target_os = "android")]
    exits::collect(dir);
    // To see a crash report written: a debug build panics on purpose when asked.
    if cfg!(debug_assertions) && std::env::var_os("AERIE_DIAG_PANIC").is_some() {
        panic!("forced panic (AERIE_DIAG_PANIC is set)");
    }
}

/// Records the step the run has reached (kept in `session.txt`, shown in the crash report and in
/// the history of a run that is cut off).
pub fn set_phase(phase: &str) {
    log::info!("phase: {phase}");
    if let Some(s) = SESSION.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        s.phase = phase.to_owned();
        s.save();
    }
}

/// The step the run has reached.
pub fn phase() -> String {
    SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or_else(|| "not started".into(), |s| s.phase.clone())
}

/// The run ended on its own terms: the next start says so.
pub fn finish() {
    if let Some(s) = SESSION.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        s.clean = s.crash.is_none();
        s.save();
    }
    log::info!("run ended");
    logfile::flush();
}

/// An error that ends the run without a panic gets a report too.
pub fn report_error(description: &str, error: &str) {
    let dir = SESSION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|s| s.dir.clone());
    if let Some(dir) = dir
        && let Some(path) = crash::report_error(&dir, description, error)
    {
        session_crashed(&dir, &path);
    }
}

/// The panic hook wrote `report`: the session remembers it.
fn session_crashed(_dir: &Path, report: &Path) {
    // The hook can run while this lock is held (a panic inside `set_phase`): do not wait for it.
    if let Ok(mut guard) = SESSION.try_lock()
        && let Some(s) = guard.as_mut()
    {
        s.crash = report.file_name().map(|n| n.to_string_lossy().into_owned());
        s.clean = false;
        s.save();
    }
}

/// Makes the scrubber know what the account file holds (call again after it is written).
pub fn hide_account(root: &Path) {
    if let Ok(text) = std::fs::read_to_string(crate::setup::account_file(root)) {
        scrub::hide_account_file(&text);
    }
}

/// Phone details from the system's properties (`getprop`, which any app may run).
#[cfg(target_os = "android")]
pub fn android_props() -> Vec<(String, String)> {
    [
        ("Device", "ro.product.model"),
        ("Maker", "ro.product.manufacturer"),
        ("Android", "ro.build.version.release"),
        ("SDK", "ro.build.version.sdk"),
        ("Build", "ro.build.display.id"),
        ("ABI", "ro.product.cpu.abi"),
        ("Chipset", "ro.board.platform"),
    ]
    .iter()
    .filter_map(|(label, key)| {
        let out = std::process::Command::new("getprop")
            .arg(key)
            .output()
            .ok()?;
        let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        (!v.is_empty()).then(|| ((*label).to_owned(), v))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_file_round_trips() {
        let s = Session {
            dir: PathBuf::new(),
            start: 1_795_998_181,
            phase: "window".into(),
            clean: false,
            crash: Some("crash-x.txt".into()),
        };
        let p = parse_session(&s.text()).unwrap();
        assert_eq!(
            p,
            Previous {
                start: 1_795_998_181,
                phase: "window".into(),
                clean: false,
                crash: Some("crash-x.txt".into())
            }
        );
        assert_eq!(parse_session("junk"), None);
    }

    #[test]
    fn outcomes_say_why_a_run_ended() {
        let mut p = Previous {
            start: 1_795_998_181,
            phase: "joined".into(),
            clean: true,
            crash: None,
        };
        assert_eq!(outcome(&p), "2026-11-30 00:23:01 UTC: ended normally");
        p.clean = false;
        assert!(outcome(&p).contains("ended with no word, last phase: joined"));
        p.crash = Some("crash-a.txt".into());
        assert_eq!(
            outcome(&p),
            "2026-11-30 00:23:01 UTC: crashed, report crash-a.txt (last phase: joined)"
        );
    }

    #[test]
    fn the_history_keeps_the_last_lines() {
        let dir = std::env::temp_dir().join(format!("aerie-hist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..(HISTORY + 5) {
            append_history(&dir, &format!("run {i}"));
        }
        let text = std::fs::read_to_string(dir.join("history.txt")).unwrap();
        assert_eq!(text.lines().count(), HISTORY);
        assert_eq!(text.lines().next(), Some("run 5"));
        assert_eq!(text.lines().last(), Some("run 34"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

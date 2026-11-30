//! The log file: every line the `log` facade gets, scrubbed, written by a thread of its own to
//! `logs/aerie.log` in the diagnostics folder, and still handed to the platform's console
//! (logcat on Android, stderr on a desktop).
//!
//! Adapted from the MIT snapshot (`crates/horizon-client-render/src/logging.rs`): the writer
//! thread with a flush handshake, the per-site flood limit, the kept recent lines for crash
//! reports and the console hook. Left out: the log4j line layout and dated `.gz` archives (they
//! follow another game's logging configuration). New here: size-based rotation into numbered
//! files, so a long session cannot fill the phone.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Lines of the log a crash report carries.
const RECENT: usize = 80;
/// Warnings and errors from one line of code: at most this many in a window.
const FLOOD_LINES: u32 = 100;
const FLOOD_WINDOW: Duration = Duration::from_secs(60);
/// A log file is rotated when it grows past this.
const ROTATE_AT: u64 = 1024 * 1024;
/// Files kept: `aerie.log` and `aerie.1.log` to `aerie.{KEEP-1}.log`.
const KEEP: u32 = 4;

pub fn file_name(index: u32) -> String {
    if index == 0 {
        "aerie.log".into()
    } else {
        format!("aerie.{index}.log")
    }
}

/// Renames `aerie.log` to `aerie.1.log`, that one to `aerie.2.log`, and so on; the oldest goes.
pub fn rotate(dir: &Path) {
    let _ = fs::remove_file(dir.join(file_name(KEEP - 1)));
    for i in (0..KEEP - 1).rev() {
        let from = dir.join(file_name(i));
        if from.exists() {
            let _ = fs::rename(from, dir.join(file_name(i + 1)));
        }
    }
}

enum Out {
    Write(Vec<u8>),
    Flush(mpsc::SyncSender<()>),
}

struct Writer {
    dir: PathBuf,
    file: Option<File>,
    size: u64,
}

impl Writer {
    fn open(dir: &Path) -> Option<File> {
        fs::create_dir_all(dir).ok()?;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(file_name(0)))
            .ok()
    }

    fn run(mut self, rx: mpsc::Receiver<Out>) {
        for msg in rx {
            match msg {
                Out::Write(bytes) => {
                    if self.size > ROTATE_AT {
                        self.file = None;
                        rotate(&self.dir);
                        self.file = Self::open(&self.dir);
                        self.size = 0;
                    }
                    if let Some(f) = &mut self.file {
                        if f.write_all(&bytes).is_ok() {
                            self.size += bytes.len() as u64;
                        }
                    }
                }
                Out::Flush(done) => {
                    if let Some(f) = &mut self.file {
                        let _ = f.flush();
                        let _ = f.sync_data();
                    }
                    let _ = done.send(());
                }
            }
        }
    }
}

/// What the flood limit does with one warning or error.
#[derive(Debug, PartialEq, Eq)]
enum Gate {
    /// Write it, after saying how many lines like it were left out in the window before.
    Write {
        left_out: u32,
    },
    /// Write it, then say the next ones from this line of code wait for the next window.
    Last,
    Skip,
}

#[derive(Default)]
struct Floods {
    sites: HashMap<(String, u32), Flood>,
}

struct Flood {
    since: Instant,
    written: u32,
    left_out: u32,
}

impl Floods {
    fn gate(&mut self, file: &str, line: u32, now: Instant) -> Gate {
        let flood = self.sites.entry((file.to_owned(), line)).or_insert(Flood {
            since: now,
            written: 0,
            left_out: 0,
        });
        let mut left_out = 0;
        if now.duration_since(flood.since) >= FLOOD_WINDOW {
            left_out = flood.left_out;
            *flood = Flood {
                since: now,
                written: 0,
                left_out: 0,
            };
        }
        flood.written += 1;
        match flood.written.cmp(&FLOOD_LINES) {
            std::cmp::Ordering::Less => Gate::Write { left_out },
            std::cmp::Ordering::Equal => Gate::Last,
            std::cmp::Ordering::Greater => {
                flood.left_out += 1;
                Gate::Skip
            }
        }
    }
}

struct Logger {
    out: mpsc::Sender<Out>,
    console: Box<dyn log::Log>,
    /// The last lines, kept here so a crash report has them at once.
    recent: Mutex<VecDeque<String>>,
    floods: Mutex<Floods>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// The part of a line after the time: `LEVEL thread [target] message`, scrubbed.
fn format_line(level: log::Level, thread: &str, target: &str, message: &str) -> String {
    let text = super::scrub::scrub(&format!("{level:<5} [{thread}] {target}: {message}"));
    format!("{} {text}", super::stamp::time_of_day())
}

impl Logger {
    fn push(&self, line: String) {
        {
            let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
            for l in line.lines() {
                if recent.len() == RECENT {
                    recent.pop_front();
                }
                recent.push_back(l.to_owned());
            }
        }
        let mut bytes = line.into_bytes();
        bytes.push(b'\n');
        let _ = self.out.send(Out::Write(bytes));
    }

    fn write(&self, level: log::Level, target: &str, message: &str) {
        let current = std::thread::current();
        let thread = current.name().unwrap_or("unnamed");
        self.push(format_line(level, thread, target, message));
    }
}

impl log::Log for Logger {
    fn enabled(&self, meta: &log::Metadata) -> bool {
        self.console.enabled(meta) || file_level(meta)
    }

    fn log(&self, record: &log::Record) {
        // The console decides for itself what it prints.
        if self.console.enabled(record.metadata()) {
            self.console.log(record);
        }
        if !file_level(record.metadata()) {
            return;
        }
        if record.level() <= log::Level::Warn {
            let gate = self.floods.lock().unwrap_or_else(|e| e.into_inner()).gate(
                record.file().unwrap_or(record.target()),
                record.line().unwrap_or(0),
                Instant::now(),
            );
            match gate {
                Gate::Skip => return,
                Gate::Write { left_out } if left_out > 0 => self.write(
                    record.level(),
                    "log",
                    &format!(
                        "{left_out} more lines like the next one were not logged in the last minute"
                    ),
                ),
                _ => {}
            }
            self.write(record.level(), record.target(), &record.args().to_string());
            if gate == Gate::Last {
                self.write(
                    record.level(),
                    "log",
                    &format!("{FLOOD_LINES} lines like this one in a minute: the next ones are counted, not logged"),
                );
            }
            return;
        }
        self.write(record.level(), record.target(), &record.args().to_string());
    }

    fn flush(&self) {
        self.console.flush();
        let (done, wait) = mpsc::sync_channel(1);
        if self.out.send(Out::Flush(done)).is_ok() {
            let _ = wait.recv_timeout(Duration::from_secs(1));
        }
    }
}

/// The file gets Info and above from the client's own crates, Warn and above from the rest
/// (the graphics driver's and the network library's chatter stays out).
fn file_level(meta: &log::Metadata) -> bool {
    if meta.target().starts_with("aerie") {
        meta.level() <= log::Level::Info
    } else {
        meta.level() <= log::Level::Warn
    }
}

/// Starts the log in `dir` (the previous run's file becomes `aerie.1.log`). Everything the
/// facade gets goes to `console` as well. The first call wins.
pub fn init(dir: &Path, console: Box<dyn log::Log>) {
    rotate(dir);
    let file = Writer::open(dir);
    let logger = LOGGER.get_or_init(|| {
        let (out, rx) = mpsc::channel();
        let writer = Writer {
            dir: dir.to_owned(),
            file,
            size: 0,
        };
        let _ = std::thread::Builder::new()
            .name("log-writer".into())
            .spawn(move || writer.run(rx));
        Logger {
            out,
            console,
            recent: Mutex::new(VecDeque::new()),
            floods: Mutex::new(Floods::default()),
        }
    });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

/// The last lines written, oldest first (for crash reports).
pub fn recent_lines() -> Vec<String> {
    LOGGER.get().map_or_else(Vec::new, |l| {
        l.recent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    })
}

/// Waits (a second at most) until every line logged before is in the file.
pub fn flush() {
    if let Some(l) = LOGGER.get() {
        log::Log::flush(l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_a_few_files_and_drops_the_oldest() {
        let dir = std::env::temp_dir().join(format!("aerie-log-rot-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for run in 0..6 {
            rotate(&dir);
            fs::write(dir.join(file_name(0)), format!("run {run}")).unwrap();
        }
        assert_eq!(fs::read_to_string(dir.join("aerie.log")).unwrap(), "run 5");
        assert_eq!(
            fs::read_to_string(dir.join("aerie.1.log")).unwrap(),
            "run 4"
        );
        assert_eq!(
            fs::read_to_string(dir.join("aerie.3.log")).unwrap(),
            "run 2"
        );
        assert!(!dir.join("aerie.4.log").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn floods_are_cut_and_counted() {
        let mut f = Floods::default();
        let t = Instant::now();
        for _ in 1..FLOOD_LINES {
            assert!(matches!(f.gate("a.rs", 1, t), Gate::Write { left_out: 0 }));
        }
        assert_eq!(f.gate("a.rs", 1, t), Gate::Last);
        assert_eq!(f.gate("a.rs", 1, t), Gate::Skip);
        assert_eq!(f.gate("b.rs", 1, t), Gate::Write { left_out: 0 });
        let later = t + FLOOD_WINDOW;
        assert_eq!(f.gate("a.rs", 1, later), Gate::Write { left_out: 1 });
    }
}

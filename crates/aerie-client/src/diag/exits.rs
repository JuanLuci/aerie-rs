//! Why the previous runs of the app ended, as Android recorded it (`ApplicationExitInfo`, Android
//! 11 and later), read through JNI on a thread of its own: no Java code in the app.
//!
//! Writes, in the diagnostics folder, `android-exits.txt` (one block per recorded exit: when,
//! the reason's name, the status, the memory the system last saw, the system's description) and,
//! for native crashes, `exit-<time>-tombstone.txt` (the summary of the tombstone the system
//! kept: signal, crashed thread, frames), and for ANRs `exit-<time>-anr.txt` (the trace, cut).
//! Everything is scrubbed.
//!
//! Adapted from the MIT snapshot (`crates/horizon-client/src/diagnostics/exit_reports.rs`): the
//! call sequence (`getHistoricalProcessExitReasons`, the per-row fields, the trace stream read)
//! and the reason names, rewritten for the `jni` 0.22 API and text output in place of JSON.

#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use std::path::{Path, PathBuf};

/// How many exits are asked for, and the most trace bytes kept for one.
const EXITS: i32 = 8;
const TRACE_BYTES: usize = 256 * 1024;
/// Tombstones are read in full to be summarized; the same bound the summary reader has.
const TOMBSTONE_BYTES: usize = 1024 * 1024;

/// `ApplicationExitInfo.REASON_*`.
pub fn reason_name(reason: i32) -> &'static str {
    match reason {
        1 => "exit by the app itself",
        2 => "killed by a signal",
        3 => "low memory",
        4 => "java crash",
        5 => "native crash",
        6 => "not responding (ANR)",
        7 => "failed to start",
        8 => "permission change",
        9 => "excessive resource use",
        10 => "user request (force stop)",
        11 => "user stopped",
        12 => "dependency died",
        13 => "other",
        14 => "frozen by the system",
        15 => "package state change",
        16 => "package updated",
        _ => "unknown",
    }
}

#[cfg(target_os = "android")]
pub fn collect(dir: PathBuf) {
    let spawn = std::thread::Builder::new()
        .name("exit-history".into())
        .spawn(move || {
            let text = match query(&dir) {
                Ok(text) => text,
                Err(e) => format!("The system's exit history could not be read: {e}\n"),
            };
            let _ = std::fs::write(dir.join("android-exits.txt"), super::scrub::scrub(&text));
        });
    if let Err(e) = spawn {
        log::warn!("could not start the exit history reader: {e}");
    }
}

#[cfg(target_os = "android")]
fn query(dir: &Path) -> Result<String, String> {
    use jni::objects::{JByteArray, JObject, JString, JValue};
    use jni::{jni_sig, jni_str};

    crate::platform::with_activity(|env, ctx| {
        let sdk = env
            .get_static_field(
                jni_str!("android/os/Build$VERSION"),
                jni_str!("SDK_INT"),
                jni_sig!("I"),
            )?
            .i()?;
        let mut out = format!("Android {sdk}; exit reasons the system keeps for this app.\n");
        out += "Reasons are the system's observations, not proof of a cause. Memory is in KiB.\n";
        if sdk < 30 {
            out += "The system keeps no exit history before Android 11.\n";
            return Ok(out);
        }
        let service = env.new_string("activity")?;
        let manager = env
            .call_method(
                ctx,
                jni_str!("getSystemService"),
                jni_sig!((name: java.lang.String) -> java.lang.Object),
                &[JValue::Object(&service)],
            )?
            .l()?;
        let none = JObject::null();
        let list = env
            .call_method(
                &manager,
                jni_str!("getHistoricalProcessExitReasons"),
                jni_sig!((package: java.lang.String, pid: int, max: int) -> java.util.List),
                &[JValue::Object(&none), JValue::Int(0), JValue::Int(EXITS)],
            )?
            .l()?;
        let count = env
            .call_method(&list, jni_str!("size"), jni_sig!(() -> int), &[])?
            .i()?
            .clamp(0, EXITS);
        for i in 0..count {
            let row = env.with_local_frame::<_, String, jni::errors::Error>(32, |env| {
                let item = env
                    .call_method(
                        &list,
                        jni_str!("get"),
                        jni_sig!((index: int) -> java.lang.Object),
                        &[JValue::Int(i)],
                    )?
                    .l()?;
                let time = env
                    .call_method(&item, jni_str!("getTimestamp"), jni_sig!(() -> long), &[])?
                    .j()?;
                let reason = env
                    .call_method(&item, jni_str!("getReason"), jni_sig!(() -> int), &[])?
                    .i()?;
                let status = env
                    .call_method(&item, jni_str!("getStatus"), jni_sig!(() -> int), &[])?
                    .i()?;
                let pss = env
                    .call_method(&item, jni_str!("getPss"), jni_sig!(() -> long), &[])?
                    .j()?;
                let rss = env
                    .call_method(&item, jni_str!("getRss"), jni_sig!(() -> long), &[])?
                    .j()?;
                let description = env
                    .call_method(
                        &item,
                        jni_str!("getDescription"),
                        jni_sig!(() -> java.lang.String),
                        &[],
                    )?
                    .l()?;
                let description = if description.is_null() {
                    String::new()
                } else {
                    let s = JString::cast_local(env, description)?;
                    s.try_to_string(env)?.chars().take(1024).collect()
                };
                let secs = (time / 1000).max(0) as u64;
                let mut text = format!(
                    "\n{}: {} (status {status}), pss {pss}, rss {rss}\n",
                    super::stamp::readable(secs),
                    reason_name(reason)
                );
                if !description.is_empty() {
                    text += &format!("  {description}\n");
                }
                // Native crashes and ANRs come with a trace the system kept.
                if matches!(reason, 5 | 6) {
                    let stream = env
                        .call_method(
                            &item,
                            jni_str!("getTraceInputStream"),
                            jni_sig!(() -> java.io.InputStream),
                            &[],
                        )?
                        .l()?;
                    if !stream.is_null() {
                        let limit = if reason == 5 {
                            TOMBSTONE_BYTES
                        } else {
                            TRACE_BYTES
                        };
                        let buf = JByteArray::new(env, 8192)?;
                        let mut data = Vec::new();
                        loop {
                            let n = env
                                .call_method(
                                    &stream,
                                    jni_str!("read"),
                                    jni_sig!((buffer: byte[]) -> int),
                                    &[JValue::Object(&buf)],
                                )?
                                .i()?;
                            if n <= 0 || data.len() >= limit {
                                break;
                            }
                            let bytes = env.convert_byte_array(&buf)?;
                            let take = (n as usize).min(bytes.len()).min(limit - data.len());
                            data.extend_from_slice(&bytes[..take]);
                        }
                        let _ =
                            env.call_method(&stream, jni_str!("close"), jni_sig!(() -> void), &[]);
                        text += &keep_trace(dir, secs, reason, &data);
                    }
                }
                Ok(text)
            });
            match row {
                Ok(t) => out += &t,
                Err(e) => out += &format!("\nentry {i} could not be read: {e}\n"),
            }
        }
        Ok(out)
    })
}

/// Writes what a trace holds next to the history (a tombstone as its summary, an ANR trace cut
/// and scrubbed) and says which file in the history.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn keep_trace(dir: &Path, secs: u64, reason: i32, data: &[u8]) -> String {
    if data.is_empty() {
        return "  (no trace kept)\n".into();
    }
    let stamp = super::stamp::file_stamp(secs);
    let (name, text) = if reason == 5 {
        match super::tombstone::summarize(data) {
            Some(summary) => (format!("exit-{stamp}-tombstone.txt"), summary),
            None => (
                format!("exit-{stamp}-tombstone.txt"),
                "The tombstone could not be summarized (not the protobuf format, or cut off).\n"
                    .into(),
            ),
        }
    } else {
        let text = String::from_utf8_lossy(&data[..data.len().min(TRACE_BYTES)]).into_owned();
        (format!("exit-{stamp}-anr.txt"), text)
    };
    let _ = std::fs::write(dir.join(&name), super::scrub::scrub(&text));
    prune(dir);
    format!("  trace: {name}\n")
}

/// Keeps the newest 8 trace files.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn prune(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("exit-") && n.ends_with(".txt"))
        })
        .collect();
    files.sort();
    let excess = files.len().saturating_sub(EXITS as usize);
    for f in files.into_iter().take(excess) {
        let _ = std::fs::remove_file(f);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_have_names() {
        assert_eq!(reason_name(5), "native crash");
        assert_eq!(reason_name(3), "low memory");
        assert_eq!(reason_name(99), "unknown");
    }

    #[test]
    fn traces_are_kept_scrubbed_and_bounded() {
        let dir = std::env::temp_dir().join(format!("aerie-exits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // An ANR trace: text, with a link in it.
        let said = keep_trace(
            &dir,
            1_795_998_181,
            6,
            b"main thread blocked https://a.example/x?sig=1\n",
        );
        assert_eq!(said, "  trace: exit-2026-11-30_00.23.01-anr.txt\n");
        let text = std::fs::read_to_string(dir.join("exit-2026-11-30_00.23.01-anr.txt")).unwrap();
        assert_eq!(text, "main thread blocked <link>\n");
        // A tombstone that is not one still gets a file saying so.
        let said = keep_trace(&dir, 1_795_998_182, 5, &[1, 2, 3]);
        assert!(said.contains("tombstone.txt"));
        assert_eq!(keep_trace(&dir, 1, 5, &[]), "  (no trace kept)\n");
        for i in 0..12 {
            keep_trace(&dir, 1_700_000_000 + i, 6, b"x");
        }
        let n = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(n, EXITS as usize);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

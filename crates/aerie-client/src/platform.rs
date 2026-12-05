//! What the phone or the desktop does for the screens: open a link in the
//! browser, copy a text to the clipboard, keep the app alive while it waits
//! (sign-in, download), the soft keyboard, the safe margins and the startup
//! check. Android goes through the app's activity (`AerieActivity`, the Java in
//! `android/java`, called over JNI; its natives land in `android.rs`); a desktop
//! uses the platform's opener and has no clipboard, keyboard or service here.

use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};

/// Only web links are handed to the system: nothing else is ever opened.
fn is_web_link(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && !url.chars().any(|c| c.is_control() || c == ' ')
}

/// Opens `url` in the default browser.
pub fn open_link(url: &str) -> Result<(), String> {
    if !is_web_link(url) {
        return Err("not a web link".into());
    }
    imp::open_link(url)
}

/// Puts `text` on the clipboard. `Err` when there is no clipboard to use.
pub fn copy_text(text: &str) -> Result<(), String> {
    imp::copy_text(text)
}

/// Whether `copy_text` can work here (the button is shown only then).
pub const CAN_COPY: bool = cfg!(target_os = "android");

/// What the keyboard's editor says (`TextMirror.java`): the person's edits to the field the app
/// showed, the keyboard's action key and the keys only the app has a use for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextEvent {
    /// The whole text after an edit, the cursor and the selection's other end (both in
    /// characters), and the update the edit was made on.
    Edit {
        text: String,
        cursor: usize,
        anchor: usize,
        generation: i32,
    },
    /// The action key (Go, Done, Send): the field's Enter.
    Action,
    /// An Android `KeyEvent.KEYCODE_*` the editor leaves to the app.
    Key(i32),
}

/// A text field handed to the keyboard's editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextField<'a> {
    pub text: &'a str,
    /// Cursor and selection's other end, in characters.
    pub cursor: usize,
    pub anchor: usize,
    /// Longest text in characters, 0 for no limit.
    pub max: usize,
    /// No suggestions or autocorrect when false (addresses, names).
    pub suggest: bool,
    /// Numbers the app's own changes to the field; the edits that follow say which they saw.
    pub generation: i32,
}

static EVENTS: Mutex<Vec<TextEvent>> = Mutex::new(Vec::new());
static IME_HEIGHT: AtomicI32 = AtomicI32::new(0);
static INSETS: [AtomicI32; 4] = [
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
    AtomicI32::new(0),
];

/// Queues what the keyboard's editor said (called from the UI thread).
pub fn push_text_event(e: TextEvent) {
    let mut q = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    // Edits carry the whole text: only the newest of a run matters.
    if matches!(e, TextEvent::Edit { .. }) && matches!(q.last(), Some(TextEvent::Edit { .. })) {
        q.pop();
    }
    q.push(e);
}

/// The editor's events since the last call, oldest first.
pub fn take_text_events() -> Vec<TextEvent> {
    std::mem::take(&mut *EVENTS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The keyboard's height in window pixels (0 when it is hidden or there is none).
pub fn ime_height() -> f32 {
    IME_HEIGHT.load(Ordering::Relaxed) as f32
}

/// Where the window is not safe to draw, in pixels from the left, top, right and bottom
/// (camera cutout, system bars); all 0 on a desktop.
pub fn safe_insets() -> [f32; 4] {
    std::array::from_fn(|i| INSETS[i].load(Ordering::Relaxed).max(0) as f32)
}

pub fn set_ime_height(pixels: i32) {
    IME_HEIGHT.store(pixels.max(0), Ordering::Relaxed);
}

pub fn set_safe_insets(i: [i32; 4]) {
    for (slot, v) in INSETS.iter().zip(i) {
        slot.store(v.max(0), Ordering::Relaxed);
    }
}

/// Hands over the activity (`android_main` does, with `AndroidApp::activity_as_ptr`).
#[cfg(target_os = "android")]
pub fn set_activity(ptr: *mut std::ffi::c_void) {
    imp::set_activity(ptr);
}

/// Shows the keyboard on a text field (the editor takes a copy of it).
pub fn show_text(f: &TextField) {
    imp::text(true, f);
}

/// Tells the editor the app changed the field itself (a character it did not take).
pub fn update_text(f: &TextField) {
    imp::text(false, f);
}

/// Puts the keyboard away.
pub fn hide_text() {
    imp::hide_text();
}

/// Keeps the app running in the background (a foreground service with a notification saying
/// `line`) while `reason` holds; `on` false lets that reason go. A no-op on a desktop.
pub fn keep_working(reason: &str, line: &str, on: bool) {
    if let Err(e) = imp::keep_working(reason, line, on) {
        log::warn!("keep_working: {e}");
    }
}

/// How many starts in a row were cut short before this one (the app never drew a frame): 0
/// normally, always 0 on a desktop.
/// Starts the official client's game activity (its own process), which
/// reads its arguments from `args` (a file in the app's private folder).
pub fn start_official(args: &std::path::Path) -> Result<(), String> {
    imp::start_official(&args.display().to_string())
}

pub fn startup_failures() -> u32 {
    imp::startup_failures()
}

/// The first frame was drawn: this start is not interrupted.
pub fn first_frame() {
    imp::first_frame();
}

#[cfg(target_os = "android")]
pub(crate) use imp::with_activity;

#[cfg(target_os = "android")]
mod imp {
    use super::TextField;
    use jni::objects::{JObject, JValue};
    use jni::{JavaVM, jni_sig, jni_str};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// The activity (`AerieActivity`), a global reference android-activity keeps for the app's
    /// life; set once by `android_main`.
    static ACTIVITY: AtomicUsize = AtomicUsize::new(0);

    pub fn set_activity(ptr: *mut std::ffi::c_void) {
        ACTIVITY.store(ptr as usize, Ordering::Release);
    }

    /// What an error says, for the screen and the log: a Java exception comes with its class and
    /// message (the JNI layer has already cleared it, so the VM carries on); the rest by its text.
    fn describe(e: &jni::errors::Error) -> String {
        match e {
            jni::errors::Error::CaughtJavaException { name, msg, .. } => {
                format!("{name}: {msg}")
            }
            other => format!("{other}"),
        }
    }

    /// Runs `f` with the JNI environment of this thread and the activity.
    pub(crate) fn with_activity<T>(
        f: impl FnOnce(&mut jni::Env, &JObject) -> jni::errors::Result<T>,
    ) -> Result<T, String> {
        let ptr = ACTIVITY.load(Ordering::Acquire);
        let ctx = ndk_context::android_context();
        if ptr == 0 || ctx.vm().is_null() {
            return Err("no Android activity".into());
        }
        // SAFETY: the pointers come from the activity glue and live as long as the app.
        let vm =
            JavaVM::singleton().unwrap_or_else(|_| unsafe { JavaVM::from_raw(ctx.vm().cast()) });
        vm.attach_current_thread(|env| {
            // SAFETY: a global reference to the activity (android-activity makes it).
            let activity = unsafe { JObject::from_raw(env, ptr as *mut _) };
            f(env, &activity)
        })
        .map_err(|e| describe(&e))
    }

    pub fn open_link(url: &str) -> Result<(), String> {
        let opened = with_activity(|env, activity| {
            let url = env.new_string(url)?;
            env.call_method(
                activity,
                jni_str!("openLink"),
                jni_sig!((url: java.lang.String) -> boolean),
                &[JValue::Object(&url)],
            )?
            .z()
        })?;
        if opened {
            Ok(())
        } else {
            Err("no browser can open the link".into())
        }
    }

    pub fn copy_text(text: &str) -> Result<(), String> {
        let done = with_activity(|env, activity| {
            let text = env.new_string(text)?;
            env.call_method(
                activity,
                jni_str!("copyText"),
                jni_sig!((text: java.lang.String) -> boolean),
                &[JValue::Object(&text)],
            )?
            .z()
        })?;
        if done {
            Ok(())
        } else {
            Err("no clipboard".into())
        }
    }

    /// The flags `TextMirror` reads: autocorrect and suggestions, and the keyboard's action key
    /// (Go) in the bits above 8.
    fn flags(f: &TextField) -> i32 {
        const SUGGEST: i32 = 1;
        const IME_ACTION_GO: i32 = 2;
        (if f.suggest { SUGGEST } else { 0 }) | (IME_ACTION_GO << 8)
    }

    pub fn text(show: bool, f: &TextField) {
        let r = with_activity(|env, activity| {
            let text = env.new_string(f.text)?;
            let call = if show {
                jni_str!("showTextMirror")
            } else {
                jni_str!("updateTextMirror")
            };
            env.call_method(
                activity,
                call,
                jni_sig!((text: java.lang.String, cursor: int, anchor: int, max: int, flags: int, generation: int) -> void),
                &[
                    JValue::Object(&text),
                    JValue::Int(f.cursor as i32),
                    JValue::Int(f.anchor as i32),
                    JValue::Int(f.max as i32),
                    JValue::Int(flags(f)),
                    JValue::Int(f.generation),
                ],
            )?;
            Ok(())
        });
        if let Err(e) = r {
            log::warn!("keyboard: {e}");
        }
    }

    pub fn hide_text() {
        let r = with_activity(|env, activity| {
            env.call_method(
                activity,
                jni_str!("hideTextMirror"),
                jni_sig!(() -> void),
                &[],
            )?;
            Ok(())
        });
        if let Err(e) = r {
            log::warn!("keyboard: {e}");
        }
    }

    pub fn keep_working(reason: &str, line: &str, on: bool) -> Result<(), String> {
        with_activity(|env, activity| {
            let reason = env.new_string(reason)?;
            let line = env.new_string(line)?;
            env.call_method(
                activity,
                jni_str!("keepWorking"),
                jni_sig!((reason: java.lang.String, line: java.lang.String, on: boolean) -> void),
                &[
                    JValue::Object(&reason),
                    JValue::Object(&line),
                    JValue::Bool(on),
                ],
            )?;
            Ok(())
        })
    }

    pub fn start_official(args: &str) -> Result<(), String> {
        with_activity(|env, activity| {
            let args = env.new_string(args)?;
            env.call_method(
                activity,
                jni_str!("startOfficial"),
                jni_sig!((args: java.lang.String) -> void),
                &[JValue::Object(&args)],
            )?;
            Ok(())
        })
    }

    pub fn startup_failures() -> u32 {
        with_activity(|env, activity| {
            env.call_method(
                activity,
                jni_str!("startupFailures"),
                jni_sig!(() -> int),
                &[],
            )?
            .i()
        })
        .unwrap_or(0)
        .max(0) as u32
    }

    pub fn first_frame() {
        let r = with_activity(|env, activity| {
            env.call_method(activity, jni_str!("firstFrame"), jni_sig!(() -> void), &[])?;
            Ok(())
        });
        if let Err(e) = r {
            log::warn!("first frame: {e}");
        }
    }
}

#[cfg(not(target_os = "android"))]
mod imp {
    use std::process::{Command, Stdio};

    pub fn open_link(url: &str) -> Result<(), String> {
        let mut c = if cfg!(target_os = "macos") {
            let mut c = Command::new("open");
            c.arg(url);
            c
        } else if cfg!(target_os = "windows") {
            let mut c = Command::new("rundll32");
            c.args(["url.dll,FileProtocolHandler", url]);
            c
        } else {
            let mut c = Command::new("xdg-open");
            c.arg(url);
            c
        };
        c.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("could not open the browser: {e}"))
    }

    pub fn copy_text(_: &str) -> Result<(), String> {
        Err("no clipboard here".into())
    }

    pub fn text(_: bool, _: &super::TextField) {}

    pub fn hide_text() {}

    pub fn keep_working(_: &str, _: &str, _: bool) -> Result<(), String> {
        Ok(())
    }

    pub fn startup_failures() -> u32 {
        0
    }

    pub fn start_official(_: &str) -> Result<(), String> {
        Err("the official client runs on Android only".into())
    }

    pub fn first_frame() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_links_are_opened() {
        assert!(is_web_link(
            "https://example.invalid/device?user_code=AB-12"
        ));
        assert!(!is_web_link("file:///etc/passwd"));
        assert!(!is_web_link("intent://x#Intent;end"));
        assert!(!is_web_link("https://a.invalid/ b"));
        assert!(open_link("javascript:alert(1)").is_err());
    }

    #[test]
    fn edits_of_a_run_keep_the_newest_and_the_rest_in_order() {
        take_text_events();
        let edit = |t: &str| TextEvent::Edit {
            text: t.into(),
            cursor: t.len(),
            anchor: t.len(),
            generation: 0,
        };
        push_text_event(edit("a"));
        push_text_event(edit("ab"));
        push_text_event(TextEvent::Action);
        push_text_event(edit("abc"));
        assert_eq!(
            take_text_events(),
            vec![edit("ab"), TextEvent::Action, edit("abc")]
        );
        assert!(take_text_events().is_empty());
    }

    #[test]
    fn insets_are_never_negative() {
        set_safe_insets([-3, 10, 0, 7]);
        assert_eq!(safe_insets(), [0.0, 10.0, 0.0, 7.0]);
        set_safe_insets([0; 4]);
    }
}

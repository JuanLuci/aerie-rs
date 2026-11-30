//! What the phone or the desktop does for the sign-in screen: open a link in
//! the browser and copy a text to the clipboard. Android goes through JNI
//! (the system's own classes: the app has no Java code); a desktop uses the
//! platform's opener and has no clipboard here.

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

#[cfg(target_os = "android")]
pub(crate) use imp::with_activity;

#[cfg(target_os = "android")]
mod imp {
    use jni::objects::{JObject, JValue};
    use jni::{JavaVM, jni_sig, jni_str};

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

    /// Runs `f` with the JNI environment of this thread and the context. The context that
    /// `ndk_context` holds is the application (not the activity), so a call that needs an
    /// activity task has to ask for a new one (see `open_link`).
    pub(crate) fn with_activity<T>(
        f: impl FnOnce(&mut jni::Env, &JObject) -> jni::errors::Result<T>,
    ) -> Result<T, String> {
        let ctx = ndk_context::android_context();
        if ctx.vm().is_null() || ctx.context().is_null() {
            return Err("no Android context".into());
        }
        // SAFETY: the pointers come from the activity glue and live as long as the app.
        let vm =
            JavaVM::singleton().unwrap_or_else(|_| unsafe { JavaVM::from_raw(ctx.vm().cast()) });
        vm.attach_current_thread(|env| {
            // SAFETY: the context is a global reference to the application (android-activity makes it).
            let activity = unsafe { JObject::from_raw(env, ctx.context().cast()) };
            f(env, &activity)
        })
        .map_err(|e| describe(&e))
    }

    pub fn open_link(url: &str) -> Result<(), String> {
        with_activity(|env, activity| {
            let url = env.new_string(url)?;
            let uri = env
                .call_static_method(
                    jni_str!("android/net/Uri"),
                    jni_str!("parse"),
                    jni_sig!((s: java.lang.String) -> android.net.Uri),
                    &[JValue::Object(&url)],
                )?
                .l()?;
            let action = env.new_string("android.intent.action.VIEW")?;
            let intent = env.new_object(
                jni_str!("android/content/Intent"),
                jni_sig!((action: java.lang.String, uri: android.net.Uri) -> void),
                &[JValue::Object(&action), JValue::Object(&uri)],
            )?;
            // The context is the application: without a task of its own the system refuses.
            env.call_method(
                &intent,
                jni_str!("addFlags"),
                jni_sig!((flags: int) -> android.content.Intent),
                &[JValue::Int(0x1000_0000)], // FLAG_ACTIVITY_NEW_TASK
            )?;
            env.call_method(
                activity,
                jni_str!("startActivity"),
                jni_sig!((intent: android.content.Intent) -> void),
                &[JValue::Object(&intent)],
            )?;
            Ok(())
        })
    }

    pub fn copy_text(text: &str) -> Result<(), String> {
        with_activity(|env, activity| {
            let service = env.new_string("clipboard")?;
            let manager = env
                .call_method(
                    activity,
                    jni_str!("getSystemService"),
                    jni_sig!((name: java.lang.String) -> java.lang.Object),
                    &[JValue::Object(&service)],
                )?
                .l()?;
            let label = env.new_string("Aerie sign-in code")?;
            let text = env.new_string(text)?;
            let clip = env
                .call_static_method(
                    jni_str!("android/content/ClipData"),
                    jni_str!("newPlainText"),
                    jni_sig!((label: java.lang.CharSequence, text: java.lang.CharSequence) -> android.content.ClipData),
                    &[JValue::Object(&label), JValue::Object(&text)],
                )?
                .l()?;
            env.call_method(
                &manager,
                jni_str!("setPrimaryClip"),
                jni_sig!((clip: android.content.ClipData) -> void),
                &[JValue::Object(&clip)],
            )?;
            Ok(())
        })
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
}

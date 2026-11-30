//! The natives of the Java side (`android/java/.../AerieActivity.java`, `TextMirror.java`),
//! called on the Android UI thread. They only store what the activity says; the app reads it
//! through `platform.rs`. Java finds them by name: the library is loaded by the activity.

use jni::objects::{JClass, JString};
use jni::{Env, EnvUnowned};

use crate::platform::{self, TextEvent};

/// `AerieActivity.onImeHeight`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_juanluci_aerie_AerieActivity_onImeHeight(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    pixels: i32,
) {
    platform::set_ime_height(pixels);
}

/// `AerieActivity.onSafeInsets`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_juanluci_aerie_AerieActivity_onSafeInsets(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
) {
    platform::set_safe_insets([left, top, right, bottom]);
}

/// `TextMirror.onMirrorEdit`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_juanluci_aerie_TextMirror_onMirrorEdit<'caller>(
    mut env: EnvUnowned<'caller>,
    _class: JClass<'caller>,
    text: JString<'caller>,
    cursor: i32,
    anchor: i32,
    generation: i32,
) {
    env.with_env(|env: &mut Env| -> jni::errors::Result<()> {
        let text = text.try_to_string(env)?;
        platform::push_text_event(TextEvent::Edit {
            text,
            cursor: cursor.max(0) as usize,
            anchor: anchor.max(0) as usize,
            generation,
        });
        Ok(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>();
}

/// `TextMirror.onMirrorAction`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_juanluci_aerie_TextMirror_onMirrorAction(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
) {
    platform::push_text_event(TextEvent::Action);
}

/// `TextMirror.onMirrorKey`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_juanluci_aerie_TextMirror_onMirrorKey(
    _env: *mut std::ffi::c_void,
    _class: *mut std::ffi::c_void,
    code: i32,
) {
    platform::push_text_event(TextEvent::Key(code));
}

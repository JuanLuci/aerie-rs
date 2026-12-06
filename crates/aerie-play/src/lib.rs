//! `SDL_main` for the Android app's game activity. SDL's Java side
//! (`org.libsdl.app.SDLActivity`) has set up the window, input and audio
//! and calls this on its own thread, with the arguments the activity
//! gives:
//!
//! - `--env=NAME=VALUE`: set in this process before the client starts
//!   (`HOME`, `TMPDIR`, the loader's `AERIE_*` knobs);
//! - `--log=FILE`: the loader's and the client's stdout and stderr go to
//!   FILE (Android discards them otherwise);
//! - then the client's executable and its own arguments.

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "C" fn SDL_main(argc: i32, argv: *const *const std::ffi::c_char) -> i32 {
    use std::ffi::CStr;
    // argv[0] is SDL's "app_process".
    let all: Vec<String> = (1..argc.max(1) as usize)
        .map(|i| unsafe { CStr::from_ptr(*argv.add(i)) }.to_string_lossy().into_owned())
        .collect();
    // Landscape only: without the hint SDL lets a resizable window turn the
    // activity to portrait, whatever the manifest says.
    unsafe { std::env::set_var("SDL_ORIENTATIONS", "LandscapeLeft LandscapeRight") };
    let mut rest = Vec::new();
    for a in all {
        if let Some(kv) = a.strip_prefix("--env=") {
            if let Some((k, v)) = kv.split_once('=') {
                // Before any thread of the client exists.
                unsafe { std::env::set_var(k, v) };
            }
        } else if let Some(file) = a.strip_prefix("--log=") {
            redirect(file);
        } else {
            rest.push(a);
        }
    }
    if rest.is_empty() {
        eprintln!("aerie-play: no client executable given");
        return 2;
    }
    eprintln!("aerie-play: starting {}", rest[0]);
    match aerie_loader::launch::run_file(&rest) {
        Ok(code) => {
            eprintln!("aerie-play: the client exited with {code}");
            // The client's runtime does not expect to be started twice in
            // one process; end the game process with it.
            std::process::exit(code)
        }
        Err(e) => {
            eprintln!("aerie-play: {e}");
            1
        }
    }
}

#[cfg(target_os = "android")]
fn redirect(file: &str) {
    use std::os::fd::IntoRawFd;
    let Ok(f) = std::fs::OpenOptions::new().create(true).append(true).open(file) else {
        return;
    };
    let fd = f.into_raw_fd();
    unsafe {
        libc::dup2(fd, 1);
        libc::dup2(fd, 2);
        libc::close(fd);
    }
}

// The touch controls (TouchControls.java): each change goes to the loader,
// which turns it into the client's keyboard and mouse input.

#[cfg(target_os = "android")]
mod touch_jni {
    use aerie_loader::darwin::touch;
    use std::ffi::c_void;

    type Env = *mut c_void;
    type Class = *mut c_void;

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_juanluci_aerie_TouchControls_nativePlaying(
        _: Env,
        _: Class,
    ) -> u8 {
        touch::playing() as u8
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_juanluci_aerie_TouchControls_nativeFps(
        _: Env,
        _: Class,
    ) -> i32 {
        touch::fps() as i32
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_juanluci_aerie_TouchControls_nativeKey(
        _: Env,
        _: Class,
        scancode: i32,
        down: u8,
    ) {
        touch::key(scancode as u32, down != 0);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_juanluci_aerie_TouchControls_nativeButton(
        _: Env,
        _: Class,
        button: i32,
        down: u8,
    ) {
        touch::button(button as u8, down != 0);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_juanluci_aerie_TouchControls_nativeLook(
        _: Env,
        _: Class,
        dx: f32,
        dy: f32,
    ) {
        touch::look(dx, dy);
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_io_github_juanluci_aerie_TouchControls_nativeWheel(
        _: Env,
        _: Class,
        dy: f32,
    ) {
        touch::wheel(dy);
    }
}

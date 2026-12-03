//! Aerie's client: a wgpu renderer for Android and desktop that joins a
//! server and draws the terrain around the camera.

#[cfg(target_os = "android")]
mod android;
mod app;
mod audio;
mod blockfx;
mod blocks;
mod bloom;
mod config;
mod device;
mod diag;
mod dynres;
mod entities;
mod fluids;
mod gfx;
mod gputime;
mod host;
mod input;
mod jobs;
mod menu;
mod mesh;
mod meshjobs;
mod mips;
mod model;
mod net;
mod particles;
mod phone;
mod platform;
mod play;
mod rig;
mod setup;
mod skin;
mod sky;
mod ssao;
mod touch;
mod ui;
mod uidoc;
mod upload;
mod water;
mod world;

pub use config::{Config, USAGE};

use anyhow::Result;

/// Runs what the configuration asks for: a window, or a screenshot.
pub fn run(cfg: Config) -> Result<()> {
    if cfg.shot.is_some() {
        // A screenshot is a tool, not a run to keep a log of; a scripted one
        // says what it did on the console, and so does one whose RUST_LOG
        // asks for it (why a document draws nothing, say).
        #[cfg(not(target_os = "android"))]
        if !cfg.steps.is_empty() || std::env::var_os("RUST_LOG").is_some() {
            let _ = env_logger::Builder::from_env(
                env_logger::Env::default().default_filter_or("aerie_client=info"),
            )
            .try_init();
        }
        return app::screenshot(&cfg);
    }
    #[cfg(not(target_os = "android"))]
    {
        let console = env_logger::Builder::from_env(
            env_logger::Env::default().default_filter_or("aerie_client=info"),
        )
        .build();
        diag::start(
            &cfg.data.clone().unwrap_or_else(config::default_data_dir),
            Box::new(console),
        );
    }
    diag::set_phase("event loop");
    let r = winit::event_loop::EventLoop::new()
        .map_err(anyhow::Error::from)
        .and_then(|el| app::run_window(cfg, el));
    finish(&r);
    r
}

/// The run is over: a clean end is recorded, an error gets a report.
fn finish(r: &Result<()>) {
    match r {
        Ok(()) => diag::finish(),
        Err(e) => {
            log::error!("{e:#}");
            diag::report_error("The run ended with an error", &format!("{e:#}"));
        }
    }
}

/// The Android entry point (NativeActivity): arguments come from
/// `aerie-client.args` in the app's folder, `Android/data/<app>/files/`.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    // The event loop is made once in a process: a second start ends it (device.rs).
    device::begin(&app);
    // The Java side's activity: the browser, the clipboard, the keyboard and the service go through it.
    platform::set_activity(app.activity_as_ptr());
    // The log file, the panic hook and the record of how the last run ended, in the app's
    // private folder; logcat still gets every line.
    if let Some(root) = app.internal_data_path() {
        let console = android_logger::AndroidLogger::new(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("aerie"),
        );
        diag::start(&root, Box::new(console));
    } else {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("aerie"),
        );
    }
    let failures = platform::startup_failures();
    if failures > 0 {
        diag::crash::note(
            "Starts cut short before the first frame",
            &failures.to_string(),
        );
    }
    // Public to the person (Android/data/<app>/files): the args file, and an Assets.zip put by hand.
    let dir = app.external_data_path();
    let args: Vec<String> = dir
        .as_ref()
        .and_then(|d| std::fs::read_to_string(d.join("aerie-client.args")).ok())
        .map(|t| t.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    let mut cfg = match Config::parse(args) {
        Ok(c) => c,
        Err(e) => {
            log::error!("{e:#}");
            return;
        }
    };
    // The account and the downloaded game files live in the app's private folder.
    if cfg.data.is_none() {
        cfg.data = app.internal_data_path();
    }
    if cfg.assets.is_none() {
        cfg.assets = dir
            .as_ref()
            .map(|d| d.join("Assets.zip"))
            .filter(|p| p.exists());
    }
    diag::set_phase("event loop");
    let mut b = winit::event_loop::EventLoop::builder();
    b.with_android_app(app);
    let r = b
        .build()
        .map_err(anyhow::Error::from)
        .and_then(|el| app::run_window(cfg, el));
    finish(&r);
    // Android may start a new activity in this process; the event loop cannot be made again.
    device::finish_and_exit();
}

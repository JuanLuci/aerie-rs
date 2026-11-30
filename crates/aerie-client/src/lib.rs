//! Aerie's client: a wgpu renderer for Android and desktop that joins a
//! server and draws the terrain around the camera.

#[cfg(target_os = "android")]
mod android;
mod app;
mod blocks;
mod config;
mod device;
mod dynres;
mod gfx;
mod gputime;
mod input;
mod jobs;
mod menu;
mod mesh;
mod meshjobs;
mod mips;
mod net;
mod platform;
mod setup;
mod text;
mod upload;
mod world;

pub use config::{Config, USAGE};

use anyhow::Result;

/// Runs what the configuration asks for: a window, or a screenshot.
pub fn run(cfg: Config) -> Result<()> {
    if cfg.shot.is_some() {
        return app::screenshot(&cfg);
    }
    let event_loop = winit::event_loop::EventLoop::new()?;
    app::run_window(cfg, event_loop)
}

/// The Android entry point (NativeActivity): arguments come from
/// `aerie-client.args` in the app's folder, `Android/data/<app>/files/`.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    // The event loop is made once in a process: a second start ends it (device.rs).
    device::begin(&app);
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("aerie"),
    );
    // The Java side's activity: the browser, the clipboard, the keyboard and the service go through it.
    platform::set_activity(app.activity_as_ptr());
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
    let mut b = winit::event_loop::EventLoop::builder();
    b.with_android_app(app);
    let r = b
        .build()
        .map_err(anyhow::Error::from)
        .and_then(|el| app::run_window(cfg, el));
    if let Err(e) = r {
        log::error!("{e:#}");
    }
    // Android may start a new activity in this process; the event loop cannot be made again.
    device::finish_and_exit();
}

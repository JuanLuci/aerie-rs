//! What the client is told to do: on a desktop the command line, on Android
//! the words of `aerie-client.args` in the app's folder on the phone.

use std::path::PathBuf;

use anyhow::{Result, bail};

/// A screenshot: connect, wait for the terrain, draw one frame, exit.
pub struct Shot {
    pub file: PathBuf,
    pub size: (u32, u32),
}

pub struct Config {
    pub server: String,
    pub name: String,
    pub assets: Option<PathBuf>,
    /// How far the server is asked to send blocks, in blocks.
    pub view: i32,
    pub shot: Option<Shot>,
    /// Where the camera starts, when not at the server's spawn.
    pub at: Option<([f64; 3], f32, f32)>,
}

pub const USAGE: &str = "aerie-client [--server HOST:PORT] [--assets Assets.zip] [--name NAME] [--view BLOCKS]
             [--at X Y Z YAW PITCH] [--screenshot FILE [--size W H]]

  --at          where the camera starts (yaw and pitch in radians; yaw 0 looks toward -Z)
  --screenshot  connect, wait for the terrain, save one frame as a PNG and exit (no window needed)
  desktop: WASD fly, Space/Shift up/down, Ctrl fast, wheel speed, click grabs the mouse, Esc releases
  touch:   left side a stick, right side drag to look, the two buttons below go up and down";

impl Config {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut c = Self {
            server: "127.0.0.1:5540".into(),
            name: "AerieClient".into(),
            assets: std::env::var_os("AERIE_ASSETS").map(PathBuf::from),
            view: if cfg!(target_os = "android") { 96 } else { 160 },
            shot: None,
            at: None,
        };
        let mut shot_file = None;
        let mut size = (1280, 720);
        let mut it = args.into_iter();
        let num = |it: &mut dyn Iterator<Item = String>, what: &str| -> Result<f64> {
            match it.next().map(|s| s.parse::<f64>()) {
                Some(Ok(v)) => Ok(v),
                _ => bail!("{what} wants a number"),
            }
        };
        while let Some(a) = it.next() {
            match a.as_str() {
                "--server" => c.server = it.next().unwrap_or_default(),
                "--assets" => c.assets = it.next().map(PathBuf::from),
                "--name" => c.name = it.next().unwrap_or_default(),
                "--view" => c.view = num(&mut it, "--view")? as i32,
                "--at" => {
                    let mut v = [0.0; 5];
                    for x in &mut v {
                        *x = num(&mut it, "--at")?;
                    }
                    c.at = Some(([v[0], v[1], v[2]], v[3] as f32, v[4] as f32));
                }
                "--screenshot" => shot_file = it.next().map(PathBuf::from),
                "--size" => {
                    size = (
                        num(&mut it, "--size")? as u32,
                        num(&mut it, "--size")? as u32,
                    );
                }
                "-h" | "--help" => bail!("{USAGE}"),
                other => bail!("unknown option {other}\n{USAGE}"),
            }
        }
        if let Some(file) = shot_file {
            c.shot = Some(Shot { file, size });
        }
        Ok(c)
    }
}

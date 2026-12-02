//! What the client is told to do: on a desktop the command line, on Android
//! the words of `aerie-client.args` in the app's folder on the phone.

use std::path::PathBuf;

use anyhow::{Result, bail};

/// A screenshot: connect, wait for the terrain, draw one frame, exit.
#[derive(Clone)]
pub struct Shot {
    pub file: PathBuf,
    pub size: (u32, u32),
}

#[derive(Clone)]
pub struct Config {
    pub server: String,
    pub name: String,
    pub assets: Option<PathBuf>,
    /// How far the server is asked to send blocks, in blocks.
    pub view: i32,
    pub shot: Option<Shot>,
    /// `--server` was given: join it at once, with no menus.
    pub direct: bool,
    /// The app's private folder: the account, the game files, the last server.
    pub data: Option<PathBuf>,
    /// `--screen NAME` with `--screenshot`: draw a menu screen with sample text.
    pub screen: Option<String>,
    /// Where the camera starts, when not at the server's spawn.
    pub at: Option<([f64; 3], f32, f32)>,
    /// `--fps N`: the frame rate the app tells the system it wants (0: none).
    pub fps: u32,
    /// `--dp N` with `--screen touch...`: the density (pixels per dp) to lay the controls out for.
    pub dp: Option<f32>,
    /// `--phone [WxH]`: a phone-sized window (dp) whose mouse acts as fingers (`phone.rs`).
    pub phone: Option<(f64, f64)>,
    /// `--uuid`: the player's id (a server knows the player again by it).
    pub uuid: Option<uuid::Uuid>,
    /// `--do "step; step"` with `--screenshot`: what the player does once in
    /// the world, before the last frame is saved (see [`USAGE`]).
    pub steps: Vec<String>,
}

pub const USAGE: &str = "aerie-client [--server HOST:PORT] [--assets Assets.zip] [--data DIR] [--name NAME] [--view BLOCKS]
             [--at X Y Z YAW PITCH] [--fps N] [--uuid UUID] [--phone [WxH]] [--screenshot FILE [--size W H] [--do STEPS]]
             [--fov DEGREES] [--no-hud]

  --server      join this server at once; without it the menus ask for sign-in, download and server
  --data        the folder for the account, Assets.zip and the last server (a private folder by default)
  --screen      with --screenshot: draw a menu screen (signin, download, retrying, unpacking, server, keys, failed;
                server-empty, server-error, local, hosting, keyboard: the home's states;
                download-popup, unpacking-popup, server-popup: with the Bedrock buttons question;
                any of these with -dark: in the dark look)
                or the touch controls (touch, touch-held, touch-dpad, touch-popup, touch-settings; --dp N: density)
  --fps         the frame rate to ask of the system (a display hint and the performance hint's target); 0 or none: no preference
  --at          where the camera starts (yaw and pitch in radians; yaw 0 looks toward -Z)
  --fov         the camera's vertical field of view in degrees (70 by default)
  --no-hud      draw nothing over the world (no HUD, crosshair or touch controls): for comparing pictures
  --phone       a phone-sized window (WxH in dp, default 915x412; 412x915 for portrait) with the touch
                controls, the mouse as fingers: left button a finger, right button puts down a finger that
                stays (right-click again lifts it), Esc or the middle button lifts them all
  --screenshot  connect, wait for the terrain, save one frame as a PNG and exit (no window needed)
  --do          with --screenshot: steps the player takes first, `;` between them: wait S, look YAW PITCH,
                turn DYAW DPITCH, walk S, back S, sprint S, jump, fly, break S [AFTER], place, tap X Y, hold X Y S, slot N,
                inventory, use, tap-use, use-button, move SEC SLOT SEC SLOT, chat TEXT, fx EFFECT [DIST], shot FILE, snap FILE (no wait for meshing), drop, log
  --uuid        the player's id (without a signed-in account: a new one each time)
  desktop: WASD walk, Space jump (twice quickly: fly, then Space/Shift up/down), F use, Ctrl sprint,
           left mouse breaks (held), right places, 1-9 or the wheel choose the slot, E the inventory,
           click grabs the mouse, Esc releases
  touch:   a joystick (or D-pad) moves, a drag on the world looks, a tap places, a hold breaks;
           buttons jump (or fly up), break, place, fly, the bag opens the inventory, the hotbar's
           slots are tapped; the gear opens the touch settings (touch.json in the app's folder)";

impl Config {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut c = Self {
            server: "127.0.0.1:5540".into(),
            name: "AerieClient".into(),
            assets: std::env::var_os("AERIE_ASSETS").map(PathBuf::from),
            view: if cfg!(target_os = "android") { 96 } else { 160 },
            shot: None,
            direct: false,
            data: std::env::var_os("AERIE_DATA").map(PathBuf::from),
            screen: None,
            at: None,
            fps: 0,
            dp: None,
            phone: None,
            uuid: None,
            steps: Vec::new(),
        };
        let mut shot_file = None;
        let mut size = (1280, 720);
        let mut it = args.into_iter().peekable();
        let num = |it: &mut dyn Iterator<Item = String>, what: &str| -> Result<f64> {
            match it.next().map(|s| s.parse::<f64>()) {
                Some(Ok(v)) => Ok(v),
                _ => bail!("{what} wants a number"),
            }
        };
        while let Some(a) = it.next() {
            match a.as_str() {
                "--server" => {
                    c.server = it.next().unwrap_or_default();
                    c.direct = true;
                }
                "--data" => c.data = it.next().map(PathBuf::from),
                "--screen" => c.screen = it.next(),
                "--assets" => c.assets = it.next().map(PathBuf::from),
                "--name" => c.name = it.next().unwrap_or_default(),
                "--view" => c.view = num(&mut it, "--view")? as i32,
                "--fps" => c.fps = num(&mut it, "--fps")? as u32,
                "--phone" => {
                    let size = it.peek().and_then(|s| {
                        let (w, h) = s.split_once('x')?;
                        Some((w.parse().ok()?, h.parse().ok()?))
                    });
                    if size.is_some() {
                        it.next();
                    }
                    c.phone = Some(size.unwrap_or((915.0, 412.0)));
                }
                "--dp" => c.dp = Some(num(&mut it, "--dp")? as f32),
                "--fov" => crate::play::set_fov_y(num(&mut it, "--fov")? as f32),
                "--no-hud" => crate::play::hide_hud(true),
                "--at" => {
                    let mut v = [0.0; 5];
                    for x in &mut v {
                        *x = num(&mut it, "--at")?;
                    }
                    c.at = Some(([v[0], v[1], v[2]], v[3] as f32, v[4] as f32));
                }
                "--screenshot" => shot_file = it.next().map(PathBuf::from),
                "--uuid" => {
                    let u = it.next().unwrap_or_default();
                    match u.parse() {
                        Ok(u) => c.uuid = Some(u),
                        Err(_) => bail!("--uuid wants a UUID"),
                    }
                }
                "--do" => {
                    let s = it.next().unwrap_or_default();
                    c.steps.extend(
                        s.split(';')
                            .map(|x| x.trim().to_owned())
                            .filter(|x| !x.is_empty()),
                    );
                }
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

/// Where a desktop keeps the app's files when `--data` is not given.
pub fn default_data_dir() -> PathBuf {
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from);
    if let Some(d) = var("APPDATA") {
        return d.join("AerieClient");
    }
    if let Some(d) = var("XDG_DATA_HOME") {
        return d.join("aerie-client");
    }
    var("HOME")
        .map(|h| h.join(".local/share/aerie-client"))
        .unwrap_or_else(|| PathBuf::from("aerie-client-data"))
}

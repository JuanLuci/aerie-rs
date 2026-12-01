//! Probe: joins a server in insecure mode as a minimal client, goes through
//! setup, finishes it, then acts (a script, or the older one-shot options)
//! and listens. Every packet the server sends, on the game stream and on the
//! streams it opens, is saved, and what the packets say about the player is
//! kept up to date (`state`) and written as `state.json` at the end. Used
//! to compare servers; `docs/probe.md` is its manual.

mod client;
mod script;
mod state;

use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use aerie_protocol::client::{ConnectOut, InsecurePlayerOptionsOut, RequestAssetsOut};
use aerie_protocol::packets::{ClientType, Outgoing};
use aerie_protocol::wire::Wire;
use aerie_protocol::{Frame, FrameDecoder, frame, proto, table};
use anyhow::{Context, Result, bail};
use tokio::sync::Mutex;
use tracing::{info, warn};
use uuid::Uuid;

use crate::tls;

/// How long to keep listening after `SetupFinalize`.
const JOIN_LISTEN: Duration = Duration::from_secs(20);

struct Recorder {
    dir: PathBuf,
    seq: u32,
    index: Vec<String>,
    /// When the probe started: each packet's arrival time (ms) is the
    /// index's sixth column.
    start: std::time::Instant,
}

impl Recorder {
    async fn save(rec: &Mutex<Recorder>, stream: &str, f: &Frame) -> Result<()> {
        let mut r = rec.lock().await;
        let seq = r.seq;
        r.seq += 1;
        let name = table::info(f.id).map_or("?", |i| i.name);
        info!(
            "← [{stream}] #{seq} {} {name} {} bytes",
            f.id,
            f.payload.len()
        );
        tokio::fs::write(
            r.dir.join(format!("{seq:04}-{}-{name}.bin", f.id)),
            &f.payload,
        )
        .await?;
        let line = format!(
            "{seq}\t{}\t{name}\t{}\t{stream}\t{}",
            f.id,
            f.payload.len(),
            r.start.elapsed().as_millis()
        );
        // Written as it goes, so a visit that ends in an error keeps its index.
        {
            use tokio::io::AsyncWriteExt;
            let mut ix = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(r.dir.join("index.tsv"))
                .await?;
            ix.write_all(format!("{line}\n").as_bytes()).await?;
        }
        r.index.push(line);
        Ok(())
    }
}

/// The `--after` steps of a sprint (`--sprint N`): a movement packet that
/// reports sprinting, `N` pauses, one that reports standing. They start 16
/// pauses in: the official server ignores movement until it takes the
/// client for ready, which for the probe is its 10 s timeout.
pub fn sprint_steps(steps: usize, after: Option<String>) -> Result<String> {
    let movement = |sprinting: bool| -> Result<String> {
        let mut out = Vec::new();
        proto::ClientMovement {
            movement_states: Some(proto::MovementStates {
                idle: !sprinting,
                horizontal_idle: !sprinting,
                sprinting,
                on_ground: true,
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode(&mut out)?;
        Ok(out.iter().map(|b| format!("{b:02x}")).collect())
    };
    let mut s = "wait;".repeat(16);
    s += &format!("108:{};", movement(true)?);
    s += &"wait;".repeat(steps);
    s += &format!("108:{}", movement(false)?);
    if let Some(a) = after {
        s += &format!(";{a}");
    }
    Ok(s)
}

/// What the probe does besides listening.
#[derive(Default)]
pub struct Options {
    /// A script to run once in the world (`docs/probe.md`).
    pub script: Option<PathBuf>,
    /// Script steps given inline, separated by `;` or new lines.
    pub steps: Option<String>,
    pub name: Option<String>,
    /// The player's id, to come back as the same player (random
    /// otherwise).
    pub uuid: Option<String>,
    /// Chat lines to send once in the world (`;` separates lines).
    pub chat: Option<String>,
    /// Packets to send after the chat lines: `id:hex;id:hex`.
    pub send: Option<String>,
    /// Then walk (teleport) to `x y z`.
    pub goto: Option<String>,
    /// And look `yaw pitch` (radians).
    pub look: Option<String>,
    /// Then use the block at `x y z` (a `Use` interaction chain).
    pub use_block: Option<String>,
    /// Packets to send after that: `id:hex;id:hex`.
    pub after: Option<String>,
    /// A folder of recorded client packets (`--record`): its interaction
    /// chains are sent again once in the world, moved to the block under the
    /// probe's spawn, to see how a server answers them.
    pub interactions: Option<PathBuf>,
    /// Root interaction ids to translate in replayed chains (`from to` per
    /// line): two servers can number root interactions differently.
    pub root_map: Option<PathBuf>,
    /// Seconds to keep listening once in the world (20 by default), or
    /// after the script ends (3 by default).
    pub listen: Option<u64>,
    /// The view radius, in blocks, sent at the end of setup (224 by
    /// default, as the game's client).
    pub view: Option<i32>,
}

/// Translates a chain's root interaction ids (and its forks').
pub(crate) fn remap_roots(
    c: &mut proto::SyncInteractionChain,
    map: &std::collections::HashMap<i32, i32>,
) {
    let f = |v: &mut i32| {
        if let Some(n) = map.get(v) {
            *v = *n;
        }
    };
    f(&mut c.override_root_interaction);
    for s in c.interaction_data.iter_mut().flatten().flatten() {
        f(&mut s.root_interaction);
        f(&mut s.entered_root_interaction);
    }
    for k in c.new_forks.iter_mut().flatten() {
        remap_roots(k, map);
    }
}

/// The interaction chains of a recording, in order, with the time each
/// was received (milliseconds; when the recording has it).
pub(crate) fn recorded_chains(
    dir: &std::path::Path,
) -> Result<Vec<(Option<u64>, proto::SyncInteractionChains)>> {
    let mut times: std::collections::HashMap<u32, u64> = Default::default();
    if let Ok(index) = std::fs::read_to_string(dir.join("index.tsv")) {
        for l in index.lines() {
            let w: Vec<&str> = l.split('\t').collect();
            if let (Some(seq), Some(ms)) = (w.first(), w.get(5))
                && let (Ok(seq), Ok(ms)) = (seq.parse(), ms.parse())
            {
                times.insert(seq, ms);
            }
        }
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().contains("-290-"))
        .collect();
    files.sort();
    files
        .iter()
        .map(|f| {
            let seq = f
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.split('-').next())
                .and_then(|n| n.parse::<u32>().ok());
            let at = seq.and_then(|s| times.get(&s).copied());
            Ok((
                at,
                proto::SyncInteractionChains::decode(&std::fs::read(f)?, 0)?.0,
            ))
        })
        .collect()
}

/// Moves every block position of a chain (and its forks) by `d`.
pub(crate) fn shift(c: &mut proto::SyncInteractionChain, d: (i32, i32, i32)) {
    let mv = |p: &mut proto::BlockPosition| {
        p.x += d.0;
        p.y += d.1;
        p.z += d.2;
    };
    if let Some(p) = c.data.as_mut().and_then(|x| x.block_position.as_mut()) {
        mv(p);
    }
    for s in c.interaction_data.iter_mut().flatten().flatten() {
        if let Some(p) = s.block_position.as_mut() {
            mv(p);
        }
    }
    for f in c.new_forks.iter_mut().flatten() {
        shift(f, d);
    }
}

pub async fn run(upstream: SocketAddr, capture: PathBuf, opts: Options) -> Result<()> {
    // The script is read first, so a mistake in it costs no connection.
    let mut text = match &opts.script {
        Some(p) => {
            std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?
        }
        None => String::new(),
    };
    if let Some(s) = &opts.steps {
        text += "\n";
        text += &s.replace(';', "\n");
    }
    let mut lines = (opts.script.is_some() || opts.steps.is_some())
        .then(|| script::parse(&text))
        .transpose()?;
    let scripted = lines.is_some();
    tokio::fs::create_dir_all(&capture).await?;
    let st = Arc::new(std::sync::Mutex::new(state::State::new()));
    // When to stop listening: set at the end of setup, or when the script
    // is done.
    let deadline = Arc::new(std::sync::Mutex::new(None::<tokio::time::Instant>));
    let outcome = Arc::new(std::sync::Mutex::new(
        None::<Result<Vec<serde_json::Value>>>,
    ));
    let rec = Arc::new(Mutex::new(Recorder {
        dir: capture.clone(),
        seq: 0,
        index: Vec::new(),
        start: std::time::Instant::now(),
    }));
    let mut ep = quinn::Endpoint::client("0.0.0.0:0".parse()?)?;
    ep.set_default_client_config(tls::client_config()?);
    let conn = ep
        .connect(upstream, "localhost")?
        .await
        .context("connecting")?;
    let (mut send_stream, mut recv) = conn.open_bi().await?;
    // One task writes the game stream, so sending (a slow replay of
    // interactions, say) never stops the reading below.
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    tokio::spawn(async move {
        while let Some(w) = out_rx.recv().await {
            if send_stream.write_all(&w).await.is_err() {
                break;
            }
        }
    });

    // Streams the server opens (Chunks, WorldMap) are recorded as they come.
    {
        let (conn, rec, st) = (conn.clone(), rec.clone(), st.clone());
        tokio::spawn(async move {
            let mut n = 0;
            while let Ok(mut s) = conn.accept_uni().await {
                n += 1;
                let (rec, tag, st) = (rec.clone(), format!("uni{n}"), st.clone());
                tokio::spawn(async move {
                    let mut dec = FrameDecoder::new(false);
                    let mut buf = vec![0u8; 256 * 1024];
                    while let Ok(Some(k)) = s.read(&mut buf).await {
                        dec.push(&buf[..k]);
                        loop {
                            match dec.next() {
                                Ok(Some(f)) => {
                                    st.lock().unwrap().observe(&f);
                                    let _ = Recorder::save(&rec, &tag, &f).await;
                                }
                                Ok(None) => break,
                                Err(e) => {
                                    warn!("[{tag}] cannot decode: {e}");
                                    return;
                                }
                            }
                        }
                    }
                });
            }
        });
    }

    let mut wire = Vec::new();
    ConnectOut {
        client_version: "0.7.7".into(),
        client_type: ClientType::Game,
        identity_token: None,
        language: "en-US".into(),
    }
    .write_frame(&mut wire)?;
    let _ = out_tx.send(wire.clone());

    let mut dec = FrameDecoder::new(false);
    let mut buf = vec![0u8; 256 * 1024];
    let mut heard = tokio::time::Instant::now();
    let mut client_id: Option<i32> = None;
    let mut chains = match &opts.interactions {
        Some(d) => recorded_chains(d)?,
        None => Vec::new(),
    };
    if let Some(p) = &opts.root_map {
        let map: std::collections::HashMap<i32, i32> = std::fs::read_to_string(p)?
            .lines()
            .filter_map(|l| {
                let mut w = l.split_whitespace();
                Some((w.next()?.parse().ok()?, w.next()?.parse().ok()?))
            })
            .collect();
        for (_, m) in &mut chains {
            for c in &mut m.updates {
                remap_roots(c, &map);
            }
        }
    }
    loop {
        let f = loop {
            if let Some(f) = dec.next()? {
                break Some(f);
            }
            let end = *deadline.lock().unwrap();
            let now = tokio::time::Instant::now();
            if end.is_some_and(|d| now >= d) {
                break None;
            }
            // Short reads, so a deadline set by the script is seen soon.
            match tokio::time::timeout(Duration::from_millis(250), recv.read(&mut buf)).await {
                Ok(r) => {
                    let Some(n) = r? else {
                        warn!("server closed the stream");
                        break None;
                    };
                    dec.push(&buf[..n]);
                    heard = now;
                }
                Err(_) if now - heard > Duration::from_secs(120) => bail!("server went quiet"),
                Err(_) => {}
            }
        };
        let Some(f) = f else { break };
        st.lock().unwrap().observe(&f);
        Recorder::save(&rec, "game", &f).await?;

        let mut wire = Vec::new();
        match f.id {
            364 => InsecurePlayerOptionsOut {
                uuid: opts
                    .uuid
                    .as_deref()
                    .and_then(|u| Uuid::parse_str(u).ok())
                    .unwrap_or_else(Uuid::new_v4),
                username: opts.name.clone().unwrap_or_else(|| "AerieProbe".into()),
            }
            .write_frame(&mut wire)?,
            20 => RequestAssetsOut { assets: Vec::new() }.write_frame(&mut wire)?,
            2 => {
                warn!("server disconnected the probe");
                break;
            }
            22 => {
                // Finish setup the way the client does: view radius, then SetupFinalize.
                frame::encode(32, &opts.view.unwrap_or(224).to_le_bytes(), &mut wire)?;
                frame::encode(33, &[], &mut wire)?;
                if !scripted {
                    *deadline.lock().unwrap() = Some(
                        tokio::time::Instant::now()
                            + opts.listen.map_or(JOIN_LISTEN, Duration::from_secs),
                    );
                }
            }
            3 if f.payload.len() >= 16 => {
                // Answer a ping as a client does, once per kind: raw as it
                // arrives, direct when the game reads it, tick at the next
                // game tick (a recorded client: direct 10 to 20 ms after
                // raw, tick 50 to 140 ms after). A server measures each
                // kind from its own send time and expects every kind for
                // every ping, in order.
                let pong = |kind: u8| -> Result<Vec<u8>> {
                    let mut p = f.payload[..16].to_vec();
                    p.push(kind);
                    p.extend_from_slice(&0i16.to_le_bytes());
                    let mut w = Vec::new();
                    frame::encode(4, &p, &mut w)?;
                    Ok(w)
                };
                wire.extend(pong(0)?);
                let (direct, tick) = (pong(1)?, pong(2)?);
                let tx = out_tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(15)).await;
                    let _ = tx.send(direct);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    let _ = tx.send(tick);
                });
            }
            104 => {
                // JoinWorld: ready for chunks now, ready for gameplay a
                // moment later, as a client that loads the world first (the
                // official server only starts waiting for it once the spawn
                // chunk is loaded; a ready sent before that is lost and it
                // then takes the client for not ready for 10 s).
                frame::encode(105, &[0b01], &mut wire)?;
                {
                    let tx = out_tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(1500)).await;
                        let mut w = Vec::new();
                        if frame::encode(105, &[0b10], &mut w).is_ok() {
                            let _ = tx.send(w);
                        }
                    });
                }
                if let Some(lines) = lines.take() {
                    let run = script::Run {
                        state: st.clone(),
                        out: out_tx.clone(),
                        capture: capture.clone(),
                    };
                    let (deadline, outcome) = (deadline.clone(), outcome.clone());
                    let tail = Duration::from_secs(opts.listen.unwrap_or(3));
                    tokio::spawn(async move {
                        // In the world for the server: ready for gameplay
                        // (sent after 1.5 s) and the spawn teleport confirmed.
                        let start = tokio::time::Instant::now();
                        while run.state.lock().unwrap().teleports == 0
                            && start.elapsed() < Duration::from_secs(10)
                        {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        tokio::time::sleep_until(start + Duration::from_secs(3)).await;
                        let r = run.run(lines).await;
                        if let Err(e) = &r {
                            warn!("script stopped: {e:#}");
                        }
                        *outcome.lock().unwrap() = Some(r);
                        *deadline.lock().unwrap() = Some(tokio::time::Instant::now() + tail);
                    });
                }
                // Unless replaying interactions (which must not move the
                // probe) or scripted: a position, then the chat lines, so a
                // server can be tested past the join.
                if opts.interactions.is_none() && !scripted {
                    let mut payload = Vec::new();
                    proto::ClientMovement {
                        absolute_position: Some(proto::Position {
                            x: 1.5,
                            y: 80.0,
                            z: -3.0,
                        }),
                        ..Default::default()
                    }
                    .encode(&mut payload)?;
                    frame::encode(108, &payload, &mut wire)?;
                }
                // Chat lines and extra packets once the server has put the
                // player in the world (it drops them before), one by one.
                let mut later = Vec::new();
                // Where it looks (before anything that depends on it).
                if let Some(l) = &opts.look {
                    let v: Vec<f32> = l
                        .split_whitespace()
                        .filter_map(|x| x.parse().ok())
                        .collect();
                    if let [yaw, pitch] = v[..] {
                        let d = proto::Direction {
                            yaw,
                            pitch,
                            roll: 0.0,
                        };
                        let mut payload = Vec::new();
                        proto::ClientMovement {
                            look_orientation: Some(d.clone()),
                            body_orientation: Some(proto::Direction { pitch: 0.0, ..d }),
                            ..Default::default()
                        }
                        .encode(&mut payload)?;
                        let mut w = Vec::new();
                        frame::encode(108, &payload, &mut w)?;
                        // After the client said it is ready for gameplay:
                        // a server ignores movement before that.
                        later.extend([Vec::new(), Vec::new(), Vec::new()]);
                        later.push(w);
                    }
                }
                // Going somewhere comes first, so that what the lines do
                // happens around the player.
                if let Some(g) = &opts.goto {
                    let v: Vec<f64> = g
                        .split_whitespace()
                        .filter_map(|x| x.parse().ok())
                        .collect();
                    if let [x, y, z] = v[..] {
                        let mut payload = Vec::new();
                        proto::ClientMovement {
                            absolute_position: Some(proto::Position { x, y, z }),
                            ..Default::default()
                        }
                        .encode(&mut payload)?;
                        let mut w = Vec::new();
                        frame::encode(108, &payload, &mut w)?;
                        later.push(w);
                    }
                }
                for line in opts.chat.iter().flat_map(|c| c.split(';')) {
                    let mut payload = Vec::new();
                    proto::ChatMessage {
                        message: Some(line.trim().to_owned()),
                    }
                    .encode(&mut payload)?;
                    let mut w = Vec::new();
                    frame::encode(211, &payload, &mut w)?;
                    later.push(w);
                }
                for p in opts.send.iter().flat_map(|c| c.split(';')) {
                    let Some((id, hex)) = p.trim().split_once(':') else {
                        continue;
                    };
                    let bytes: Vec<u8> = (0..hex.len() / 2)
                        .filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
                        .collect();
                    let mut w = Vec::new();
                    frame::encode(id.parse()?, &bytes, &mut w)?;
                    later.push(w);
                }
                if let Some(b) = &opts.use_block {
                    let v: Vec<i32> = b
                        .split_whitespace()
                        .filter_map(|x| x.parse().ok())
                        .collect();
                    if let [x, y, z] = v[..] {
                        let chain = proto::SyncInteractionChain {
                            initial: true,
                            interaction_type: proto::InteractionType::USE,
                            chain_id: 1,
                            active_hotbar_slot: 0,
                            active_utility_slot: -1,
                            active_tools_slot: -1,
                            override_root_interaction: i32::MIN,
                            equip_slot: -1,
                            operation_base_index: 0,
                            state: proto::InteractionState::NOT_FINISHED,
                            data: Some(proto::InteractionChainData {
                                entity_id: -1,
                                block_position: Some(proto::BlockPosition { x, y, z }),
                                target_slot: i32::MIN,
                                ..Default::default()
                            }),
                            ..Default::default()
                        };
                        let mut payload = Vec::new();
                        proto::SyncInteractionChains {
                            updates: vec![chain],
                        }
                        .encode(&mut payload)?;
                        let mut w = Vec::new();
                        frame::encode(290, &payload, &mut w)?;
                        later.push(w);
                    }
                }
                // `;` between steps (a pause each), `,` inside a step: sent
                // together, as a client sends the packets of one chain.
                for p in opts.after.iter().flat_map(|c| c.split(';')) {
                    if p.trim() == "wait" {
                        // Nothing sent: one more pause.
                        later.push(Vec::new());
                        continue;
                    }
                    let mut w = Vec::new();
                    for q in p.split(',') {
                        let Some((id, hex)) = q.trim().split_once(':') else {
                            continue;
                        };
                        let bytes: Vec<u8> = (0..hex.len() / 2)
                            .filter_map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).ok())
                            .collect();
                        frame::encode(id.parse()?, &bytes, &mut w)?;
                    }
                    later.push(w);
                }
                if !later.is_empty() {
                    let tx = out_tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(4)).await;
                        for w in later {
                            if !w.is_empty() && tx.send(w).is_err() {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(700)).await;
                        }
                    });
                }
            }
            109 => {
                // Confirm a teleport, as a client does: until then a
                // server ignores the player's movement and look.
                if let Ok((t, _)) = proto::ClientTeleport::decode(&f.payload, 0) {
                    let mut payload = Vec::new();
                    proto::ClientMovement {
                        teleport_ack: Some(proto::TeleportAck {
                            teleport_id: t.teleport_id,
                        }),
                        absolute_position: t.model_transform.position.clone(),
                        ..Default::default()
                    }
                    .encode(&mut payload)?;
                    let mut w = Vec::new();
                    frame::encode(108, &payload, &mut w)?;
                    let _ = out_tx.send(w);
                }
            }
            100 => {
                client_id = proto::SetClientId::decode(&f.payload, 0)
                    .ok()
                    .map(|(c, _)| c.client_id);
                if !chains.is_empty() {
                    // The interactions take a while: listen longer.
                    *deadline.lock().unwrap() =
                        Some(tokio::time::Instant::now() + Duration::from_secs(90));
                }
            }
            161 if !chains.is_empty() => {
                // Our own entity's position: replay the chains on the block under it.
                let at = proto::EntityUpdates::decode(&f.payload, 0)
                    .ok()
                    .and_then(|(u, _)| {
                        u.updates?
                            .into_iter()
                            .find(|e| Some(e.network_id) == client_id)?
                            .updates?
                            .into_iter()
                            .find_map(|c| match c {
                                proto::ComponentUpdate::TransformUpdate(t) => t.transform.position,
                                _ => None,
                            })
                    });
                if let Some(p) = at {
                    let target = (
                        p.x.floor() as i32,
                        p.y.floor() as i32 - 1,
                        p.z.floor() as i32,
                    );
                    let first = chains
                        .iter()
                        .flat_map(|m| &m.1.updates)
                        .find_map(|c| c.data.as_ref()?.block_position.clone());
                    if let Some(first) = first {
                        let d = (target.0 - first.x, target.1 - first.y, target.2 - first.z);
                        info!(
                            "replaying {} interaction packets at {target:?}",
                            chains.len()
                        );
                        let list = std::mem::take(&mut chains);
                        let tx = out_tx.clone();
                        // Chat lines (a game mode, say) go first.
                        let wait = if opts.chat.is_some() { 8 } else { 0 };
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_secs(wait)).await;
                            let mut last: Option<u64> = None;
                            for (at, mut m) in list {
                                // The recorded pace when known.
                                if let (Some(a), Some(l)) = (at, last) {
                                    tokio::time::sleep(Duration::from_millis(a.saturating_sub(l)))
                                        .await;
                                }
                                last = at.or(last);
                                for c in &mut m.updates {
                                    shift(c, d);
                                }
                                let mut payload = Vec::new();
                                let mut w = Vec::new();
                                if m.encode(&mut payload).is_err()
                                    || frame::encode(290, &payload, &mut w).is_err()
                                    || tx.send(w).is_err()
                                {
                                    break;
                                }
                                if at.is_none() {
                                    tokio::time::sleep(Duration::from_millis(60)).await;
                                }
                            }
                        });
                    }
                }
            }
            210 => {
                if let Ok((m, _)) = proto::ServerMessage::decode(&f.payload, 0) {
                    let text = m.message.and_then(|m| m.raw_text.or(m.message_id));
                    info!("chat: {}", text.unwrap_or_default());
                }
            }
            _ => {}
        }
        if !wire.is_empty() {
            let _ = out_tx.send(wire);
        }
    }
    let r = rec.lock().await;
    info!("captured {} packets into {}", r.seq, capture.display());
    conn.close(0u32.into(), b"");
    // The report: the player's state, and how the script went.
    let outcome = outcome.lock().unwrap().take();
    let s = st.lock().unwrap();
    let mut report = s.report();
    let mut failed = 0;
    if scripted {
        match &outcome {
            Some(Ok(checks)) => {
                failed = checks.iter().filter(|c| c["ok"] == false).count();
                report["script"] = serde_json::json!({"finished": true, "checks": checks});
            }
            Some(Err(e)) => {
                report["script"] =
                    serde_json::json!({"finished": false, "error": format!("{e:#}")});
            }
            None => {
                report["script"] =
                    serde_json::json!({"finished": false, "error": "connection ended first"})
            }
        }
    }
    std::fs::write(
        capture.join("state.json"),
        serde_json::to_string_pretty(&report)?,
    )?;
    // This server's root interaction ids by name, for `replay … roots`.
    let roots: String = s
        .reg
        .roots
        .iter()
        .map(|(i, n)| format!("{i}\t{n}\n"))
        .collect();
    std::fs::write(capture.join("roots.tsv"), roots)?;
    info!("state written to {}", capture.join("state.json").display());
    match outcome {
        _ if !scripted => Ok(()),
        Some(Ok(_)) if failed == 0 => Ok(()),
        Some(Ok(_)) => bail!("{failed} script checks failed (state.json has them)"),
        Some(Err(e)) => Err(e.context("script")),
        None => bail!("the connection ended before the script did"),
    }
}

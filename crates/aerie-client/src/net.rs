//! The connection to a server: QUIC, the login and join steps the probe does
//! (`aerie-server/src/probe.rs`), then what the world needs from the streams.
//! It runs on a thread of its own and talks to the app through two channels.

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use aerie_protocol::client::{ConnectOut, InsecurePlayerOptionsOut, RequestAssetsOut};
use aerie_protocol::packets::{ClientType, Outgoing};
use aerie_protocol::wire::Wire;
use aerie_protocol::{FrameDecoder, frame, proto};
use anyhow::{Context, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{
    CryptoProvider, WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use uuid::Uuid;

/// What the connection tells the app.
pub enum Event {
    /// The block types the server defines (`UpdateBlockTypes`).
    BlockTypes(proto::UpdateBlockTypes),
    /// One 32x32x32 section of blocks.
    Chunk(proto::SetChunk),
    /// A whole column of sections left the view.
    UnloadColumn { x: i32, z: i32 },
    /// One section left the view.
    UnloadSection { x: i32, y: i32, z: i32 },
    /// Sections and columns left the view (`UnloadChunks`): sections as
    /// (x, y, z), columns as (x, z).
    Unload {
        sections: Vec<(i32, i32, i32)>,
        columns: Vec<(i32, i32)>,
    },
    /// A column's biome colours (`SetColumn`), before its sections.
    Column { x: i32, z: i32, tints: Vec<u32> },
    /// Everything left the view.
    Clear,
    /// One block changed.
    SetBlock(proto::ServerSetBlock),
    /// Blocks of one section changed.
    SetBlocks(proto::ServerSetBlocks),
    /// The fluid types (`UpdateFluids`).
    FluidTypes(proto::UpdateFluids),
    /// The fluids' effects (`UpdateFluidFX`): the fog inside them.
    FluidEffects(proto::UpdateFluidFX),
    /// The environment types (`UpdateEnvironments`): their water tints.
    EnvTypes(proto::UpdateEnvironments),
    /// One section's fluids.
    Fluids(proto::SetFluids),
    /// One section's environments.
    SectionEnvs(proto::SetChunkEnvironments),
    /// One fluid cell changed.
    SetFluid(proto::ServerSetFluid),
    /// Fluid cells of one section changed.
    SetFluids(proto::ServerSetFluids),
    /// The server put the player somewhere (the spawn, a correction): where
    /// the feet are, and the look (yaw, pitch) when it set one.
    Teleport([f64; 3], Option<(f32, f32)>),
    /// A particle registry or effect, decoded here (`particles`).
    Fx(crate::particles::Incoming),
    /// A packet the game itself reads (`play`): its id and payload.
    Packet(u32, Vec<u8>),
    /// The server is done with the join: chunks follow.
    Joined,
    /// The connection ended.
    Closed(String),
}

/// Where the player is, as the connection reports it to the server: the
/// feet, the look, and what the body is doing (spec 32).
#[derive(Clone, Debug, Default)]
pub struct Pose {
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub states: proto::MovementStates,
    /// The game sends the movement itself, from its tick (spec client-17):
    /// the connection then sends none.
    pub by_game: bool,
}

/// Packets the game reads itself, passed on as they come (`Event::Packet`).
const GAME_PACKETS: &[u32] = &[
    40,  // UpdateBlockTypes (also as `BlockTypes`)
    41,  // UpdateBlockHitboxes
    45,  // UpdateBlockBreakingDecals
    117, // UpdateBlockDamages
    144, // UpdateBlockDamage
    54,  // UpdateItems
    59,  // UpdateResourceTypes
    60,  // UpdateRecipes
    66,  // UpdateInteractions
    67,  // UpdateRootInteractions
    68,  // UpdateUnarmedInteractions
    72,  // UpdateEntityStatTypes
    100, // SetClientId
    101, // SetGameMode
    110, // UpdateMovementSettings (auto-jump)
    170, // UpdatePlayerInventory
    145, // UpdateTimeSettings
    146, // UpdateTime
    47,  // UpdateWeathers
    52,  // UpdateItemPlayerAnimations
    149, // UpdateWeather
    161, // EntityUpdates (the player's own stats)
    177, // SetActiveSlot
    65,  // UpdateSoundEvents
    80,  // UpdateAudioCategories
    154, // PlaySoundEvent2D
    155, // PlaySoundEvent3D
    156, // PlaySoundEventEntity
    362, // PlaySoundEventLocalPlayer
    200, // OpenWindow
    201, // UpdateWindow
    202, // CloseWindow
    210, // ServerMessage
    216, // SetPage
    218, // CustomPage
    228, // UpdateKnownRecipes
    290, // SyncInteractionChains
];

/// Where the game's own packets to the server go (framed, ready to write).
pub type Outbox = tokio::sync::mpsc::UnboundedSender<Vec<u8>>;

/// One packet, framed.
pub fn packet<T: Wire>(id: u32, m: &T) -> Result<Vec<u8>> {
    let mut payload = Vec::new();
    m.encode(&mut payload)?;
    let mut w = Vec::new();
    frame::encode(id, &payload, &mut w)?;
    Ok(w)
}

pub struct Options {
    pub server: SocketAddr,
    pub name: String,
    /// The player's id (the signed-in account's; a new one each time without).
    pub uuid: Option<Uuid>,
    pub view_radius: i32,
}

/// Starts the connection on its own thread: what it says, and where the
/// game's packets to the server go.
pub fn start(opts: Options, pose: Arc<Mutex<Pose>>) -> (mpsc::Receiver<Event>, Outbox) {
    let (tx, rx) = mpsc::channel();
    let (out_tx, out_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
    let outbox = out_tx.clone();
    std::thread::Builder::new()
        .name("net".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("tokio runtime");
            let r = rt.block_on(session(opts, pose, tx.clone(), (out_tx, out_rx)));
            let why = match r {
                Ok(()) => "the server closed the connection".to_owned(),
                Err(e) => format!("{e:#}"),
            };
            let _ = tx.send(Event::Closed(why));
        })
        .expect("net thread");
    (rx, outbox)
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// QUIC client config: ALPN of the protocol, a throw-away client certificate
/// (the server asks for one), and any server certificate (a server made its
/// own: the login binds nothing to it in the insecure mode the client uses).
fn client_config() -> Result<quinn::ClientConfig> {
    let p = provider();
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".into()])?;
    let key: PrivateKeyDer<'static> = PrivatePkcs8KeyDer::from(ck.key_pair.serialize_der()).into();
    let mut tls = rustls::ClientConfig::builder_with_provider(p.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyServer(p.signature_verification_algorithms)))
        .with_client_auth_cert(vec![ck.cert.der().clone()], key)?;
    tls.alpn_protocols = vec![aerie_protocol::version::ALPN.to_vec()];
    let mut cfg = quinn::ClientConfig::new(Arc::new(
        quinn::crypto::rustls::QuicClientConfig::try_from(tls)?,
    ));
    let mut t = quinn::TransportConfig::default();
    t.max_concurrent_uni_streams(8u32.into());
    t.max_idle_timeout(Some(Duration::from_secs(60).try_into()?));
    t.keep_alive_interval(Some(Duration::from_secs(10)));
    cfg.transport_config(Arc::new(t));
    Ok(cfg)
}

#[derive(Debug)]
struct AnyServer(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for AnyServer {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.0)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.0)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

fn movement(pose: &Pose) -> Result<Vec<u8>> {
    let d = proto::Direction {
        yaw: pose.yaw,
        pitch: pose.pitch,
        roll: 0.0,
    };
    packet(
        108,
        &proto::ClientMovement {
            movement_states: Some(pose.states.clone()),
            absolute_position: Some(proto::Position {
                x: pose.pos[0],
                y: pose.pos[1],
                z: pose.pos[2],
            }),
            look_orientation: Some(d.clone()),
            body_orientation: Some(proto::Direction { pitch: 0.0, ..d }),
            ..Default::default()
        },
    )
}

type Out = (
    tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
    tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
);

async fn session(
    opts: Options,
    pose: Arc<Mutex<Pose>>,
    ev: mpsc::Sender<Event>,
    (out_tx, mut out_rx): Out,
) -> Result<()> {
    let mut ep = quinn::Endpoint::client("0.0.0.0:0".parse()?)?;
    ep.set_default_client_config(client_config()?);
    let conn = ep
        .connect(opts.server, "localhost")?
        .await
        .context("connecting")?;
    let (mut send_stream, mut recv) = conn.open_bi().await?;
    tokio::spawn(async move {
        while let Some(w) = out_rx.recv().await {
            if send_stream.write_all(&w).await.is_err() {
                break;
            }
        }
    });

    // The Chunks stream (and the map's) is opened by the server.
    {
        let (conn, ev) = (conn.clone(), ev.clone());
        tokio::spawn(async move {
            while let Ok(mut s) = conn.accept_uni().await {
                let ev = ev.clone();
                tokio::spawn(async move {
                    let mut dec = FrameDecoder::new(false);
                    let mut buf = vec![0u8; 256 * 1024];
                    while let Ok(Some(k)) = s.read(&mut buf).await {
                        dec.push(&buf[..k]);
                        loop {
                            match dec.next() {
                                Ok(Some(f)) => {
                                    // Game packets come this way too (block
                                    // damage, fluids): passed on like the rest.
                                    let e = if GAME_PACKETS.contains(&f.id) {
                                        Some(Event::Packet(f.id, f.payload.clone()))
                                    } else if crate::particles::Incoming::IDS.contains(&f.id) {
                                        crate::particles::Incoming::decode(f.id, &f.payload)
                                            .map(Event::Fx)
                                    } else {
                                        chunk_event(f.id, &f.payload)
                                    };
                                    if let Some(e) = e
                                        && ev.send(e).is_err()
                                    {
                                        return;
                                    }
                                }
                                Ok(None) => break,
                                Err(e) => {
                                    log::warn!("cannot decode a chunk frame: {e}");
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
    let _ = out_tx.send(wire);

    let uuid = opts.uuid.unwrap_or_else(Uuid::new_v4);
    let mut dec = FrameDecoder::new(false);
    let mut buf = vec![0u8; 256 * 1024];
    let mut mover_started = false;
    loop {
        let n = match recv.read(&mut buf).await? {
            Some(n) => n,
            None => return Ok(()),
        };
        dec.push(&buf[..n]);
        while let Some(f) = dec.next()? {
            let mut wire = Vec::new();
            match f.id {
                364 => InsecurePlayerOptionsOut {
                    uuid,
                    username: opts.name.clone(),
                }
                .write_frame(&mut wire)?,
                20 => RequestAssetsOut { assets: Vec::new() }.write_frame(&mut wire)?,
                2 => anyhow::bail!("the server disconnected the client"),
                22 => {
                    // Finish setup: how far the client wants to see, then done.
                    frame::encode(32, &opts.view_radius.to_le_bytes(), &mut wire)?;
                    frame::encode(33, &[], &mut wire)?;
                }
                3 if f.payload.len() >= 16 => {
                    // A ping is answered in three kinds, as a client does.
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
                40 => {
                    if let Ok((b, _)) = proto::UpdateBlockTypes::decode(&f.payload, 0) {
                        let _ = ev.send(Event::BlockTypes(b));
                    }
                    let _ = ev.send(Event::Packet(40, f.payload.clone()));
                }
                104 => {
                    // Ready for chunks now, for gameplay a moment later
                    // (the official server ignores movement before that).
                    frame::encode(105, &[0b01], &mut wire)?;
                    let tx = out_tx.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(1500)).await;
                        let mut w = Vec::new();
                        if frame::encode(105, &[0b10], &mut w).is_ok() {
                            let _ = tx.send(w);
                        }
                    });
                    let _ = ev.send(Event::Joined);
                    if !mover_started {
                        mover_started = true;
                        // From then on the server hears where the player is, so
                        // the chunks it sends are the ones around it. A report
                        // that changes nothing is sent less often.
                        let (tx, pose) = (out_tx.clone(), pose.clone());
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_secs(3)).await;
                            let mut last: Option<Vec<u8>> = None;
                            let mut quiet = 0;
                            loop {
                                let p = pose.lock().unwrap().clone();
                                if p.by_game {
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                    continue;
                                }
                                let Ok(w) = movement(&p) else { break };
                                quiet += 1;
                                if last.as_ref() != Some(&w) || quiet >= 10 {
                                    quiet = 0;
                                    last = Some(w.clone());
                                    if tx.send(w).is_err() {
                                        break;
                                    }
                                }
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        });
                    }
                }
                109 => {
                    // Confirm a teleport: until then a server ignores movement.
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
                        frame::encode(108, &payload, &mut wire)?;
                        if let Some(p) = t.model_transform.position {
                            // Reported from here on, before the game takes it in.
                            pose.lock().unwrap().pos = [p.x, p.y, p.z];
                            let look = t
                                .model_transform
                                .look_orientation
                                .as_ref()
                                .map(|d| (d.yaw, d.pitch));
                            let _ = ev.send(Event::Teleport([p.x, p.y, p.z], look));
                        }
                    }
                }
                id if crate::particles::Incoming::IDS.contains(&id) => {
                    if let Some(m) = crate::particles::Incoming::decode(id, &f.payload) {
                        let _ = ev.send(Event::Fx(m));
                    }
                }
                id if GAME_PACKETS.contains(&id) => {
                    let _ = ev.send(Event::Packet(id, f.payload.clone()));
                }
                id => {
                    if let Some(e) = chunk_event(id, &f.payload)
                        && ev.send(e).is_err()
                    {
                        return Ok(());
                    }
                }
            }
            if !wire.is_empty() {
                let _ = out_tx.send(wire);
            }
        }
    }
}

/// The chunk packets (they come on the Chunks stream) and the registries
/// the world is drawn with.
fn chunk_event(id: u32, payload: &[u8]) -> Option<Event> {
    match id {
        61 => proto::UpdateEnvironments::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::EnvTypes(c)),
        63 => proto::UpdateFluidFX::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::FluidEffects(c)),
        83 => proto::UpdateFluids::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::FluidTypes(c)),
        134 => proto::SetChunkEnvironments::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::SectionEnvs(c)),
        136 => proto::SetFluids::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::Fluids(c)),
        142 => proto::ServerSetFluid::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::SetFluid(c)),
        143 => proto::ServerSetFluids::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::SetFluids(c)),
        131 => proto::SetChunk::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::Chunk(c)),
        135 => proto::UnloadChunk::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::UnloadColumn {
                x: c.chunk_x,
                z: c.chunk_z,
            }),
        137 => proto::UnloadSection::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::UnloadSection {
                x: c.x,
                y: c.y,
                z: c.z,
            }),
        182 => proto::UnloadChunks::decode(payload, 0).ok().map(|(c, _)| {
            let s = c.sections.unwrap_or_default();
            let k = c.columns.unwrap_or_default();
            Event::Unload {
                sections: s.chunks_exact(3).map(|v| (v[0], v[1], v[2])).collect(),
                columns: k.chunks_exact(2).map(|v| (v[0], v[1])).collect(),
            }
        }),
        138 => proto::SetColumn::decode(payload, 0)
            .ok()
            .and_then(|(c, _)| {
                let bytes: Vec<u8> = c.tintmap.iter().map(|b| *b as u8).collect();
                Some(Event::Column {
                    x: c.x,
                    z: c.z,
                    tints: crate::world::tintmap(&bytes)?,
                })
            }),
        139 => Some(Event::Clear),
        140 => proto::ServerSetBlock::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::SetBlock(c)),
        141 => proto::ServerSetBlocks::decode(payload, 0)
            .ok()
            .map(|(c, _)| Event::SetBlocks(c)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unload_chunks_lists_sections_then_columns() {
        let m = proto::UnloadChunks {
            sections: Some(vec![1, 2, 3, -4, 0, 5]),
            columns: Some(vec![7, -8]),
        };
        let mut b = Vec::new();
        m.encode(&mut b).unwrap();
        let Some(Event::Unload { sections, columns }) = chunk_event(182, &b) else {
            panic!("not an unload");
        };
        assert_eq!(sections, vec![(1, 2, 3), (-4, 0, 5)]);
        assert_eq!(columns, vec![(7, -8)]);
    }
}

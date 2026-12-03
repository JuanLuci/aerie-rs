//! Aerie dedicated server, as a library: `run` is the whole server (the
//! `aerie-server` program calls it; the client starts it to host a world on
//! the device it runs on).

mod account;
mod aim;
mod astar;
mod block_spawners;
mod brain;
mod cache;
/// The interaction chain runner; the client runs its own chains with it.
pub mod chains;
mod changes;
mod chunk;
mod chunkstore;
mod collision;
mod commands;
mod common;
mod config;
mod connected;
mod crafting;
mod damage;
mod effects;
mod falling;
mod fetch;
mod find;
mod fluids;
mod gamemode;
mod gameplay;
mod gather;
mod hitzone;
mod inventory;
mod items;
mod join;
mod light;
mod living;
mod login;
mod markers;
mod messages;
mod meta;
mod motions;
mod movement;
mod npc;
mod npc_ai;
mod npc_path;
mod pages;
mod perf;
mod permissions;
mod playerdata;
mod playerlist;
mod probe;
mod processing;
mod projectile;
mod proxy;
mod respawn;
mod sense;
mod spawning;
mod stats;
mod streaming;
mod support;
mod teleport;
mod terrain;
mod tls;
mod trig;
mod visibility;
mod walk;
mod weather;
mod windows;
mod world;
mod worldgen;
mod worldtime;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use anyhow::{Context, Result};
use tracing::{info, warn};

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

static LISTENING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a server started with `run` is taking connections now.
pub fn listening() -> bool {
    LISTENING.load(std::sync::atomic::Ordering::Relaxed)
}

static STAGE: std::sync::Mutex<&str> = std::sync::Mutex::new("");

/// What a server started with `run` is doing while it starts (for an app
/// hosting it to show); empty before and once it listens.
pub fn stage() -> &'static str {
    STAGE.lock().map_or("", |s| *s)
}

fn set_stage(s: &'static str) {
    if let Ok(mut g) = STAGE.lock() {
        *g = s;
    }
}

/// Runs the server (or one of its commands) with these command-line
/// arguments, until `stop` resolves (a command returns when it is done).
pub async fn run(args: Vec<String>, stop: impl std::future::Future<Output = ()>) -> Result<()> {
    let default_bind = format!("0.0.0.0:{}", aerie_protocol::version::DEFAULT_PORT);
    let bind: SocketAddr = arg(&args, "--bind")
        .unwrap_or(default_bind)
        .parse()
        .context("--bind")?;

    if let Some(d) = arg(&args, "--cache-dir") {
        cache::set_dir(PathBuf::from(d));
    }
    if args.first().map(String::as_str) == Some("worldgen") {
        return worldgen::cli(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("proxy") {
        let upstream: SocketAddr = arg(&args, "--upstream")
            .context("proxy needs --upstream")?
            .parse()?;
        let capture = PathBuf::from(arg(&args, "--capture").unwrap_or_else(|| "captures".into()));
        return proxy::run(bind, upstream, capture).await;
    }
    if args.first().map(String::as_str) == Some("probe") {
        let upstream: SocketAddr = arg(&args, "--upstream")
            .context("probe needs --upstream")?
            .parse()?;
        let capture = PathBuf::from(arg(&args, "--capture").unwrap_or_else(|| "probe".into()));
        let opts = probe::Options {
            script: arg(&args, "--script").map(PathBuf::from),
            steps: arg(&args, "--steps"),
            name: arg(&args, "--name"),
            chat: arg(&args, "--chat"),
            send: arg(&args, "--send"),
            goto: arg(&args, "--goto"),
            uuid: arg(&args, "--uuid"),
            look: arg(&args, "--look"),
            use_block: arg(&args, "--use-block"),
            after: match arg(&args, "--sprint").and_then(|s| s.parse().ok()) {
                Some(steps) => Some(probe::sprint_steps(steps, arg(&args, "--after"))?),
                None => arg(&args, "--after"),
            },
            interactions: arg(&args, "--interactions").map(PathBuf::from),
            root_map: arg(&args, "--root-map").map(PathBuf::from),
            listen: arg(&args, "--listen").and_then(|s| s.parse().ok()),
            view: arg(&args, "--view").and_then(|s| s.parse().ok()),
        };
        return probe::run(upstream, capture, opts).await;
    }

    // Before the settings file: fetching the game needs none.
    if args.first().map(String::as_str) == Some("fetch-game") {
        return fetch::run(fetch::Options {
            account: PathBuf::from(
                arg(&args, "--account").unwrap_or_else(|| "aerie-account.json".into()),
            ),
            patchline: arg(&args, "--patchline"),
            out: PathBuf::from(arg(&args, "--out").unwrap_or_else(|| "game".into())),
            list: args.iter().any(|a| a == "--list"),
            keep_package: args.iter().any(|a| a == "--keep-package"),
        })
        .await;
    }

    // The settings file (spec 25), then what the command line overrides.
    let conf = if args.first().map(String::as_str) == Some("check") {
        config::Config::default()
    } else {
        let path = PathBuf::from(arg(&args, "--config").unwrap_or_else(|| "config.json".into()));
        config::Config::load(&path)?.with_overrides(config::Overrides {
            name: arg(&args, "--name"),
            motd: arg(&args, "--motd"),
            password: arg(&args, "--password"),
            max_players: arg(&args, "--max-players")
                .map(|v| v.parse())
                .transpose()
                .context("--max-players")?,
            max_view_radius: arg(&args, "--max-view-radius")
                .map(|v| v.parse())
                .transpose()
                .context("--max-view-radius")?,
            game_mode: arg(&args, "--game-mode"),
        })?
    };
    let use_cache = !args.iter().any(|a| a == "--no-cache");
    let account_file =
        PathBuf::from(arg(&args, "--account").unwrap_or_else(|| "aerie-account.json".into()));
    if args.first().map(String::as_str) == Some("login") {
        return account::login_command(&account_file, arg(&args, "--profile")).await;
    }

    let (server_config, cert_der) = tls::server_config()?;
    let checking = args.first().map(String::as_str) == Some("check");
    // The world generator is read from here on, beside the registries and
    // the rest (`terrain::Real::start` takes it), when the terrain will be
    // the game's.
    if !checking && !args.iter().any(|a| a == "--flat" || a == "--stand-in-terrain") {
        if let Some(zip) = arg(&args, "--assets")
            .map(PathBuf::from)
            .or_else(aerie_assets::pack::Pack::default_path)
        {
            crate::terrain::prefetch(zip, seed_arg(&args));
        }
    }
    let account = if checking {
        None
    } else {
        account::ServerAccount::start(&account_file, &cert_der).await?
    };
    let replay = arg(&args, "--replay-setup")
        .map(|d| login::load_capture(std::path::Path::new(&d)))
        .transpose()?;
    set_stage("Reading the game files");
    let (mut registries, blocks, block_names, mut extras) =
        build_registries_cached(arg(&args, "--assets"), replay.as_deref(), use_cache)?;
    set_stage("Listing the game files");
    // The world's gameplay configuration (the official world setting
    // `GameplayConfig`): the default one unless `--gameplay NAME`.
    let gameplay = arg(&args, "--gameplay");
    if let Some(name) = &gameplay {
        let mut found = false;
        for base in [
            join::WORLD_GAMEPLAY,
            join::TIME_SETTINGS,
            join::MOVEMENT_SETTINGS,
            gamemode::MOVEMENT_ADVENTURE,
            join::CREATIVE_SOUND_SET,
        ] {
            let key = format!("{base}:{name}");
            if let Some(b) = extras
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(&key))
                .map(|(_, b)| b.clone())
            {
                extras.retain(|(n, _)| n != base);
                extras.push((base.to_string(), b));
                found = true;
            }
        }
        if !found {
            anyhow::bail!("--gameplay {name}: no such gameplay configuration");
        }
    }
    let player = join::PlayerParts::new(&registries, &extras);
    if let Some(which) = arg(&args, "--captured-registries") {
        let capture = replay
            .as_deref()
            .context("--captured-registries needs --replay-setup")?;
        use_captured(&mut registries, capture, &which)?;
    }
    let mut refused = check_registries(&registries);
    // WorldSettings lists the common assets; a replay run sends the
    // captured one, so only build it when it is needed or checked.
    let captured_settings = replay
        .as_deref()
        .and_then(|c| c.iter().find(|(i, _)| *i == 20).map(|(_, p)| p.clone()));
    let common_assets = if captured_settings.is_none() || checking {
        let zip = arg(&args, "--assets")
            .map(PathBuf::from)
            .or_else(aerie_assets::pack::Pack::default_path);
        match zip.map(|z| {
            let key = cache::key("assets", &z, None);
            if let Some(l) = use_cache.then(|| cache::load_assets(&key)).flatten() {
                info!("common asset list from the cache ({} assets)", l.len());
                return anyhow::Ok(l);
            }
            let l = common::list(&z)?;
            if use_cache {
                if let Err(e) = cache::save_assets(&key, &l) {
                    warn!("{e:#}");
                }
            }
            Ok(l)
        }) {
            Some(Ok(list)) => Some(list),
            Some(Err(e)) => {
                warn!("common assets not listed: {e:#}");
                None
            }
            None => None,
        }
    } else {
        None
    };
    if checking {
        if let (Some(built), Some(captured)) = (&common_assets, &captured_settings) {
            refused += common::compare(built, captured);
        }
        // The player's stats against the captured player entity.
        if let Some(c) = replay.as_deref() {
            let parts = join::PlayerParts::new(&registries, &extras);
            let stats = |p: &[u8]| -> String {
                let t = aerie_protocol::proto::debug(161, p)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                t.split("EntityStatsUpdate")
                    .nth(1)
                    .unwrap_or("")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            if let (Ok(b), Some((_, cp))) = (
                join::player_entity_packet_for_check(2, &parts),
                c.iter().find(|(i, _)| *i == 161),
            ) {
                let (sb, sc) = (stats(&b), stats(cp));
                if sb == sc {
                    info!("player stats: same as the capture");
                } else {
                    warn!(
                        "player stats differ:\n built    {}\n captured {}",
                        &sb[..sb.len().min(1500)],
                        &sc[..sc.len().min(1500)]
                    );
                }
            }
        }
        // World settings built from the assets against the captured join.
        if let Some(c) = replay.as_deref() {
            for (name, id) in [
                (join::MOVEMENT_SETTINGS, 110u32),
                (join::TIME_SETTINGS, 145),
                (join::WORLD_GAMEPLAY, 185),
            ] {
                let built = extras.iter().find(|(n, _)| n == name).map(|(_, b)| b);
                let captured = c.iter().find(|(i, _)| *i == id).map(|(_, b)| b);
                match (built, captured) {
                    (Some(b), Some(cp)) => {
                        let show = |p: &[u8]| {
                            aerie_protocol::proto::debug(id, p)
                                .ok()
                                .flatten()
                                .unwrap_or_default()
                        };
                        let (tb, tc) = (show(b), show(cp));
                        let diff: Vec<String> = tb
                            .lines()
                            .zip(tc.lines())
                            .filter(|(x, y)| x != y)
                            .map(|(x, y)| format!("built {} / captured {}", x.trim(), y.trim()))
                            .collect();
                        if diff.is_empty() {
                            info!("{name}: same as the capture");
                        } else {
                            warn!("{name}: {} lines differ: {}", diff.len(), diff.join("; "));
                        }
                    }
                    (None, _) => warn!("{name}: not built"),
                    (_, None) => info!("{name}: not in the capture"),
                }
            }
        }
    }
    if checking {
        if registries.is_empty() {
            anyhow::bail!("no registries built (pass --assets)");
        }
        if refused > 0 {
            anyhow::bail!("{refused} problems the client would refuse");
        }
        info!("all {} registries pass the check", registries.len());
        return Ok(());
    }
    let benches = extras
        .iter()
        .find(|(n, _)| n == crafting::BENCHES)
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    set_stage("Setting up the world");
    let book = crafting::Book::new(&registries, &benches);
    let consume = extras
        .iter()
        .find(|(n, _)| n == "consume")
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let lifetimes = extras
        .iter()
        .find(|(n, _)| n == items::LIFE_TABLE)
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    info!(
        "item lifetimes: {}",
        lifetimes.lines().collect::<Vec<_>>().join("; ")
    );
    let tools = extras
        .iter()
        .find(|(n, _)| n == "tools")
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    info!("{} items used up by interactions", consume.lines().count());
    let physics = extras
        .iter()
        .find(|(n, _)| n == support::TABLE)
        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let rules = support::Rules::new(&registries, &physics);
    // How fluids flow (spec 45): the fluid definitions of the assets.
    let fluid_book = {
        let zip = arg(&args, "--assets")
            .map(PathBuf::from)
            .or_else(aerie_assets::pack::Pack::default_path);
        let defs = match zip.map(|z| fluids::read_defs(&z)) {
            Some(Ok(d)) => d,
            Some(Err(e)) => {
                warn!("fluid definitions not read, fluids do not flow: {e:#}");
                Default::default()
            }
            None => Default::default(),
        };
        let mut b = fluids::Book::new(&registries, &defs);
        if defs.is_empty() {
            b = fluids::Book::default();
        }
        Arc::new(b)
    };
    let eye_height = extras
        .iter()
        .find(|(n, _)| n == join::PLAYER_MODEL)
        .and_then(|(_, b)| {
            <aerie_protocol::proto::Model as aerie_protocol::wire::Wire>::decode(b, 0).ok()
        })
        .map_or(1.6, |(m, _)| m.eye_height as f64);
    info!("block support: {} block types", rules.len());
    let (r, i, b) = book.counts();
    info!("crafting: {r} recipes, {i} items, {b} benches");
    // Interactions as the server runs them (spec 18).
    let chain_book = {
        let reg = |id: u32| {
            registries
                .iter()
                .find(|(i, _)| *i == id)
                .map(|(_, b)| b.as_slice())
        };
        let table = extras
            .iter()
            .find(|(n, _)| n == chains::TABLE)
            .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        match (reg(66), reg(67)) {
            (Some(i), Some(r)) => {
                match chains::Book::build(i, r, reg(68), reg(54), reg(40), &table) {
                    Ok(b) => {
                        info!(
                            "interactions: {} interactions, {} root interactions",
                            b.inters.iter().flatten().count(),
                            b.roots.iter().flatten().count()
                        );
                        b
                    }
                    Err(e) => {
                        warn!("interactions not read: {e}");
                        Default::default()
                    }
                }
            }
            _ => Default::default(),
        }
    };
    let projectile_book = {
        let table = extras
            .iter()
            .find(|(n, _)| n == projectile::TABLE)
            .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        let models = extras
            .iter()
            .find(|(n, _)| n == projectile::MODELS)
            .map_or(&[][..], |(_, b)| b.as_slice());
        let configs = registries
            .iter()
            .find(|(i, _)| *i == 85)
            .map(|(_, b)| b.as_slice());
        let b = projectile::Book::build(configs, &table, models);
        info!("projectiles: {} kinds, {} models", b.len(), b.models.len());
        b
    };
    let effect_book = {
        let table = extras
            .iter()
            .find(|(n, _)| n == effects::TABLE)
            .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        registries
            .iter()
            .find(|(i, _)| *i == 51)
            .and_then(|(_, b)| effects::Book::build(b, &table).ok())
            .unwrap_or_default()
    };
    // How full each fluid's cells get, for what is at a player's eyes
    // (spec 39).
    let fluid_levels: std::collections::HashMap<i32, u8> = registries
        .iter()
        .find(|(i, _)| *i == 83)
        .and_then(|(_, b)| {
            <aerie_protocol::proto::UpdateFluids as aerie_protocol::wire::Wire>::decode(b, 0).ok()
        })
        .and_then(|(f, _)| f.fluids)
        .into_iter()
        .flatten()
        .map(|(i, f)| (i, f.max_fluid_level.clamp(1, 15) as u8))
        .collect();
    // Who may run which command (spec 25): `permissions.json` next to the
    // config file, as on the official server.
    let access = if args.first().map(String::as_str) == Some("check") {
        permissions::Access::open()
    } else {
        let path =
            PathBuf::from(arg(&args, "--permissions").unwrap_or_else(|| "permissions.json".into()));
        permissions::Access::load(&path, commands::virtual_groups()).map_err(anyhow::Error::msg)?
    };
    // The world seed (`--seed`): the terrain's, and the weather draws'.
    let seed = seed_arg(&args);
    let settings = Arc::new(login::Settings {
        name: conf.name.clone(),
        motd: conf.motd.clone(),
        max_view_radius: conf.max_view_radius,
        password: Some(conf.password.clone()).filter(|p| !p.is_empty()),
        account,
        registries,
        replay,
        hub: {
            let gather = extras
                .iter()
                .find(|(n, _)| n == gather::TABLE)
                .map(|(_, b)| gather::Table::parse(&String::from_utf8_lossy(b)))
                .unwrap_or_default();
            let gameplay = gameplay::Gameplay::new(
                &extras,
                gameplay.as_deref().unwrap_or(gameplay::DEFAULT_NAME),
                &gather,
            );
            let hub = world::Hub::with_names(blocks, block_names)
                .with_gather(gather)
                .with_gameplay(gameplay)
                .with_perf_hud(args.iter().any(|a| a == "--perf-hud"))
                .with_stats(stats::Types::parse(
                    &extras
                        .iter()
                        .find(|(n, _)| n == stats::TABLE)
                        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                        .unwrap_or_default(),
                ))
                .with_creative(conf.creative)
                .with_safety_net(conf.safety_net)
                .with_max_players(conf.max_players)
                .with_max_view_radius(conf.max_view_radius)
                .with_access(access, args.iter().any(|a| a == "--allow-op"))
                .with_gamemodes({
                    let get = |n: &str| extras.iter().find(|(k, _)| k == n).map(|(_, b)| b.clone());
                    gamemode::Types::parse(
                        &get(gamemode::TABLE)
                            .map(|b| String::from_utf8_lossy(&b).into_owned())
                            .unwrap_or_default(),
                    )
                    .with_movement(
                        get(join::MOVEMENT_SETTINGS),
                        get(gamemode::MOVEMENT_ADVENTURE),
                    )
                })
                .with_book(book)
                .with_fluid_levels(fluid_levels)
                .with_chains(chain_book)
                .with_projectiles(projectile_book)
                .with_effects(effect_book)
                .with_consume(&consume)
                .with_lifetimes(&lifetimes)
                .with_tools(&tools)
                .with_npcs(
                    &extras
                        .iter()
                        .find(|(n, _)| n == npc::TABLE)
                        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                        .unwrap_or_default(),
                    extras
                        .iter()
                        .find(|(n, _)| n == npc::MODELS)
                        .map_or(&[][..], |(_, b)| b.as_slice()),
                )
                .with_spawns(
                    &extras
                        .iter()
                        .find(|(n, _)| n == spawning::TABLE)
                        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                        .unwrap_or_default(),
                )
                .with_markers(
                    &extras
                        .iter()
                        .find(|(n, _)| n == spawning::TABLE)
                        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                        .unwrap_or_default(),
                )
                .with_npc_spawning(!args.iter().any(|a| a == "--no-npc-spawning"))
                .with_rules(rules)
                .with_fluids(fluid_book.clone())
                .with_living(
                    &extras
                        .iter()
                        .find(|(n, _)| n == living::TABLE)
                        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                        .unwrap_or_default(),
                )
                .with_eye_height(eye_height)
                .with_prefab_assets(
                    arg(&args, "--assets")
                        .map(PathBuf::from)
                        .or_else(aerie_assets::pack::Pack::default_path),
                )
                .with_weather(
                    &extras
                        .iter()
                        .find(|(n, _)| n == weather::TABLE)
                        .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                        .unwrap_or_default(),
                    seed as i64,
                );
            // Changed blocks are kept on disk (`--world DIR`, default `aerie-world`).
            let dir = PathBuf::from(arg(&args, "--world").unwrap_or_else(|| "aerie-world".into()));
            if checking { hub } else { hub.with_world(dir)? }
        },
        common_assets,
        built_world: args.iter().any(|a| a == "--built-world"),
        player,
        captured_player: arg(&args, "--captured-player"),
        record: arg(&args, "--record").map(PathBuf::from),
        flat: args.iter().any(|a| a == "--flat"),
        seed,
    });
    let endpoint = quinn::Endpoint::server(server_config, bind)?;
    // The world ticks 30 times a second (spec 10).
    {
        let settings = settings.clone();
        // A thread of its own: the ticks keep their pace whatever the
        // connections' tasks are busy with.
        let runtime = tokio::runtime::Handle::current();
        std::thread::Builder::new()
            .name("world".into())
            .spawn(move || {
                let _runtime = runtime.enter();
                // As the official loop: a tick starts one step after the last
                // one started, never earlier — the thread wakes a little
                // before and the rest is spun, so a tick's time step is the
                // step plus a few microseconds (periodic effects count on it).
                let step = std::time::Duration::from_nanos(1_000_000_000 / 30);
                let mut last = std::time::Instant::now();
                // How long each tick takes (spec 13): the panel each second, a
                // `perf:` line every 10 s.
                let mut perf = perf::Perf::default();
                loop {
                    let next = last + step;
                    // Sleeping wakes late by a millisecond or two on some
                    // systems: the last three are waited out awake.
                    let early = next - std::time::Duration::from_micros(3000);
                    if let Some(wait) = early.checked_duration_since(std::time::Instant::now()) {
                        std::thread::sleep(wait);
                    }
                    while std::time::Instant::now() < next {
                        std::thread::yield_now();
                    }
                    let start = std::time::Instant::now();
                    last = start;
                    settings.hub.tick();
                    let end = std::time::Instant::now();
                    let due = perf.tick(end - start, end, || settings.hub.perf_counts());
                    if let Some(s) = &due.second {
                        settings.hub.perf_panel(s);
                    }
                    if let Some(s) = &due.ten {
                        tracing::info!("{}", s.log_line());
                    }
                }
            })?;
    }
    // `--terrain-cache N`: columns of terrain kept in memory (512 by
    // default; the rest is read back or made again when wanted).
    if let Some(n) = arg(&args, "--terrain-cache").and_then(|n| n.parse().ok()) {
        crate::terrain::set_cache_columns(n);
    }
    // The game's world generator makes the terrain (spec 40), unless
    // `--flat` or `--stand-in-terrain` (Aerie's own hills).
    if !settings.flat && !args.iter().any(|a| a == "--stand-in-terrain") {
        let zip = arg(&args, "--assets")
            .map(PathBuf::from)
            .or_else(aerie_assets::pack::Pack::default_path);
        match zip {
            Some(zip) => {
                let started = std::time::Instant::now();
                // `--worldgen-threads N`; by default one fewer than the
                // machine's cores (at least one).
                let threads = arg(&args, "--worldgen-threads")
                    .and_then(|n| n.parse().ok())
                    .unwrap_or_else(|| {
                        std::thread::available_parallelism()
                            .map_or(1, |n| n.get().saturating_sub(1).max(1))
                    });
                let world =
                    PathBuf::from(arg(&args, "--world").unwrap_or_else(|| "aerie-world".into()));
                match crate::terrain::Real::start(
                    zip,
                    settings.seed,
                    &settings.registries,
                    threads,
                    Some(&world),
                    fluid_book.clone(),
                ) {
                    Ok(()) => info!(
                        "world generator ready in {:?} (seed {})",
                        started.elapsed(),
                        settings.seed as i32
                    ),
                    Err(e) => warn!("world generator not started, stand-in terrain: {e:#}"),
                }
            }
            None => warn!("no Assets.zip: stand-in terrain"),
        }
    }
    if !settings.flat {
        if let Some(palette) = crate::terrain::Palette::new(|k| settings.hub.block_id(k)) {
            let generator = crate::terrain::Generator {
                seed: settings.seed,
                palette,
            };
            let settings = settings.clone();
            std::thread::spawn(move || {
                crate::join::warm_terrain(&generator, &|b| settings.hub.opaque(b));
            });
        }
    }
    let mode = if settings.account.is_some() {
        "authenticated"
    } else {
        "insecure: run `aerie-server login` for release clients"
    };
    info!("Aerie listening on {bind} ({mode})");
    set_stage("");
    LISTENING.store(true, std::sync::atomic::Ordering::Relaxed);
    tokio::pin!(stop);
    loop {
        let incoming = tokio::select! {
            i = endpoint.accept() => i,
            _ = &mut stop => break,
            _ = settings.hub.stop.notified() => break,
        };
        let Some(incoming) = incoming else { break };
        let settings = settings.clone();
        tokio::spawn(async move {
            match incoming.await {
                Ok(conn) => {
                    if let Err(e) = login::handle(conn, &settings).await {
                        warn!("connection ended: {e:#}");
                    }
                }
                Err(e) => warn!("handshake failed: {e}"),
            }
        });
    }
    LISTENING.store(false, std::sync::atomic::Ordering::Relaxed);
    // Ctrl+C or SIGTERM (spec 25): tell every player, then save the world.
    info!("stopping: disconnecting players");
    settings.hub.disconnect_all(&login::stopping_message());
    // The connections' tasks write the packet; give them time, then close.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    settings.hub.save_all();
    endpoint.close(0u32.into(), b"");
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), endpoint.wait_idle()).await;
    info!("stopped");
    if settings
        .hub
        .stop_crash
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        std::process::exit(1);
    }
    Ok(())
}

/// Resolves when the process is asked to stop (Ctrl+C, or SIGTERM on Unix).
pub async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
                return;
            }
            Err(e) => warn!("SIGTERM handler not installed: {e}"),
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Registry packets, block ids by lower-cased key, block keys as written,
/// other things built from the assets by name.
type Built = cache::Registries;

/// `build_registries`, or its result from the start-up cache.
/// The world seed (`--seed`).
fn seed_arg(args: &[String]) -> u64 {
    arg(args, "--seed")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0xae1e)
}

fn build_registries_cached(
    assets: Option<String>,
    capture: Option<&[(u32, Vec<u8>)]>,
    use_cache: bool,
) -> Result<Built> {
    let zip = assets
        .clone()
        .map(PathBuf::from)
        .or_else(aerie_assets::pack::Pack::default_path);
    let key = zip.as_deref().map(|z| cache::key("registries", z, capture));
    if let (true, Some(k)) = (use_cache, &key) {
        if let Some(r) = cache::load_registries(k) {
            info!(
                "{} registries from the cache (--no-cache rebuilds them)",
                r.0.len()
            );
            return Ok(r);
        }
    }
    let built = build_registries(assets, capture)?;
    if let (true, Some(k)) = (use_cache, &key) {
        if !built.0.is_empty() {
            if let Err(e) = cache::save_registries(k, &built) {
                warn!("{e:#}");
            }
        }
    }
    Ok(built)
}

/// Builds the setup registries from `Assets.zip` (spec 07). With a test
/// capture, its indexes are used, so that built and replayed registries
/// agree. Also returns the block ids by lower-cased key.
fn build_registries(assets: Option<String>, capture: Option<&[(u32, Vec<u8>)]>) -> Result<Built> {
    use aerie_assets::{ctx::Ctx, pack::Pack, registries};
    let Some(path) = assets.map(PathBuf::from).or_else(Pack::default_path) else {
        warn!("no Assets.zip found (pass --assets): sending no registries");
        return Ok(Default::default());
    };
    let t = std::time::Instant::now();
    let ctx = Ctx::new(Pack::open(&path)?);
    if let Some(c) = capture {
        registries::pin_from_capture(&ctx, |id| {
            c.iter().find(|(i, _)| *i == id).map(|(_, b)| b.clone())
        })?;
        // The client refuses a registry with a key twice; compare runs keep
        // the capture's pins as they are.
        ctx.complete_pins();
    }
    let mut out = Vec::new();
    for (id, name, r) in registries::build_all(&ctx) {
        match r {
            Ok(b) => out.push((id, b)),
            Err(e) => warn!("{name} not built: {e}"),
        }
    }
    let blocks = ctx
        .indexes(registries::blocks::PATH, registries::blocks::BUILTIN)
        .map(|m| (*m).clone())
        .unwrap_or_default();
    let block_names = ctx
        .order(registries::blocks::PATH, registries::blocks::BUILTIN)
        .unwrap_or_default();
    // The slowest tables are built on their own threads meanwhile (they
    // only read the assets), and taken in the same order as before.
    let extras = std::thread::scope(|sc| -> Result<Vec<(String, Vec<u8>)>> {
        let npc_roles = sc.spawn(|| registries::npc_roles::build(&ctx));
        let projectiles = sc.spawn(|| registries::projectile_server::build(&ctx));
        let world_spawns = sc.spawn(|| registries::world_spawns::table(&ctx));
        let forecasts = sc.spawn(|| registries::weather_forecasts::table(&ctx));
        fn joined<T>(h: std::thread::ScopedJoinHandle<'_, T>) -> T {
            h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))
        }
        // The player's model, for the player's own entity in the built world.
        let mut extras = Vec::new();
        match registries::models::model(&ctx, "Player", None) {
            Ok(Some(m)) => {
                let mut b = Vec::new();
                aerie_protocol::wire::Wire::encode(&m, &mut b)?;
                extras.push((join::PLAYER_MODEL.to_string(), b));
            }
            Ok(None) => warn!("no Player model in the assets"),
            Err(e) => warn!("Player model not built: {e}"),
        }
        // What breaking blocks takes and gives.
        match registries::gathering::table(&ctx) {
            Ok(t) => {
                let count = |c: &str| t.lines().filter(|l| l.starts_with(c)).count();
                info!(
                    "gathering: {} blocks, {} tool specs, {} bare-hand specs",
                    count("B "),
                    count("T "),
                    count("U ")
                );
                extras.push((crate::gather::TABLE.to_string(), t.into_bytes()))
            }
            Err(e) => warn!("gathering table not built: {e}"),
        }
        // Items used up by an interaction (eating).
        match registries::consume::table(&ctx) {
            Ok(t) => extras.push(("consume".to_string(), t.into_bytes())),
            Err(e) => warn!("consume table not built: {e}"),
        }
        // How long dropped items last.
        match registries::items::life_table(&ctx) {
            Ok(t) => extras.push((items::LIFE_TABLE.to_string(), t.into_bytes())),
            Err(e) => warn!("item lifetime table not built: {e}"),
        }
        // The NPC roles and their models (spec 37).
        match joined(npc_roles) {
            Ok((t, models)) => {
                info!(
                    "npc roles: {} roles, {} models",
                    t.lines().filter(|l| l.starts_with("R ")).count(),
                    t.lines().filter(|l| l.starts_with("M ")).count()
                );
                extras.push((npc::TABLE.to_string(), t.into_bytes()));
                extras.push((npc::MODELS.to_string(), models));
            }
            Err(e) => warn!("npc roles not built: {e}"),
        }
        // How projectiles fly (spec 44).
        match joined(projectiles) {
            Ok((t, models)) => {
                extras.push((projectile::TABLE.to_string(), t.into_bytes()));
                extras.push((projectile::MODELS.to_string(), models));
            }
            Err(e) => warn!("projectile table not built: {e}"),
        }
        // The world spawning rules (spec 42).
        match joined(world_spawns) {
            Ok(t) => {
                info!(
                    "world spawns: {} rules, {} environments",
                    t.lines().filter(|l| l.starts_with("S ")).count(),
                    t.lines().filter(|l| l.starts_with("E ")).count()
                );
                extras.push((spawning::TABLE.to_string(), t.into_bytes()));
            }
            Err(e) => warn!("world spawns not built: {e}"),
        }
        // Each environment's weather forecasts (spec 36).
        match joined(forecasts) {
            Ok(t) => {
                info!(
                    "weather: {} environments",
                    t.lines().filter(|l| l.starts_with("E ")).count()
                );
                extras.push((weather::TABLE.to_string(), t.into_bytes()));
            }
            Err(e) => warn!("weather forecasts not built: {e}"),
        }
        // The editor tools players start with.
        match registries::builder_tools::table(&ctx) {
            Ok(t) => extras.push(("tools".to_string(), t.into_bytes())),
            Err(e) => warn!("tools table not built: {e}"),
        }
        // Random block ticks and farming (spec 50).
        match registries::living::table(&ctx) {
            Ok(t) => extras.push((living::TABLE.to_string(), t.into_bytes())),
            Err(e) => warn!("living world table not built: {e}"),
        }
        // Block support: drop types, physics drops, drop lists.
        match registries::physics::table(&ctx) {
            Ok(t) => extras.push((crate::support::TABLE.to_string(), t.into_bytes())),
            Err(e) => warn!("physics table not built: {e}"),
        }
        // What the server needs of entity effects beyond their packets.
        match registries::entity_effects::server_table(&ctx) {
            Ok(t) => extras.push((crate::effects::TABLE.to_string(), t.into_bytes())),
            Err(e) => warn!("effects table not built: {e}"),
        }
        // Interaction types as the server runs them.
        match registries::interactions::server_table(&ctx) {
            Ok(t) => extras.push((crate::chains::TABLE.to_string(), t.into_bytes())),
            Err(e) => warn!("interaction types table not built: {e}"),
        }
        // Stat types as the server runs them.
        match registries::entity_stat_types::table(&ctx) {
            Ok(t) => extras.push((crate::stats::TABLE.to_string(), t.into_bytes())),
            Err(e) => warn!("stats table not built: {e}"),
        }
        // Game mode types.
        match registries::game_modes::table(&ctx) {
            Ok(t) => extras.push((gamemode::TABLE.to_string(), t.into_bytes())),
            Err(e) => warn!("game mode table not built: {e}"),
        }
        // Crafting benches.
        match registries::benches::table(&ctx) {
            Ok(t) => extras.push((crate::crafting::BENCHES.to_string(), t.into_bytes())),
            Err(e) => warn!("bench table not built: {e}"),
        }
        // World settings for the built world, from the gameplay configuration:
        // the default one, and each named one (`world_gameplay_config:NAME`,
        // for a world set to another configuration, `--gameplay NAME` or the
        // world settings command).
        let mut configs: Vec<(String, Option<String>)> = vec![(String::new(), None)];
        for n in registries::world_config::names(&ctx).unwrap_or_default() {
            configs.push((format!(":{n}"), Some(n)));
        }
        // The built-in configuration, for a world set to a name that is no
        // asset (`/world settings gameplayconfig set`, spec 15): no asset has
        // the name `*`, so it is built from the schema's defaults.
        configs.push((
            format!(":{}", gameplay::BUILTIN),
            Some(gameplay::BUILTIN.into()),
        ));
        for (suffix, name) in configs {
            let g = match &name {
                None => registries::world_config::config(&ctx),
                Some(n) => registries::world_config::config_named(&ctx, n),
            };
            match g {
                Ok(g) => {
                    let mut b = Vec::new();
                    aerie_protocol::wire::Wire::encode(
                        &registries::world_config::gameplay(&ctx, &g),
                        &mut b,
                    )?;
                    extras.push((format!("{}{suffix}", join::WORLD_GAMEPLAY), b));
                    let mut b = Vec::new();
                    aerie_protocol::wire::Wire::encode(
                        &registries::world_config::time(&g),
                        &mut b,
                    )?;
                    extras.push((format!("{}{suffix}", join::TIME_SETTINGS), b));
                    let mut b = Vec::new();
                    aerie_protocol::wire::Wire::encode(
                        &registries::world_config::creative_sound_set(&ctx, &g)?,
                        &mut b,
                    )?;
                    extras.push((format!("{}{suffix}", join::CREATIVE_SOUND_SET), b));
                    if let Ok(Some(m)) = registries::world_config::movement(&ctx, &g, false) {
                        let mut b = Vec::new();
                        aerie_protocol::wire::Wire::encode(
                            &aerie_protocol::proto::UpdateMovementSettings {
                                movement_settings: m,
                            },
                            &mut b,
                        )?;
                        extras.push((format!("{}{suffix}", gamemode::MOVEMENT_ADVENTURE), b));
                    }
                    match registries::world_config::movement(&ctx, &g, true) {
                        Ok(Some(m)) => {
                            let mut b = Vec::new();
                            aerie_protocol::wire::Wire::encode(
                                &aerie_protocol::proto::UpdateMovementSettings {
                                    movement_settings: m,
                                },
                                &mut b,
                            )?;
                            extras.push((format!("{}{suffix}", join::MOVEMENT_SETTINGS), b));
                        }
                        Ok(None) => {
                            if name.is_none() {
                                warn!("the player's movement configuration is not an asset")
                            }
                        }
                        Err(e) => warn!("movement settings not built: {e}"),
                    }
                }
                Err(e) => warn!("gameplay configuration not read: {e}"),
            }
        }
        info!(
            "built {} registries from {} in {:.1?}",
            out.len(),
            path.display(),
            t.elapsed()
        );
        Ok(extras)
    })?;
    if std::env::var_os("AERIE_TIME_REGISTRIES").is_some() {
        for (name, b) in &extras {
            let sum = b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| {
                (h ^ *x as u64).wrapping_mul(0x100_0000_01b3)
            });
            eprintln!("extra {name} {} {sum:016x}", b.len());
        }
    }
    Ok((out, blocks, block_names, extras))
}

/// Test only: sends the captured payload instead of the built one for some
/// registries, to find a registry the client refuses. `which` is `all`, or
/// packet ids and ranges such as `40-60,66`; a leading `!` inverts it.
fn use_captured(
    registries: &mut [(u32, Vec<u8>)],
    capture: &[(u32, Vec<u8>)],
    which: &str,
) -> Result<()> {
    let (invert, list) = match which.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, which),
    };
    let mut ids = Vec::new();
    for part in list.split(',').filter(|p| !p.is_empty()) {
        if part == "all" {
            ids.extend(0..1000);
        } else if let Some((a, b)) = part.split_once('-') {
            ids.extend(a.trim().parse::<u32>()?..=b.trim().parse::<u32>()?);
        } else {
            ids.push(part.trim().parse::<u32>()?);
        }
    }
    let mut swapped = Vec::new();
    for (id, payload) in registries.iter_mut() {
        if ids.contains(id) != invert {
            // The first captured packet with this id (UpdateInteractions is
            // sent twice; the first is the full registry).
            if let Some((_, c)) = capture.iter().find(|(i, _)| i == id) {
                *payload = c.clone();
                swapped.push(*id);
            }
        }
    }
    info!(
        "sending {} captured registries instead of built ones (test only): {:?}",
        swapped.len(),
        swapped
    );
    Ok(())
}

/// Decodes every registry about to be sent and logs what the release client
/// would refuse (duplicate map keys, indexes out of range), before any
/// client sees it. Returns the number of problems.
fn check_registries(registries: &[(u32, Vec<u8>)]) -> usize {
    let mut n = 0;
    for (id, payload) in registries {
        let name = aerie_protocol::table::info(*id).map_or("?", |i| i.name);
        match aerie_protocol::proto::check(*id, payload) {
            Ok(Some(errs)) => {
                for e in &errs {
                    warn!("{name}: the client would refuse this: {e}");
                }
                n += errs.len();
            }
            Ok(None) => {}
            Err(e) => {
                warn!("{name}: does not decode: {e}");
                n += 1;
            }
        }
    }
    n
}

//! The official world generator, rebuilt from the generation data in the
//! player's assets (spec 40). So far: the random numbers and noises, the
//! climate and zone map, biomes and the terrain height of every column.

// Solid (3D) noise and a few helpers are only used by the block layers,
// the next step of spec 40.
#![allow(dead_code)]

pub mod capture;
pub mod climate;
pub mod java;
pub mod load;
pub mod noise;
pub mod simplex;
pub mod zones;

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Result, bail};

pub use zones::{Column, Generator, Mix, Seeded};

/// A loaded generator and the unique zones placed for one seed.
pub struct World {
    pub wg: Generator,
    pub seeded: Seeded,
    columns: HashMap<(i32, i32), Column>,
}

impl World {
    /// Loads the default world's generator from `Assets.zip` and places it
    /// for a world seed (the low 32 bits of the configured seed).
    pub fn open(assets: &Path, seed: i64) -> Result<World> {
        if noise::tables().is_none() {
            bail!(
                "the world generator tables are missing: run tools/gen.py (or tools/worldgen_tables.py)"
            );
        }
        let src = load::Source::open(assets)?;
        let wg = Generator::read(&src)?;
        let seeded = wg.seeded(seed as i32);
        Ok(World {
            wg,
            seeded,
            columns: HashMap::new(),
        })
    }

    pub fn seed(&self) -> i32 {
        self.seeded.seed
    }

    /// Zone, biome and height noise of a column (remembered).
    pub fn column(&mut self, x: i32, z: i32) -> Result<Column> {
        if let Some(c) = self.columns.get(&(x, z)) {
            return Ok(*c);
        }
        let c = self.wg.column(&self.seeded, x, z)?;
        self.columns.insert((x, z), c);
        Ok(c)
    }

    /// The biomes around a column, for its height.
    pub fn mix(&mut self, x: i32, z: i32) -> Result<Mix> {
        let centre = self.column(x, z)?;
        let r = self.wg.biome(&centre).radius;
        for ix in -r..=r {
            for iz in -r..=r {
                self.column(x + ix, z + iz)?;
            }
        }
        let cols = &self.columns;
        Ok(Mix::around(&self.wg, &centre, |ix, iz| {
            cols[&(x + ix, z + iz)]
        }))
    }

    /// The terrain height of a column: its topmost solid row.
    pub fn height(&mut self, x: i32, z: i32) -> Result<i32> {
        let m = self.mix(x, z)?;
        Ok(m.height(&self.wg, self.seeded.seed, x, z))
    }

    pub fn zone_name(&self, c: &Column) -> &str {
        &self.wg.zones[c.zone].name
    }

    pub fn biome_name(&self, c: &Column) -> &str {
        &self.wg.biome(c).name
    }

    /// Forgets remembered columns (they take memory).
    pub fn forget(&mut self) {
        self.columns.clear();
    }
}

/// `aerie-server worldgen ...`: prints what the generator gives, for
/// comparing with the official server.
///
/// ```text
/// worldgen --assets Assets.zip --seed N cols X0 Z0 X1 Z1 [STEP]
/// ```
///
/// One line per column: `x z zone biome noise border height`, the two
/// numbers as the bits of the 64-bit floating point value.
pub fn cli(args: &[String]) -> Result<()> {
    let mut assets = None;
    let mut seed: i64 = 0;
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--assets" => assets = it.next().cloned(),
            "--seed" => seed = it.next().map_or(Ok(0), |s| s.parse())?,
            _ => rest.push(a.clone()),
        }
    }
    if rest.first().map(String::as_str) == Some("noise") {
        // Lines `noise KIND SEED X Y [Z]` on stdin, each answered with the
        // bits of the value.
        for line in std::io::stdin().lines() {
            let line = line?;
            let a: Vec<&str> = line.split_whitespace().collect();
            if a.len() < 5 {
                continue;
            }
            let s: i32 = a[2].parse()?;
            let n: Vec<f64> = a[3..].iter().map(|v| v.parse()).collect::<Result<_, _>>()?;
            let v = match (a[1], n.len()) {
                ("simplex2", 2) => simplex::simplex2(s, n[0], n[1]),
                ("open2", 2) => simplex::open2(s, n[0], n[1]),
                ("simplex3", 3) => simplex::simplex3(s, n[0], n[1], n[2]),
                ("open3", 3) => simplex::open3(s, n[0], n[1], n[2]),
                _ => f64::NAN,
            };
            println!("{line} {:x}", v.to_bits());
        }
        return Ok(());
    }
    let Some(assets) = assets else {
        bail!("usage: worldgen --assets Assets.zip --seed N cols X0 Z0 X1 Z1 [STEP]");
    };
    let mut w = World::open(Path::new(&assets), seed)?;
    for u in &w.seeded.uniques {
        eprintln!("unique zone {} at {:?}", u.zone, u.at);
    }
    match rest.first().map(String::as_str) {
        Some("cols") => {
            let n: Vec<i32> = rest[1..]
                .iter()
                .map(|s| s.parse())
                .collect::<Result<_, _>>()?;
            if n.len() < 4 {
                bail!("cols X0 Z0 X1 Z1 [STEP]");
            }
            let step = n.get(4).copied().unwrap_or(1).max(1);
            let mut x = n[0];
            while x <= n[2] {
                let mut z = n[1];
                while z <= n[3] {
                    let c = w.column(x, z)?;
                    let h = w.height(x, z)?;
                    println!(
                        "{x} {z} {} {} {} {} {h}",
                        w.zone_name(&c),
                        w.biome_name(&c),
                        c.noise.to_bits() as i64,
                        c.border.to_bits() as i64
                    );
                    z += step;
                }
                if w.columns.len() > 2_000_000 {
                    w.forget();
                }
                x += step;
            }
        }
        Some("heights") => {
            let dir = rest
                .get(1)
                .ok_or_else(|| anyhow::anyhow!("heights CAPTURE"))?;
            let cap = capture::Captured::read(Path::new(dir))?;
            for (cx, cz) in cap.columns() {
                for lx in 0..32 {
                    for lz in 0..32 {
                        let (x, z) = (cx * 32 + lx, cz * 32 + lz);
                        let h = w.height(x, z)?;
                        // The topmost block the official server sent.
                        let mut top = -1;
                        for y in (0..320).rev() {
                            if cap.block(x, y, z).unwrap_or(0) != 0 {
                                top = y;
                                break;
                            }
                        }
                        let below = |y: i32| cap.name(cap.block(x, y, z).unwrap_or(0)).to_string();
                        println!("{x} {z} {h} {top} {} {}", below(h), below(h + 1));
                    }
                }
                w.forget();
            }
        }
        _ => bail!("unknown worldgen command"),
    }
    Ok(())
}

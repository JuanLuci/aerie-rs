//! What the server needs to choose each environment's weather hour by hour
//! (spec 36, "Weather"): every environment's weather forecast seed key and,
//! per hour of the day, its weighted list of weathers.
//!
//! Text lines for the start-up cache:
//! - `U index`: the registry index of the `Unknown` weather, which an hour
//!   without a forecast falls back to;
//! - `E index key`: an environment by its registry index, then its seed
//!   key (the rest of the line): its own `WeatherForecastSeed`, else the
//!   nearest one up its parent chain, else the key of the top of the chain;
//! - `H hour weather:weight …`: one hour of the last `E` environment's
//!   `WeatherForecasts`, its entries in file order (weather registry index,
//!   `Weight` with 0 when absent). The forecasts are the environment's own,
//!   else the nearest ancestor's whole; hours not listed have none;
//! - `W index key`: every weather by its registry index and key, in index
//!   order (what `/weather set` names).

use std::collections::HashMap;
use std::fmt::Write;

use serde_json::Value;

use super::{environments, weathers};
use crate::Result;
use crate::ctx::Ctx;

const FORECASTS: &str = "WeatherForecasts";
const SEED: &str = "WeatherForecastSeed";

/// Registry indexes by lower-case key.
fn index_map(ctx: &Ctx, path: &str, builtin: &[&str]) -> Result<HashMap<String, i32>> {
    let order = ctx.order(path, builtin)?;
    let idx = ctx.indexes(path, builtin)?;
    Ok(order
        .iter()
        .enumerate()
        .map(|(n, k)| {
            let lower = k.to_lowercase();
            let i = idx.get(&lower).copied().unwrap_or(n as i32);
            (lower, i)
        })
        .collect())
}

/// The environment's ancestors that are in the folder, nearest first.
fn ancestors(store: &crate::store::Store, key: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut k = store.parents.get(key);
    while let Some(p) = k {
        if out.len() > 32 || out.contains(p) || p == key || !store.own.contains_key(p) {
            break;
        }
        out.push(p.clone());
        k = store.parents.get(p);
    }
    out
}

pub fn table(ctx: &Ctx) -> Result<String> {
    let mut out = String::new();
    let weather = index_map(ctx, weathers::PATH, weathers::BUILTIN)?;
    let unknown = weather.get("unknown").copied().unwrap_or(0);
    let _ = writeln!(out, "U {unknown}");
    let order = ctx.order(weathers::PATH, weathers::BUILTIN)?;
    let idx = ctx.indexes(weathers::PATH, weathers::BUILTIN)?;
    let mut named: Vec<(i32, &String)> = order
        .iter()
        .enumerate()
        .map(|(n, k)| (idx.get(&k.to_lowercase()).copied().unwrap_or(n as i32), k))
        .collect();
    named.sort();
    for (i, k) in named {
        let _ = writeln!(out, "W {i} {k}");
    }
    let envs = ctx.store(environments::PATH)?;
    let order = ctx.order(environments::PATH, environments::BUILTIN)?;
    let idx = ctx.indexes(environments::PATH, environments::BUILTIN)?;
    for (n, k) in order.iter().enumerate() {
        let i = idx.get(&k.to_lowercase()).copied().unwrap_or(n as i32);
        if !envs.own.contains_key(k) {
            // A built-in environment: no forecast, its own key.
            let _ = writeln!(out, "E {i} {k}");
            continue;
        }
        let up = ancestors(&envs, k);
        let chain: Vec<&str> = std::iter::once(k.as_str())
            .chain(up.iter().map(String::as_str))
            .collect();
        let field = |name: &str| {
            chain
                .iter()
                .find_map(|c| envs.own.get(*c).and_then(|v| v.get(name)).cloned())
        };
        let seed = field(SEED)
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| chain.last().copied().unwrap_or(k).to_owned());
        let _ = writeln!(out, "E {i} {seed}");
        let Some(Value::Object(hours)) = field(FORECASTS) else {
            continue;
        };
        let mut hours: Vec<(i32, &Value)> = hours
            .iter()
            .filter_map(|(h, v)| Some((h.trim().parse::<i32>().ok()?, v)))
            .collect();
        hours.sort_by_key(|(h, _)| *h);
        for (h, list) in hours {
            let _ = write!(out, "H {h}");
            for e in list.as_array().into_iter().flatten() {
                let w = e
                    .get("WeatherId")
                    .and_then(Value::as_str)
                    .and_then(|id| weather.get(&id.to_lowercase()).copied())
                    .unwrap_or(i32::MIN);
                let weight = e.get("Weight").and_then(Value::as_f64).unwrap_or(0.0);
                let _ = write!(out, " {w}:{weight}");
            }
            out.push('\n');
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the game's assets at hand (`AERIE_ASSETS`), every environment
    /// with a file has 24 hours of forecasts, and an environment that names
    /// no seed of its own takes its chain's.
    #[test]
    fn forecasts_of_the_game_environments() {
        let Some(zip) = std::env::var_os("AERIE_ASSETS") else {
            return;
        };
        let ctx = Ctx::new(crate::pack::Pack::open(std::path::Path::new(&zip)).unwrap());
        let t = table(&ctx).unwrap();
        if std::env::var_os("AERIE_PRINT").is_some() {
            println!("{t}");
        }
        assert!(t.starts_with("U 0\n"));
        let plains = t
            .lines()
            .position(|l| l.starts_with("E ") && l.ends_with(" Env_Zone1"))
            .expect("Env_Zone1 or a child of it");
        let hours: Vec<&str> = t
            .lines()
            .skip(plains + 1)
            .take_while(|l| l.starts_with("H "))
            .collect();
        assert_eq!(hours.len(), 24);
        assert!(!t.contains(&format!(":{}", i32::MIN)));
    }
}

//! Reads the terrain a probe capture of the official server holds, to
//! compare the generator with it: block names per position, from the
//! `SetChunk` sections and the block registry the capture carries.

use std::collections::HashMap;
use std::path::Path;

use aerie_protocol::proto;
use aerie_protocol::wire::Wire;
use anyhow::{Context, Result};

use crate::chunk::{SIZE, Section, index};

/// The sections of a capture (last one sent wins) and block names by id.
pub struct Captured {
    pub names: Vec<String>,
    pub sections: HashMap<(i32, i32, i32), Vec<i32>>,
}

impl Captured {
    pub fn read(dir: &Path) -> Result<Captured> {
        let index_tsv = std::fs::read_to_string(dir.join("index.tsv")).context("index.tsv")?;
        let mut names: Vec<String> = Vec::new();
        let mut sections = HashMap::new();
        for line in index_tsv.lines() {
            let mut f = line.split('\t');
            let (Some(seq), Some(id), Some(name)) = (f.next(), f.next(), f.next()) else {
                continue;
            };
            let Ok(id) = id.parse::<u32>() else {
                continue;
            };
            if id != 40 && id != 131 {
                continue;
            }
            let path = dir.join(format!("{seq:0>4}-{id}-{name}.bin"));
            let bytes = std::fs::read(&path).with_context(|| path.display().to_string())?;
            if id == 40 {
                let (m, _) = proto::UpdateBlockTypes::decode(&bytes, 0)?;
                for (i, b) in m.block_types.into_iter().flatten() {
                    let i = i as usize;
                    if names.len() <= i {
                        names.resize(i + 1, String::new());
                    }
                    names[i] = b.name.unwrap_or_default();
                }
            } else {
                let (c, _) = proto::SetChunk::decode(&bytes, 0)?;
                let data: Vec<u8> = c
                    .data
                    .unwrap_or_default()
                    .iter()
                    .map(|&b| b as u8)
                    .collect();
                let blocks = if data.is_empty() {
                    vec![0; SIZE * SIZE * SIZE]
                } else {
                    Section::decode(&data)?.blocks
                };
                sections.insert((c.x, c.y, c.z), blocks);
            }
        }
        Ok(Captured { names, sections })
    }

    /// The block id at a world position (`None` where nothing was sent).
    pub fn block(&self, x: i32, y: i32, z: i32) -> Option<i32> {
        let s = SIZE as i32;
        let b = self
            .sections
            .get(&(x.div_euclid(s), y.div_euclid(s), z.div_euclid(s)))?;
        Some(
            b[index(
                x.rem_euclid(s) as usize,
                y.rem_euclid(s) as usize,
                z.rem_euclid(s) as usize,
            )],
        )
    }

    pub fn name(&self, id: i32) -> &str {
        self.names.get(id as usize).map_or("?", String::as_str)
    }

    /// The columns (x, z) of chunks whose every section was sent.
    pub fn columns(&self) -> Vec<(i32, i32)> {
        let mut out: Vec<(i32, i32)> = self
            .sections
            .keys()
            .filter(|(_, y, _)| *y == 0)
            .filter(|(cx, _, cz)| (0..10).all(|y| self.sections.contains_key(&(*cx, y, *cz))))
            .map(|(cx, _, cz)| (*cx, *cz))
            .collect();
        out.sort();
        out
    }
}

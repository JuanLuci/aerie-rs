//! Reads the terrain a probe capture of the official server holds, to
//! compare the generator with it: block names per position, from the
//! `SetChunk` sections and the block registry the capture carries.

use std::collections::HashMap;
use std::path::Path;

use aerie_protocol::proto;
use aerie_protocol::wire::Wire;
use anyhow::{Context, Result};

use crate::chunk::{SIZE, Section, index};

/// Light passes through; the faces needing support, each with whether
/// its requirements turn with the block; a full cube (fluids do not flow
/// into it).
pub type Props = (bool, Vec<(i32, Vec<bool>)>, bool);

/// The properties the generator needs of one block type.
fn props_of(b: &proto::BlockType) -> Props {
    let faces = b
        .support
        .iter()
        .flatten()
        .map(|(n, reqs)| (n.0, reqs.iter().map(|q| q.rotate).collect()))
        .collect();
    let solid =
        b.draw_type == proto::DrawType::CUBE || b.draw_type == proto::DrawType::CUBE_WITH_MODEL;
    (b.opacity == proto::Opacity::TRANSPARENT, faces, solid)
}

/// The sections of a capture (last one sent wins) and block names by id.
pub struct Captured {
    pub names: Vec<String>,
    /// Per block id: light passes through, and the faces it needs
    /// support on (face, whether each requirement turns with the block).
    pub props: Vec<Props>,
    pub sections: HashMap<(i32, i32, i32), Vec<i32>>,
}

impl Captured {
    pub fn read(dir: &Path) -> Result<Captured> {
        let index_tsv = std::fs::read_to_string(dir.join("index.tsv")).context("index.tsv")?;
        let mut names: Vec<String> = Vec::new();
        let mut props: Vec<Props> = Vec::new();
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
                    if props.len() <= i {
                        props.resize(i + 1, (false, Vec::new(), false));
                    }
                    props[i] = props_of(&b);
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
        Ok(Captured {
            names,
            props,
            sections,
        })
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

/// Block properties taken from a capture's block registry, by name; looked
/// up once per generator block number, then by number.
pub struct CapturedInfo {
    by_name: HashMap<String, std::sync::Arc<Props>>,
    by_id: std::sync::RwLock<Vec<Option<Option<std::sync::Arc<Props>>>>>,
}

impl CapturedInfo {
    pub fn new(c: &Captured) -> Self {
        let by_name = c
            .names
            .iter()
            .cloned()
            .zip(c.props.iter().cloned().map(std::sync::Arc::new))
            .collect();
        Self {
            by_name,
            by_id: Default::default(),
        }
    }

    /// From a block registry (the one the server sends its players).
    pub fn from_registry(m: &proto::UpdateBlockTypes) -> Self {
        let by_name = m
            .block_types
            .iter()
            .flatten()
            .filter_map(|(_, b)| Some((b.name.clone()?, std::sync::Arc::new(props_of(b)))))
            .collect();
        Self {
            by_name,
            by_id: Default::default(),
        }
    }

    fn get(&self, block: u16) -> Option<std::sync::Arc<Props>> {
        let i = block as usize;
        if let Some(Some(p)) = self.by_id.read().unwrap().get(i) {
            return p.clone();
        }
        let p = self
            .by_name
            .get(&super::blocks::block_name(block))
            .cloned();
        let mut by_id = self.by_id.write().unwrap();
        if by_id.len() <= i {
            by_id.resize(i + 1, None);
        }
        by_id[i] = Some(p.clone());
        p
    }
}

impl super::caves::BlockInfo for CapturedInfo {
    fn transparent(&self, block: u16) -> bool {
        self.get(block).is_some_and(|p| p.0)
    }

    fn solid(&self, block: u16) -> bool {
        self.get(block).is_some_and(|p| p.2)
    }

    fn known(&self, block: u16) -> bool {
        self.get(block).is_some()
    }

    /// Whether the block, turned so, needs support on its bottom (`down`)
    /// or top face: unturned, the faces listed; turned, the face each
    /// requirement ends on (those that do not turn stay).
    fn needs_support(&self, block: u16, rotation: u8, down: bool) -> bool {
        let Some(p) = self.get(block) else {
            return false;
        };
        let target = if down {
            proto::BlockNeighbor::DOWN.0
        } else {
            proto::BlockNeighbor::UP.0
        };
        if rotation == 0 {
            return p.1.iter().any(|(f, _)| *f == target);
        }
        let (yaw, pitch, roll) = crate::support::rotation(rotation as i32);
        p.1.iter().any(|(f, reqs)| {
            reqs.iter().any(|&turns| {
                let to = if turns {
                    let d = crate::support::DIRS.get(*f as usize).copied();
                    d.and_then(|d| {
                        let t = crate::support::rotate(d, yaw, pitch, roll);
                        crate::support::DIRS.iter().position(|x| *x == t)
                    })
                    .map_or(*f, |i| i as i32)
                } else {
                    *f
                };
                to == target
            })
        })
    }
}

//! Meshing sections on the shared worker pool ([`crate::jobs`]): the render
//! thread hands over snapshots and takes finished meshes, the workers never
//! touch the world or the GPU.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::blocks::BlockInfo;
use crate::fluids::FluidTable;
use crate::jobs::{self, Class, Rank, Registration, Source};
use crate::mesh::{Mesh, Snapshot};

type Key = (i32, i32, i32);

struct Job {
    key: Key,
    /// Which request for this section it answers (newer requests win).
    seq: u64,
    /// Squared distance from the player when it was queued.
    dist: i64,
    snap: Snapshot,
    info: Arc<HashMap<u16, BlockInfo>>,
    fluids: Arc<FluidTable>,
}

/// A finished job.
pub struct Done {
    pub key: Key,
    pub seq: u64,
    pub mesh: Option<Mesh>,
    /// The mesher panicked: the section keeps the mesh it has.
    pub failed: bool,
}

#[derive(Default)]
struct Queue {
    jobs: Mutex<Vec<Job>>,
    done: Mutex<Vec<Done>>,
    /// Queued or running, not yet in `done`.
    pending: AtomicUsize,
}

impl Source for Queue {
    fn next(&self) -> Option<Rank> {
        let jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.iter()
            .map(|j| j.dist)
            .min()
            .map(|d| Rank::new(Class::Near, d))
    }

    fn run(&self, _worker: usize) -> bool {
        let job = {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            let Some(at) = jobs
                .iter()
                .enumerate()
                .min_by_key(|(_, j)| j.dist)
                .map(|(i, _)| i)
            else {
                return false;
            };
            jobs.swap_remove(at)
        };
        let (key, seq) = (job.key, job.seq);
        // A panic in the mesher loses this mesh, not the worker (the pool
        // catches it); the request still has to end.
        let began = std::time::Instant::now();
        let built = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            job.snap.build(&job.info, &job.fluids)
        }));
        let took = began.elapsed();
        let failed = built.is_err();
        let mesh = built.unwrap_or(None);
        if stats_wanted() {
            let (v, q, o, f) = mesh.as_ref().map_or((0, 0, 0, 0), |m| {
                let f = (m.indices.len() - m.fluid as usize) / 6;
                (
                    m.vertices.len(),
                    m.indices.len() / 6,
                    m.opaque as usize / 6,
                    f,
                )
            });
            eprintln!(
                "mesh {key:?}: {q} quads ({o} opaque, {f} fluid), {v} vertices, {:.2} ms",
                took.as_secs_f64() * 1000.0
            );
        }
        self.done
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Done {
                key,
                seq,
                mesh,
                failed,
            });
        self.pending.fetch_sub(1, Ordering::SeqCst);
        true
    }
}

/// `AERIE_MESH_STATS=1`: print each section's mesh size as it is built.
fn stats_wanted() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("AERIE_MESH_STATS").is_some_and(|v| v != "0"))
}

/// The session's meshing queue, registered with the process's pool.
pub struct MeshJobs {
    queue: Arc<Queue>,
    reg: Registration,
}

impl MeshJobs {
    pub fn new() -> Self {
        let queue = Arc::new(Queue::default());
        let reg = jobs::pool().register(queue.clone());
        Self { queue, reg }
    }

    /// Sections queued or being meshed.
    pub fn pending(&self) -> usize {
        self.queue.pending.load(Ordering::SeqCst)
    }

    /// How many sections to keep in flight: enough to keep every worker busy,
    /// few enough that a section the player moved away from is not built.
    pub fn room(&self) -> usize {
        (jobs::pool().threads() * 3).saturating_sub(self.pending())
    }

    pub fn submit(
        &self,
        key: Key,
        seq: u64,
        dist: i64,
        snap: Snapshot,
        info: &Arc<HashMap<u16, BlockInfo>>,
        fluids: &Arc<FluidTable>,
    ) {
        self.queue.pending.fetch_add(1, Ordering::SeqCst);
        self.queue
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Job {
                key,
                seq,
                dist,
                snap,
                info: info.clone(),
                fluids: fluids.clone(),
            });
        self.reg.notify();
    }

    /// The meshes finished since the last call.
    pub fn take_done(&self) -> Vec<Done> {
        std::mem::take(&mut *self.queue.done.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::{Blocks, CubeLook, FACES, Kind};
    use crate::world::{Section, VOLUME, World, index};

    #[test]
    fn threaded_meshes_equal_direct_ones() {
        let mut b = Blocks::new(None);
        b.info.insert(
            1,
            BlockInfo {
                kind: Kind::Solid,
                cube: vec![CubeLook {
                    weight: 1.0,
                    tiles: [[3, 0]; FACES],
                }],
                tint: [[200, 150, 100]; FACES],
                biome: [0; crate::blocks::FACES],
                model: None,
                hides_own: false,
                opacity: 0,
                light: [0; 3],
                wind: 0,
                shading: 0,
                fx: Default::default(),
            },
        );
        // A 3x1x3 patch of sections with a pseudo-random fill.
        let mut w = World::default();
        let mut seed = 12345u32;
        for sx in 0..3 {
            for sz in 0..3 {
                let mut ids = vec![0u16; VOLUME];
                for y in 0..32 {
                    for z in 0..32 {
                        for x in 0..32 {
                            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            if (seed >> 24) % 3 == 0 && y < 12 + (x + z) % 5 {
                                ids[index(x, y, z)] = 1;
                            }
                        }
                    }
                }
                w.sections
                    .insert((sx, 0, sz), Section::of(Some(Arc::new(ids))));
            }
        }
        let jobs = MeshJobs::new();
        let info = Arc::new(b.info.clone());
        let keys: Vec<Key> = w.sections.keys().copied().collect();
        for (i, k) in keys.iter().enumerate() {
            let snap = Snapshot::take(&w, *k).unwrap();
            jobs.submit(*k, i as u64, i as i64, snap, &info, &Arc::default());
        }
        let mut got = Vec::new();
        let t = std::time::Instant::now();
        while got.len() < keys.len() {
            got.extend(jobs.take_done());
            assert!(t.elapsed().as_secs() < 60, "workers did not finish");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(jobs.pending(), 0);
        for d in got {
            let direct = crate::mesh::build(&w, &b, d.key).unwrap();
            let m = d.mesh.unwrap();
            assert_eq!(direct.indices, m.indices, "{:?}", d.key);
            assert_eq!(
                bytemuck::cast_slice::<_, u8>(&direct.vertices),
                bytemuck::cast_slice::<_, u8>(&m.vertices),
                "{:?}",
                d.key
            );
        }
    }
}

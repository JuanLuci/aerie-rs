// Adapted from `crates/horizon-client-render/src/gfx/timing.rs` of the MIT snapshot named in
// THIRD_PARTY_NOTICES.md (Copyright (c) 2026 Ludovic Marie and the Horizon contributors): the
// ring of timestamp slots whose results are read back a few frames late, and the rule that a
// device without timestamps simply gives no times. The snapshot's stand-in passes for devices
// that cannot write timestamps outside a pass were left out: here the world pass carries them.

//! How long the GPU takes for the world pass of a frame. A pair of timestamps is written at the
//! start and end of the pass, resolved into a small buffer and mapped a few frames later, so
//! nothing ever waits for the GPU.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// Frames in flight whose times are still on their way back.
const SLOTS: usize = 8;
/// Where each slot's pair sits in the resolve buffer.
const RESOLVE_STRIDE: u64 = wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT;

const FREE: u8 = 0;
/// The pair was resolved into the slot's buffer; the frame is not submitted yet.
const RESOLVED: u8 = 1;
/// The buffer is being mapped.
const PENDING: u8 = 2;
/// The buffer is mapped and holds the pair.
const MAPPED: u8 = 3;
/// Mapping failed: timing stops for good.
const FAILED: u8 = 4;

struct Slot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
}

pub struct GpuTimer {
    queries: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    slots: Vec<Slot>,
    /// The slot the frame being recorded writes to.
    current: Option<usize>,
    next: usize,
    /// Slots resolved in the frame being recorded, to map once it is submitted.
    resolved: Vec<usize>,
    period_ns: f32,
}

impl GpuTimer {
    /// The features to ask the device for.
    pub fn features(adapter: &wgpu::Adapter) -> wgpu::Features {
        adapter.features() & wgpu::Features::TIMESTAMP_QUERY
    }

    /// `None` where the device cannot take timestamps (some OpenGL ES drivers): no times, no cost.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Self> {
        if !device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
            return None;
        }
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("frame timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: 2 * SLOTS as u32,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame timestamp resolve"),
            size: RESOLVE_STRIDE * SLOTS as u64,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let slots = (0..SLOTS)
            .map(|_| Slot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("frame timestamp readback"),
                    size: 16,
                    usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(FREE)),
            })
            .collect();
        Some(Self {
            queries,
            resolve,
            slots,
            current: None,
            next: 0,
            resolved: Vec::new(),
            period_ns: queue.get_timestamp_period(),
        })
    }

    /// Starts a frame: takes a free slot (none while every one is still waiting for its
    /// readback, or after a failure: then this frame is not timed).
    pub fn begin(&mut self) {
        let failed = self
            .slots
            .iter()
            .any(|s| s.state.load(Ordering::Acquire) == FAILED);
        let free = self.slots[self.next].state.load(Ordering::Acquire) == FREE;
        self.current = (!failed && free).then_some(self.next);
    }

    /// The timestamp writes of the frame's world pass, when it is timed.
    pub fn pass_writes(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let slot = self.current?;
        Some(wgpu::RenderPassTimestampWrites {
            query_set: &self.queries,
            beginning_of_pass_write_index: Some(2 * slot as u32),
            end_of_pass_write_index: Some(2 * slot as u32 + 1),
        })
    }

    /// After the timed pass has ended: copies its pair where it can be mapped.
    pub fn resolve(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(slot) = self.current else { return };
        let (first, at) = (2 * slot as u32, RESOLVE_STRIDE * slot as u64);
        encoder.resolve_query_set(&self.queries, first..first + 2, &self.resolve, at);
        encoder.copy_buffer_to_buffer(&self.resolve, at, &self.slots[slot].buffer, 0, 16);
        self.slots[slot].state.store(RESOLVED, Ordering::Release);
        self.resolved.push(slot);
    }

    /// After the frame's submit: asks for the readback.
    pub fn submitted(&mut self) {
        for slot in self.resolved.drain(..) {
            let state = self.slots[slot].state.clone();
            state.store(PENDING, Ordering::Release);
            self.slots[slot]
                .buffer
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    state.store(
                        if result.is_ok() { MAPPED } else { FAILED },
                        Ordering::Release,
                    );
                });
        }
        if self.current.take().is_some() {
            self.next = (self.next + 1) % SLOTS;
        }
    }

    /// Adds the GPU time, in milliseconds, of every frame whose readback has arrived (oldest
    /// first) to `out`.
    pub fn collect(&mut self, device: &wgpu::Device, out: &mut Vec<f32>) {
        if device.poll(wgpu::PollType::Poll).is_err() {
            return;
        }
        for i in 0..SLOTS {
            let slot = &self.slots[(self.next + i) % SLOTS];
            if slot.state.load(Ordering::Acquire) != MAPPED {
                continue;
            }
            {
                let Ok(data) = slot.buffer.slice(..).get_mapped_range() else {
                    slot.state.store(FAILED, Ordering::Release);
                    continue;
                };
                let stamps: [u64; 2] = bytemuck::pod_read_unaligned(&data[..16]);
                if let Some(ticks) = stamps[1].checked_sub(stamps[0]) {
                    out.push((ticks as f64 * f64::from(self.period_ns) / 1e6) as f32);
                }
            }
            slot.buffer.unmap();
            slot.state.store(FREE, Ordering::Release);
        }
    }
}

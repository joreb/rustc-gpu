//! A `wgpu` compute kernel for the dense dataflow solver in `dataflow-ref`.
//!
//! The kernel is a Jacobi schedule: one dispatch per round, every node reading
//! the previous round's out-sets, so no two invocations touch the same word.
//! `dataflow-ref` sweeps in place (Gauss-Seidel) and converges in fewer rounds.
//! Both reach the same least fixed point, so the results are comparable bit for
//! bit; the round counts are not, and both are reported.
//!
//! What a speedup number here must include, and this crate reports:
//!
//! * kernel time, from GPU timestamps where the adapter supports them;
//! * bytes uploaded and downloaded, including the 20 bytes per round that a
//!   real driver pays to check for convergence;
//! * total wall time of a whole solve, the only figure comparable to a CPU
//!   solver's time.
//!
//! A software adapter (llvmpipe) is a correct target for the differential test
//! and a meaningless one for a timing. [`GpuSolver::info`] says which adapter
//! answered, so a number cannot be read as a GPU number by accident.

#![forbid(unsafe_code)]

use std::time::Instant;

use bytemuck::{cast_slice, Pod, Zeroable};
use dataflow_ref::{BitSet, Cfg, Solution};

const SHADER: &str = include_str!("solver.wgsl");

/// Everything the caller needs to judge one solve.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    /// Jacobi rounds the kernel needed. Not comparable to the CPU sweep count.
    pub rounds: u32,
    /// Time inside the compute dispatches, from GPU timestamps. `None` when the
    /// adapter has no timestamp support, in which case no kernel time is claimed.
    pub kernel_ns: Option<u128>,
    /// Bytes sent host to device.
    pub h2d_bytes: u64,
    /// Bytes sent device to host.
    pub d2h_bytes: u64,
    /// Wall time of the whole solve: upload, every round, read-back.
    pub total_ms: f64,
}

/// Which adapter did the work. A software adapter makes every timing useless.
#[derive(Clone, Debug)]
pub struct AdapterInfo {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub driver: String,
    /// True only for a real GPU. A `false` here invalidates every timing.
    pub is_hardware: bool,
}

impl AdapterInfo {
    fn from_wgpu(info: &wgpu::AdapterInfo) -> Self {
        let hw = matches!(
            info.device_type,
            wgpu::DeviceType::DiscreteGpu
                | wgpu::DeviceType::IntegratedGpu
                | wgpu::DeviceType::VirtualGpu
        );
        Self {
            name: info.name.clone(),
            backend: format!("{:?}", info.backend),
            device_type: format!("{:?}", info.device_type),
            driver: info.driver.clone(),
            is_hardware: hw,
        }
    }
}

/// A prepared device and pipeline. Reuse it across solves; creating it costs
/// far more than a solve does at MIR sizes.
/// Where the timestamp writes are allowed to go. `wgpu` splits timestamp
/// support across three features; asking for the wrong one is a validation
/// error, so the device tells us which it granted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Timing {
    None,
    OnEncoder,
    InsidePass,
}

pub struct GpuSolver {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    layout: wgpu::BindGroupLayout,
    timing: Timing,
    /// Which adapter answered, and whether it is real hardware.
    pub info: AdapterInfo,
}

/// One solve: the answer and the accounting that goes with it.
pub struct Run {
    pub solution: Solution,
    pub stats: Stats,
}

fn new_device() -> Result<(wgpu::Device, wgpu::Queue, AdapterInfo), String> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .map_err(|e| format!("no adapter: {e}"))?;
    let info = AdapterInfo::from_wgpu(&adapter.get_info());
    let avail = adapter.features();
    let features = if avail.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS) {
        wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
    } else if avail.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES) {
        wgpu::Features::TIMESTAMP_QUERY | wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES
    } else {
        wgpu::Features::empty()
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("dataflow-gpu"),
        required_features: features,
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .map_err(|e| format!("no device: {e}"))?;
    Ok((device, queue, info))
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

impl GpuSolver {
    /// Opens the best adapter the machine offers.
    ///
    /// # Errors
    ///
    /// Returns a message when no adapter or device is available. On a machine
    /// with no GPU this is the expected result, not a bug.
    pub fn new() -> Result<Self, String> {
        let (device, queue, info) = new_device()?;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("dataflow solver"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        // Bindings 0..=5 are read-only, 6..=8 are written by the kernel.
        let entries: Vec<wgpu::BindGroupLayoutEntry> =
            (0..9).map(|b| storage_entry(b, b < 6)).collect();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("dataflow solver"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("dataflow solver"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("dataflow solver"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let granted = device.features();
        let timing = if granted.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS) {
            Timing::OnEncoder
        } else if granted.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES) {
            Timing::InsidePass
        } else {
            Timing::None
        };
        Ok(Self {
            device,
            queue,
            pipeline,
            layout,
            timing,
            info,
        })
    }

    /// Solves `cfg` on the device. Upload, every round, and read-back are timed.
    ///
    /// # Panics
    ///
    /// Panics only on a device error, which no caller can recover from here.
    pub fn solve(&self, cfg: &Cfg) -> Run {
        let begun = Instant::now();
        let mut stats = Stats::default();
        let n = cfg.len();
        let bits = cfg.universe();
        let words = 2 * bits.div_ceil(64); // u64 pairs, see solver.wgsl
        let set_bytes = (n * words) as u64 * 4;

        // Host side packing: predecessor CSR plus flat gen and kill sets.
        let mut pred_off = Vec::with_capacity(n + 1);
        let mut pred_idx = Vec::new();
        pred_off.push(0u32);
        for node in 0..n {
            pred_idx.extend_from_slice(cfg.pred(node));
            pred_off.push(pred_idx.len() as u32);
        }
        let mut gen = Vec::with_capacity(n * words / 2);
        let mut kill = Vec::with_capacity(n * words / 2);
        for node in 0..n {
            gen.extend_from_slice(cfg.gen(node).words());
            kill.extend_from_slice(cfg.kill(node).words());
        }
        let params = Params {
            nodes: n as u32,
            words: words as u32,
        };
        debug_assert_eq!(params.words as usize, words);

        let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC;
        let upload = |label: &str, bytes: &[u8]| {
            let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: bytes.len().max(4) as u64,
                usage: storage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.queue.write_buffer(&buf, 0, bytes);
            buf
        };
        let params_buf = upload("params", cast_slice(&[params]));
        let off_buf = upload("pred_off", cast_slice(&pred_off));
        let idx_buf = upload("pred_idx", cast_slice(&pred_idx));
        let gen_buf = upload("gen", cast_slice(&gen));
        let kill_buf = upload("kill", cast_slice(&kill));
        // out_a, out_b and the in-sets are never uploaded: they start zeroed on
        // the device, so their bytes do not cross the bus.
        let zero = |label: &str| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: set_bytes.max(4),
                usage: storage | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let out_a = zero("out_a");
        let out_b = zero("out_b");
        let in_buf = zero("in_sets");
        let changed_buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("changed"),
            size: 4,
            usage: storage | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });

        stats.h2d_bytes = (std::mem::size_of::<Params>() as u64
            + off_buf.size()
            + idx_buf.size()
            + gen_buf.size()
            + kill_buf.size()) as u64;

        let query = (self.timing != Timing::None).then(|| {
            self.device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("round"),
                ty: wgpu::QueryType::Timestamp,
                count: 2,
            })
        });
        let stamps = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stamps"),
            size: 256,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: 512,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut kernel_ticks: u128 = 0;
        let mut a = &out_a;
        let mut b = &out_b;
        loop {
            let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("dataflow solver"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: params_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: off_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: idx_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: gen_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: kill_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: a.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 6,
                        resource: b.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 7,
                        resource: in_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 8,
                        resource: changed_buf.as_entire_binding(),
                    },
                ],
            });
            self.queue
                .write_buffer(&changed_buf, 0, &0u32.to_le_bytes());
            let mut encoder = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("round"),
                });
            if let (Some(q), Timing::OnEncoder) = (&query, self.timing) {
                encoder.write_timestamp(q, 0);
            }
            {
                let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("round"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.dispatch_workgroups((n as u32).div_ceil(64), 1, 1);
                if let (Some(q), Timing::InsidePass) = (&query, self.timing) {
                    pass.write_timestamp(q, 0);
                    pass.write_timestamp(q, 1);
                }
            }
            if let (Some(q), Timing::OnEncoder) = (&query, self.timing) {
                encoder.write_timestamp(q, 1);
            }
            if let Some(q) = &query {
                encoder.resolve_query_set(q, 0..2, &stamps, 0);
                encoder.copy_buffer_to_buffer(&stamps, 0, &readback, 256, 16);
            }
            encoder.copy_buffer_to_buffer(&changed_buf, 0, &readback, 0, 4);
            self.queue.submit(Some(encoder.finish()));

            // One sync per round: the convergence flag, plus the timestamps.
            let slice = readback.slice(..272);
            slice.map_async(wgpu::MapMode::Read, |_| {});
            self.device
                .poll(wgpu::PollType::Wait {
                    submission_index: None,
                    timeout: None,
                })
                .expect("poll for the round result");
            let (changed, ticks) = {
                let view = slice.get_mapped_range().expect("map the round result");
                let changed = u32::from_le_bytes([view[0], view[1], view[2], view[3]]);
                let ticks = if query.is_some() {
                    let t0 = u64::from_le_bytes(view[256..264].try_into().unwrap());
                    let t1 = u64::from_le_bytes(view[264..272].try_into().unwrap());
                    (t1.saturating_sub(t0)) as u128
                } else {
                    0
                };
                (changed, ticks)
            };
            readback.unmap();
            kernel_ticks += ticks;
            stats.rounds += 1;
            stats.d2h_bytes += 4 + if query.is_some() { 16 } else { 0 };
            if changed == 0 {
                break;
            }
            std::mem::swap(&mut a, &mut b);
        }

        if query.is_some() {
            let period = f64::from(self.queue.get_timestamp_period());
            stats.kernel_ns = Some((kernel_ticks as f64 * period) as u128);
        }

        let in_words = self.read_back(&in_buf);
        let out_words = self.read_back(a);
        stats.d2h_bytes += in_buf.size() + a.size();
        stats.total_ms = begun.elapsed().as_secs_f64() * 1e3;

        let per_set = bits.div_ceil(64);
        let split = |bytes: &[u8]| -> Vec<BitSet> {
            (0..n)
                .map(|node| {
                    let start = node * per_set * 8;
                    let words: Vec<u64> = bytes[start..start + per_set * 8]
                        .chunks_exact(8)
                        .map(|c| u64::from_le_bytes(c.try_into().unwrap()))
                        .collect();
                    BitSet::from_words(words, bits)
                })
                .collect()
        };
        Run {
            solution: Solution {
                in_sets: split(&in_words),
                out_sets: split(&out_words),
                rounds: stats.rounds as usize,
            },
            stats,
        }
    }

    fn read_back(&self, buf: &wgpu::Buffer) -> Vec<u8> {
        let size = buf.size();
        let staged = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("stage"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        encoder.copy_buffer_to_buffer(buf, 0, &staged, 0, size);
        self.queue.submit(Some(encoder.finish()));
        let slice = staged.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: None,
            })
            .expect("poll");
        let out = slice.get_mapped_range().expect("map").to_vec();
        staged.unmap();
        out
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    nodes: u32,
    words: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deterministic graph, shaped like the ones the benchmark uses.
    fn graph(seed: u64, n: usize, universe: usize) -> Cfg {
        let mut x = seed | 1;
        let mut next = move || {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            x.wrapping_mul(0x2545_f491_4f6c_dd1d)
        };
        let succ: Vec<Vec<u32>> = (0..n)
            .map(|i| {
                let mut out = Vec::new();
                if i + 1 < n {
                    out.push((i + 1) as u32);
                }
                if next() % 3 == 0 {
                    out.push((next() % n as u64) as u32);
                }
                out
            })
            .collect();
        let mut gen = Vec::new();
        let mut kill = Vec::new();
        for _ in 0..n {
            let mut g = BitSet::new(universe);
            let mut k = BitSet::new(universe);
            g.insert((next() % universe as u64) as u32);
            k.insert((next() % universe as u64) as u32);
            gen.push(g);
            kill.push(k);
        }
        Cfg::new(succ, gen, kill)
    }

    #[test]
    fn matches_the_oracle_bit_for_bit() {
        let Ok(solver) = GpuSolver::new() else {
            // No adapter is a normal CI result. Say so rather than pass
            // silently as if a kernel had been checked.
            eprintln!("no wgpu adapter: differential test not run");
            return;
        };
        eprintln!(
            "checking against oracle on {} ({}, hardware={})",
            solver.info.name, solver.info.backend, solver.info.is_hardware
        );
        for (i, (n, universe)) in [(16, 12), (64, 70), (120, 550), (8, 4)].iter().enumerate() {
            let cfg = graph(0x9e37_79b9 + i as u64, *n, *universe);
            let cpu = dataflow_ref::solve_round_robin(&cfg);
            let run = solver.solve(&cfg);
            assert_eq!(run.solution.in_sets, cpu.in_sets, "in-sets differ");
            assert_eq!(run.solution.out_sets, cpu.out_sets, "out-sets differ");
        }
    }
}

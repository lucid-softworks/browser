//! Tiled page rasterization. Each invocation owns one pixel and walks only the
//! draws touching its tile, in painter's order. No atomics or per-draw submits.
use super::{Color, Framebuffer, Rect};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock,
};

const TILE: u32 = 16;
const MAX_DEPTH: usize = 8;
const MAX_DRAWS: usize = 65536;
const MAX_DATA: usize = 64 << 20;
const MAX_INDICES: usize = 4 << 20;

pub struct GpuPainter {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::ComputePipeline,
    failed: Arc<AtomicBool>,
    name: String,
}

impl GpuPainter {
    /// Shared across desktop workers. Headless rendering never probes a device.
    pub fn shared() -> Option<&'static Self> {
        static GPU: OnceLock<Option<GpuPainter>> = OnceLock::new();
        GPU.get_or_init(Self::new)
            .as_ref()
            .filter(|g| !g.failed.load(Ordering::Relaxed))
    }

    fn new() -> Option<Self> {
        if wgpu::Instance::enabled_backend_features().is_empty() {
            return None;
        }
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
        let info = adapter.get_info();
        if matches!(
            info.device_type,
            wgpu::DeviceType::Cpu | wgpu::DeviceType::Other
        ) {
            return None;
        }
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).ok()?;
        let failed = Arc::new(AtomicBool::new(false));
        let lost = failed.clone();
        device.set_device_lost_callback(move |_, _| lost.store(true, Ordering::Relaxed));
        let error = failed.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            eprintln!("Page rasterization disabled: {e}");
            error.store(true, Ordering::Relaxed);
        }));
        let module = device.create_shader_module(wgpu::include_wgsl!("page.wgsl"));
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Page rasterizer"),
            layout: None,
            module: &module,
            entry_point: None,
            compilation_options: Default::default(),
            cache: None,
        });
        if failed.load(Ordering::Relaxed) {
            return None;
        }
        Some(Self {
            device,
            queue,
            pipeline,
            failed,
            name: info.name,
        })
    }

    pub fn adapter_name(&self) -> &str {
        &self.name
    }

    /// Start a deferred paint. Call finish_paint before consuming pixels.
    pub(super) fn begin(
        &'static self,
        width: u32,
        height: u32,
        background: Color,
        pixels: Vec<u8>,
    ) -> Framebuffer {
        if width == 0
            || height == 0
            || width > 16384
            || height > 16384
            || u64::from(width) * u64::from(height) * 4
                > self.device.limits().max_storage_buffer_binding_size
            || self.failed.load(Ordering::Relaxed)
        {
            return Framebuffer::solid_reusing(width, height, background, pixels);
        }
        Framebuffer {
            width,
            height,
            stride: width * 4,
            pixels,
            clip: None,
            corners: Vec::new(),
            accelerated: false,
            recording: Some(Box::new(Recording {
                gpu: self,
                background,
                draws: Vec::new(),
                data: Vec::new(),
                stack: Vec::new(),
            })),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Op {
    Fill(Color, f32, f32),
    Shadow(Color, f32, Rect, f32, f32),
    Bitmap(usize, u32, u32, Option<Color>),
    Push(f32),
    Pop(f32),
}

#[derive(Clone, Copy)]
struct Draw {
    rect: Rect,
    clip: Option<Rect>,
    op: Op,
}
pub(super) struct Recording {
    gpu: &'static GpuPainter,
    background: Color,
    draws: Vec<Draw>,
    data: Vec<u8>,
    stack: Vec<Draw>,
}

impl Framebuffer {
    pub(super) fn record(&mut self, rect: Rect, op: Op) -> bool {
        let Some(list) = self.recording.as_mut() else {
            return false;
        };
        if list.draws.len() >= MAX_DRAWS
            || (matches!(op, Op::Push(_)) && list.stack.len() >= MAX_DEPTH)
        {
            self.finish_paint();
            return false;
        }
        let draw = Draw {
            rect,
            clip: self.clip,
            op,
        };
        if matches!(op, Op::Push(_)) {
            list.stack.push(draw);
        }
        list.draws.push(draw);
        true
    }

    pub(super) fn record_bitmap(
        &mut self,
        rect: Rect,
        src: &[u8],
        w: u32,
        h: u32,
        color: Option<Color>,
    ) -> bool {
        if self.recording.is_none() {
            return false;
        }
        let (x, y, right, bottom) = self.bounds();
        if w == 0
            || h == 0
            || rect.w <= 0
            || rect.h <= 0
            || rect.x >= right
            || rect.y >= bottom
            || rect.x.saturating_add(rect.w) <= x
            || rect.y.saturating_add(rect.h) <= y
        {
            return true;
        }
        let bytes = if color.is_some() { 1 } else { 4 };
        let Some(len) = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(bytes))
        else {
            return true;
        };
        if src.len() < len {
            return true;
        }
        let list = self.recording.as_mut().unwrap();
        let offset = list.data.len();
        if len > MAX_DATA - offset
            || w.checked_mul(rect.w as u32).is_none()
            || h.checked_mul(rect.h as u32).is_none()
        {
            self.finish_paint();
            return false;
        }
        list.data.extend_from_slice(&src[..len]);
        list.data.resize((offset + len).next_multiple_of(4), 0);
        self.record(rect, Op::Bitmap(offset, w, h, color))
    }
}

impl Recording {
    pub(super) fn pop(&mut self) {
        if let Some(mut draw) = self.stack.pop() {
            let Op::Push(radius) = draw.op else {
                unreachable!()
            };
            draw.op = Op::Pop(radius);
            self.draws.push(draw);
        }
    }

    pub(super) fn resolve(self, fb: &mut Framebuffer) -> bool {
        if self.stack.is_empty() && self.gpu.render(&self, fb).is_some() {
            return true;
        }
        // Keep the source commands alive through mapping. Device failure or
        // a CPU read inside a group can replay the exact same software primitives.
        let clip = fb.clip;
        *fb = Framebuffer::solid_reusing(
            fb.width,
            fb.height,
            self.background,
            std::mem::take(&mut fb.pixels),
        );
        for Draw { rect, clip, op } in self.draws {
            fb.clip = clip;
            match op {
                Op::Fill(c, r, t) => fb.paint_round_rect(rect, r, c, (t > 0.).then_some(t)),
                Op::Shadow(c, r, b, br, blur) => fb.fill_outer_shadow(rect, r, b, br, blur, c),
                Op::Bitmap(i, w, h, None) => fb.blit_rgba(rect, &self.data[i..], w, h),
                Op::Bitmap(i, _, _, Some(c)) => fb.draw_mask(rect, &self.data[i..], c),
                Op::Push(r) => {
                    fb.push_corners(rect, r);
                }
                Op::Pop(_) => fb.pop_corners(),
            }
        }
        fb.clip = clip;
        false
    }
}

fn rgba(c: Color) -> u32 {
    u32::from_le_bytes([c.r, c.g, c.b, c.a])
}

impl Recording {
    // Header, tile ranges, ordered draw indices, then fixed-size draw records.
    // Keep in sync with page.wgsl. Bound binning even for adversarial overdraw.
    fn encode(&self, width: u32, height: u32) -> Option<Vec<u32>> {
        let cols = width.div_ceil(TILE);
        let mut bins = vec![Vec::new(); (cols * height.div_ceil(TILE)) as usize];
        let mut count = 0;
        let mut records = Vec::new();
        for &Draw { rect: r, clip, op } in &self.draws {
            if r.w <= 0 || r.h <= 0 {
                continue;
            }
            let pad = match op {
                Op::Shadow(_, _, _, _, blur) => blur.max(0.5).ceil() as i32,
                _ => 0,
            };
            let c = clip.unwrap_or(Rect {
                x: 0,
                y: 0,
                w: width as i32,
                h: height as i32,
            });
            let x = r.x.saturating_sub(pad).max(c.x).max(0);
            let y = r.y.saturating_sub(pad).max(c.y).max(0);
            let right =
                r.x.saturating_add(r.w)
                    .saturating_add(pad)
                    .min(c.x.saturating_add(c.w))
                    .min(width as i32);
            let bottom =
                r.y.saturating_add(r.h)
                    .saturating_add(pad)
                    .min(c.y.saturating_add(c.h))
                    .min(height as i32);
            if x >= right || y >= bottom {
                continue;
            }
            let index = records.len() as u32;
            for row in y as u32 / TILE..(bottom as u32).div_ceil(TILE) {
                for col in x as u32 / TILE..(right as u32).div_ceil(TILE) {
                    count += 1;
                    if count > MAX_INDICES {
                        return None;
                    }
                    bins[(row * cols + col) as usize].push(index);
                }
            }
            records.extend([
                x as u32,
                y as u32,
                right as u32,
                bottom as u32,
                r.x as u32,
                r.y as u32,
                r.w as u32,
                r.h as u32,
            ]);
            records.extend(match op {
                Op::Fill(c, r, t) => [0, rgba(c), r.to_bits(), t.to_bits(), 0, 0, 0, 0, 0, 0],
                Op::Bitmap(i, w, h, color) => [
                    if color.is_some() { 2 } else { 1 },
                    color.map_or(0, rgba),
                    (i / 4) as u32,
                    w,
                    h,
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
                Op::Push(r) => [3, 0, r.to_bits(), 0, 0, 0, 0, 0, 0, 0],
                Op::Pop(r) => [4, 0, r.to_bits(), 0, 0, 0, 0, 0, 0, 0],
                Op::Shadow(c, r, b, br, blur) => [
                    5,
                    rgba(c),
                    r.to_bits(),
                    blur.to_bits(),
                    b.x as u32,
                    b.y as u32,
                    b.w as u32,
                    b.h as u32,
                    br.to_bits(),
                    0,
                ],
            });
        }
        let start = 4 + bins.len() + 1;
        let base = (start + count) as u32;
        let mut words = vec![width, height, rgba(self.background), cols];
        words.resize(start, 0);
        for (i, bin) in bins.into_iter().enumerate() {
            words[4 + i] = words.len() as u32;
            words.extend(bin.into_iter().map(|i| base + i));
        }
        words[start - 1] = base;
        words.extend(records);
        Some(words)
    }
}

impl GpuPainter {
    fn render(&self, list: &Recording, fb: &mut Framebuffer) -> Option<()> {
        let words = list.encode(fb.width, fb.height)?;
        // A device may disappear between recording and submission. Keep failed
        // allocations recoverable, including a missing initial mapping.
        let input = |contents: &[u8]| {
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: contents.len() as u64,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: true,
            });
            buffer
                .get_mapped_range_mut(..)
                .ok()?
                .slice(..)
                .copy_from_slice(contents);
            buffer.unmap();
            Some(buffer)
        };
        let commands = input(bytemuck::cast_slice(&words))?;
        let data = input(if list.data.is_empty() {
            &[0; 4]
        } else {
            &list.data
        })?;
        let size = u64::from(fb.stride) * u64::from(fb.height);
        let buffer = |usage| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let surface = buffer(wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC);
        let staging = buffer(wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST);
        if self.failed.load(Ordering::Relaxed) {
            return None;
        }
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: commands.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: data.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: surface.as_entire_binding(),
                },
            ],
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(fb.width.div_ceil(TILE), fb.height.div_ceil(TILE), 1);
        }
        encoder.copy_buffer_to_buffer(&surface, 0, &staging, 0, size);
        let submission = self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        staging.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = tx.send(result);
        });
        if self
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: Some(std::time::Duration::from_secs(5)),
            })
            .is_err()
        {
            self.failed.store(true, Ordering::Relaxed);
            return None;
        }
        rx.try_recv().ok()?.ok()?;
        if self.failed.load(Ordering::Relaxed) {
            return None;
        }
        fb.pixels.clear();
        fb.pixels
            .extend_from_slice(&staging.get_mapped_range(..).ok()?);
        staging.unmap();
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use wgpu::naga::{
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };

    #[test]
    fn validate_page_shader_without_an_adapter() {
        let module = wgsl::parse_str(include_str!("page.wgsl")).unwrap();
        Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap();
    }
}

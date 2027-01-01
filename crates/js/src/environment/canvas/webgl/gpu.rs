//! Offscreen WebGL targets. Keep both attachments resident until a canvas
//! snapshot or readPixels needs the color buffer.
use super::{
    surface::{Surface, Vertex},
    Color, Gl, Rect, LESS, TRIANGLES,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use wgpu::*;

type Inputs = [Color; 2];
const COLOR: TextureFormat = TextureFormat::Rgba8Unorm;
const DEPTH: TextureFormat = TextureFormat::Depth32Float;

pub(super) struct Gpu {
    device: Device,
    queue: Queue,
    lost: Arc<AtomicBool>,
    color: Texture,
    depth: Texture,
    params: Buffer,
    vertices: Buffer,
    pipelines: [(RenderPipeline, BindGroup); 4],
    pub(super) active: bool,
    dirty: bool,
    draws: u64,
}

fn targets(device: &Device, [w, h]: [usize; 2]) -> (Texture, Texture) {
    let texture = |format, usage| {
        device.create_texture(&TextureDescriptor {
            label: Some("WebGL drawing buffer"),
            size: Extent3d {
                width: w.max(1) as u32,
                height: h.max(1) as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT | usage,
            view_formats: &[],
        })
    };
    (
        texture(COLOR, TextureUsages::COPY_SRC),
        texture(DEPTH, TextureUsages::COPY_SRC),
    )
}

impl Gpu {
    pub fn new(size: [usize; 2]) -> Option<Self> {
        if Instance::enabled_backend_features().is_empty()
            || std::env::var("BROWSER_WEBGL_BACKEND").as_deref() == Ok("cpu")
        {
            return None;
        }
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle());
        let adapter =
            pollster::block_on(instance.request_adapter(&RequestAdapterOptions::default())).ok()?;
        let info = adapter.get_info();
        let software_test = cfg!(test)
            && info.device_type == DeviceType::Cpu
            && std::env::var("BROWSER_WEBGL_BACKEND").as_deref() == Ok("test-software");
        if !software_test
            && !matches!(
                info.device_type,
                DeviceType::IntegratedGpu | DeviceType::DiscreteGpu | DeviceType::VirtualGpu
            )
        {
            return None;
        }
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).ok()?;
        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        device.set_device_lost_callback(move |_, _| flag.store(true, Ordering::Release));
        let flag = lost.clone();
        device.on_uncaptured_error(Arc::new(move |error| {
            eprintln!("WebGL device error: {error}");
            flag.store(true, Ordering::Release);
        }));
        let module = device.create_shader_module(include_wgsl!("gpu.wgsl"));
        let (color, depth) = targets(&device, size);
        let params = buffer(&device, 16, BufferUsages::UNIFORM);
        let attributes = vertex_attr_array![0 => Float32x4, 1 => Float32x4];
        // Color-only clears and draws without depth testing share state.
        let pipelines = [
            (false, CompareFunction::Always, ColorWrites::ALL),
            (true, CompareFunction::Less, ColorWrites::ALL),
            (true, CompareFunction::Always, ColorWrites::empty()),
            (true, CompareFunction::Always, ColorWrites::ALL),
        ]
        .map(|(write_depth, compare, write_mask)| {
            let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some("WebGL"),
                layout: None,
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(VertexBufferLayout {
                        array_stride: size_of::<Inputs>() as u64,
                        step_mode: VertexStepMode::Vertex,
                        attributes: &attributes,
                    })],
                },
                primitive: Default::default(),
                multisample: Default::default(),
                depth_stencil: Some(DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: Some(write_depth),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format: COLOR,
                        blend: None,
                        write_mask,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            });
            let group = device.create_bind_group(&BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                }],
            });
            (pipeline, group)
        });
        let vertices = buffer(&device, 3 * size_of::<Inputs>(), BufferUsages::VERTEX);
        let mut gpu = Self {
            device,
            queue,
            lost,
            color,
            depth,
            params,
            vertices,
            pipelines,
            active: true,
            dirty: false,
            draws: 0,
        };
        gpu.reset();
        if gpu.failed() {
            return None;
        }
        if diagnostics() {
            eprintln!(
                "WebGL adapter {:?} {:?} {}",
                info.backend, info.device_type, info.name
            );
        }
        Some(gpu)
    }
    pub fn poll_loss(&self) -> bool {
        self.failed() || self.device.poll(PollType::Poll).is_err() || self.failed()
    }
    fn failed(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }
    pub fn resize(&mut self, size: [usize; 2]) {
        self.active = true;
        if [self.color.width() as usize, self.color.height() as usize] != size {
            (self.color, self.depth) = targets(&self.device, size);
        }
        self.reset();
    }
    fn reset(&mut self) {
        self.clear(
            [0, 0, self.color.width() as i32, self.color.height() as i32],
            Some([0.; 4]),
            Some(1.),
        );
    }
    pub fn clear(&mut self, bounds: Rect, color: Option<Color>, depth: Option<f32>) {
        if color.is_none() && depth.is_none() {
            return;
        }
        let mut vertices = [[[0.; 4]; 2]; 3];
        for (v, [x, y]) in vertices.iter_mut().zip([[-1., -1.], [3., -1.], [-1., 3.]]) {
            v[0] = [x, y, depth.unwrap_or(1.) * 2. - 1., 1.];
        }
        for v in &mut vertices {
            v[1] = color.unwrap_or_default();
        }
        let data = [1., 1., 0., 0.];
        self.submit(
            if depth.is_none() {
                0
            } else if color.is_some() {
                3
            } else {
                2
            },
            bounds,
            data,
            &vertices,
        );
    }
    // Native vertex evaluation is shared with the CPU renderer. Accelerate
    // only fragments that are constant or a single interpolated varying.
    pub fn try_draw(
        &mut self,
        s: &Surface,
        mode: i32,
        vertices: &[Vertex],
        indices: &[usize],
        color: Option<Color>,
        varying: Option<usize>,
    ) -> bool {
        let depth = s.depth_test && s.has_depth;
        if mode!=TRIANGLES || s.cull || s.blend || s.stencil_test || s.mask!=[true;4]
            || s.polygon_offset.is_some() || s.depth_range!=[0.,1.]
            || depth && (s.depth_func!=LESS || !s.depth_mask)
            || color.is_none() && varying.is_none()
            || indices.len()>65536
            // A conservative upper bound. The CPU can clip more tightly.
            || indices.len()/3 > (1<<24)/(s.size[0]*s.size[1]).max(1)
            || vertices.iter().any(|v|v.position.iter().any(|n|!n.is_finite()))
        {
            return false;
        }
        let batch: Vec<_> = indices
            .iter()
            .map(|&i| {
                let v = vertices[i];
                [
                    v.position,
                    color.unwrap_or_else(|| v.color[varying.unwrap()]),
                ]
            })
            .collect();
        self.draw(&batch, s.viewport, s.bounds(), depth);
        true
    }
    fn draw(&mut self, vertices: &[Inputs], viewport: Rect, mut bounds: Rect, depth: bool) {
        let [x, y, w, h] = viewport;
        // Intersect with the original GL clip rectangle when mapping a
        // partially off-screen viewport into the full attachment.
        bounds[0] = bounds[0].max(x);
        bounds[1] = bounds[1].max(y);
        bounds[2] = bounds[2].min(x.saturating_add(w));
        bounds[3] = bounds[3].min(y.saturating_add(h));
        let (width, height) = (self.color.width() as f32, self.color.height() as f32);
        let data = [
            w as f32 / width,
            h as f32 / height,
            (2. * x as f32 + w as f32) / width - 1.,
            (2. * y as f32 + h as f32) / height - 1.,
        ];
        if self.submit(depth as usize, bounds, data, vertices) {
            self.draws += 1;
        }
    }
    fn submit(
        &mut self,
        index: usize,
        [l, b, r, t]: Rect,
        data: Color,
        vertices: &[Inputs],
    ) -> bool {
        if vertices.is_empty() || r <= l || t <= b || self.failed() {
            return false;
        }
        let bytes = bytemuck::cast_slice(vertices);
        if self.vertices.size() < bytes.len() as u64 {
            self.vertices = buffer(
                &self.device,
                bytes.len().next_power_of_two(),
                BufferUsages::VERTEX,
            );
        }
        self.queue.write_buffer(&self.vertices, 0, bytes);
        self.queue
            .write_buffer(&self.params, 0, bytemuck::cast_slice(&data));
        let (pipeline, group) = &self.pipelines[index];
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.color.create_view(&Default::default()),
                    depth_slice: None,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Load,
                        store: StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.depth.create_view(&Default::default()),
                    depth_ops: Some(Operations {
                        load: LoadOp::Load,
                        store: StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, group, &[]);
            pass.set_vertex_buffer(0, self.vertices.slice(..));
            pass.set_scissor_rect(l as u32, b as u32, (r - l) as u32, (t - b) as u32);
            pass.draw(0..vertices.len() as u32, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.dirty = true;
        true
    }
    pub fn snapshot(&mut self, out: &mut [u8]) -> bool {
        if !self.active || !self.dirty || out.is_empty() {
            return !self.failed();
        }
        if !self.read_attachment(&self.color, out) {
            self.lost.store(true, Ordering::Release);
            return false;
        }
        self.dirty = false;
        if diagnostics() {
            eprintln!("WebGL GPU readback after {} draw submissions", self.draws);
        }
        true
    }

    // Preserve both attachments when a draw needs the general rasterizer.
    // Re-enter the GPU path only after the drawing buffer is reset.
    pub fn fallback(&mut self, surface: &mut Surface) -> bool {
        if !self.snapshot(&mut surface.rgba)
            || (surface.has_depth
                && !self.read_attachment(&self.depth, bytemuck::cast_slice_mut(&mut surface.depth)))
        {
            self.lost.store(true, Ordering::Release);
            return false;
        }
        self.active = false;
        true
    }
    fn read_attachment(&self, attachment: &Texture, out: &mut [u8]) -> bool {
        let width = self.color.width() * 4;
        let pitch = width.next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
        let staging = self.device.create_buffer(&BufferDescriptor {
            label: None,
            size: u64::from(pitch) * u64::from(self.color.height()),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            attachment.as_image_copy(),
            TexelCopyBufferInfo {
                buffer: &staging,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            self.color.size(),
        );
        self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        staging.slice(..).map_async(MapMode::Read, move |result| {
            let _ = tx.send(result);
        });
        if self
            .device
            .poll(PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(10)),
            })
            .is_err()
            || !matches!(rx.try_recv(), Ok(Ok(())))
            || self.failed()
        {
            return false;
        }
        let Ok(bytes) = staging.slice(..).get_mapped_range() else {
            return false;
        };
        for (dest, row) in out
            .chunks_exact_mut(width as usize)
            .rev()
            .zip(bytes.chunks_exact(pitch as usize))
        {
            dest.copy_from_slice(&row[..width as usize]);
        }
        true
    }
}

impl Gl {
    pub(super) fn sync_gpu(&mut self) -> bool {
        self.gpu
            .as_mut()
            .is_none_or(|gpu| gpu.snapshot(&mut self.surface.rgba))
    }
}
fn buffer(device: &Device, size: usize, usage: BufferUsages) -> Buffer {
    device.create_buffer(&BufferDescriptor {
        label: None,
        size: size as u64,
        usage: usage | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
pub(super) fn diagnostics() -> bool {
    std::env::var_os("BROWSER_WEBGL_DIAGNOSTICS").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn webgl_full_buffer_matches_cpu_across_clipping_and_depth() {
        let size = [17, 13];
        let Some(mut gpu) = Gpu::new(size) else {
            assert!(!matches!(
                std::env::var("BROWSER_WEBGL_BACKEND").as_deref(),
                Ok("gpu" | "test-software")
            ));
            return;
        };
        let mut cpu = Surface::new(size);
        cpu.viewport = [2, 1, 8, 8];
        cpu.depth_test = true;
        let mut other = Surface::new(size);
        // Interpolate across clipped edges, reject farther and near-clipped
        // triangles, then let the nearer one replace the original gradient.
        for z in [0., 0.5, -2., -0.5] {
            let mut data = [[[0.; 4]; 2]; 3];
            for (v, [x, y]) in data.iter_mut().zip([[-1., -1.], [3., -1.], [-1., 3.]]) {
                v[0] = [x, y, z, 1.];
                v[1] = [
                    (x + 1.) / 4.,
                    (y + 1.) / 4.,
                    if z == 0. { 0. } else { 1. },
                    1.,
                ];
            }

            let triangle = data.map(|v| Vertex {
                position: v[0],
                color: [v[1]; 8],
                point_size: 1.,
            });
            assert!(gpu.try_draw(&cpu, TRIANGLES, &triangle, &[0, 1, 2], None, Some(0)));
            assert!(cpu.draw(
                triangle,
                &mut super::super::surface::DrawBudget::new(),
                &mut |v, _, _| Some(v[0])
            ));
            assert!(gpu.snapshot(&mut other.rgba));
            assert_eq!(other.rgba, cpu.rgba);
        }
        assert_eq!(gpu.draws, 4);
        assert!(gpu.fallback(&mut other));
        assert_eq!(other.rgba, cpu.rgba);
        assert!(other
            .depth
            .iter()
            .zip(cpu.depth)
            .all(|(a, b)| (a - b).abs() < 1e-6));
        assert!(!gpu.active);
        gpu.resize(size);
        assert!(gpu.active);
    }

    #[test]
    fn webgl_device_loss_is_sticky() {
        if let Some(gpu) = Gpu::new([4, 4]) {
            gpu.device.destroy();
            let _ = gpu.device.poll(PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(5)),
            });
            assert!(gpu.poll_loss());
            assert!(gpu.poll_loss());
        }
    }
}

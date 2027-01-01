//! Offscreen WebGL targets. Keep both attachments resident until a canvas
//! snapshot or readPixels needs the color buffer.
use super::{
    shader::{Expr, Input, Program},
    Color, Rect, MAX_ATTRIBUTES,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use wgpu::*;

pub(super) type Inputs = [Color; MAX_ATTRIBUTES];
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
        texture(DEPTH, TextureUsages::empty()),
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
        if !matches!(
            info.device_type,
            DeviceType::IntegratedGpu | DeviceType::DiscreteGpu | DeviceType::VirtualGpu
        ) {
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
        let params = buffer(&device, 128, BufferUsages::UNIFORM);
        let attributes = vertex_attr_array![
            0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4,
            4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4
        ];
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
        (self.color, self.depth) = targets(&self.device, size);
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
        let mut vertices = [[[0.; 4]; MAX_ATTRIBUTES]; 3];
        for (v, [x, y]) in vertices.iter_mut().zip([[-1., -1.], [3., -1.], [-1., 3.]]) {
            v[0] = [x, y, depth.unwrap_or(1.) * 2. - 1., 1.];
        }
        let mut data = [[0u32; 4]; 8];
        data[0] = [0, 1, 2, 3];
        data[2] = [4, 5, 6, 7];
        data[6] = color.unwrap_or_default().map(f32::to_bits);
        data[7] = [1f32.to_bits(), 1f32.to_bits(), 0, 0];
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
    pub fn draw(
        &mut self,
        p: &Program,
        vertices: &[Inputs],
        viewport: Rect,
        mut bounds: Rect,
        depth: bool,
    ) {
        let [x, y, w, h] = viewport;
        // Intersect with the original GL clip rectangle when mapping a
        // partially off-screen viewport into the full attachment.
        bounds[0] = bounds[0].max(x);
        bounds[1] = bounds[1].max(y);
        bounds[2] = bounds[2].min(x.saturating_add(w));
        bounds[3] = bounds[3].min(y.saturating_add(h));
        let mut data = [[0u32; 4]; 8];
        let mut encode = |slot: usize, expr: &Expr, literal: usize| {
            for (i, input) in expr.0.iter().enumerate() {
                data[slot][i] = match *input {
                    Input::Number(n) => {
                        data[slot + 3][i] = n.to_bits();
                        literal + i
                    }
                    Input::Attribute(a, c) => 4 * a + c,
                    Input::Varying(c) => c,
                    Input::Uniform(c) => 4 + c,
                } as u32;
            }
        };
        encode(0, &p.vertex.output, 32);
        if let Some(expr) = &p.vertex.varying_out {
            encode(1, expr, 36)
        }
        encode(2, &p.fragment.output, 8);
        data[6] = p.uniform.map(f32::to_bits);
        let (width, height) = (self.color.width() as f32, self.color.height() as f32);
        data[7] = [
            w as f32 / width,
            h as f32 / height,
            (2. * x as f32 + w as f32) / width - 1.,
            (2. * y as f32 + h as f32) / height - 1.,
        ]
        .map(f32::to_bits);
        if self.submit(depth as usize, bounds, data, vertices) {
            self.draws += 1;
        }
    }
    fn submit(
        &mut self,
        index: usize,
        [l, b, r, t]: Rect,
        data: [[u32; 4]; 8],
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
        if !self.dirty || out.is_empty() {
            return !self.failed();
        }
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
            self.color.as_image_copy(),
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
        self.dirty = false;
        if diagnostics() {
            eprintln!("WebGL GPU readback after {} draw submissions", self.draws);
        }
        true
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
    use super::super::Gl;
    use super::*;

    #[test]
    fn webgl_full_buffer_matches_cpu_across_clipping_and_depth() {
        use super::super::{
            shader,
            surface::{Surface, Vertex},
        };
        let size = [17, 13];
        let Some(mut gpu) = Gpu::new(size) else {
            assert_ne!(std::env::var("BROWSER_WEBGL_BACKEND").as_deref(), Ok("gpu"));
            return;
        };
        let vertex = "attribute vec3 xyz; attribute vec4 col; varying vec4 v;
                      void main(){gl_Position=vec4(xyz,1.); v=col;}";
        let fragment = "precision highp float; varying vec4 v; void main(){gl_FragColor=v;}";
        let program = Program::link(
            shader::compile(vertex, true).unwrap(),
            shader::compile(fragment, false).unwrap(),
        )
        .unwrap();
        let mut cpu = Surface::new(size, None);
        cpu.viewport = [2, 1, 8, 8];
        cpu.depth_test = true;
        let mut pixels = vec![0; cpu.rgba.len()];
        // Interpolate across clipped edges, reject farther and near-clipped
        // triangles, then let the nearer one replace the original gradient.
        for z in [0., 0.5, -2., -0.5] {
            let mut data = [[[0.; 4]; MAX_ATTRIBUTES]; 3];
            for (v, [x, y]) in data.iter_mut().zip([[-1., -1.], [3., -1.], [-1., 3.]]) {
                v[0] = [x, y, z, 1.];
                v[1] = [
                    (x + 1.) / 4.,
                    (y + 1.) / 4.,
                    if z == 0. { 0. } else { 1. },
                    1.,
                ];
            }
            gpu.draw(&program, &data, cpu.viewport, cpu.bounds(), true);
            let triangle = data.map(|v| Vertex {
                position: v[0],
                color: v[1],
            });
            assert!(cpu.draw(triangle, &mut 1024));
            assert!(gpu.snapshot(&mut pixels));
            assert_eq!(pixels, cpu.rgba);
        }
        assert_eq!(gpu.draws, 4);
    }

    #[test]
    fn webgl_device_loss_is_sticky_and_discards_the_old_frame() {
        let mut gl = Gl::new([4, 4]);
        gl.surface.rgba.fill(255);
        if let Some(gpu) = &gl.surface.gpu {
            gpu.device.destroy();
            let _ = gpu.device.poll(PollType::Poll);
            assert!(gpu.failed());
        } else {
            // Exercise the same terminal state on CPU-only CI.
            gl.lose();
        }
        assert!(gl.check_loss());
        assert!(gl.surface.gpu.is_none());
        assert!(gl.surface.rgba.iter().all(|&x| x == 0));
        assert_eq!(std::mem::take(&mut gl.error), 0x9242);
        assert!(gl.check_loss());
        assert_eq!(gl.error, 0);
    }
}

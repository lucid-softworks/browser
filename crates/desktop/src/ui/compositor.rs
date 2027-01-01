//! One device-local cache for the visible tab. Rune owns the render pass,
//! window, chrome and input. All page geometry arrives in device pixels.
use super::Browser;
use crate::worker::Frame;
use rune::compose::{Compositor, DeviceKey};
use wgpu::*;
mod damage;

pub(super) const PAGE: u32 = 0x50414745;

#[derive(Default)]
pub(super) struct PageCompositor {
    cache: Option<(DeviceKey, TextureFormat, Cache)>,
}

impl Compositor<Browser> for PageCompositor {
    fn render(&mut self, f: &mut rune::compose::Frame<'_, Browser>) {
        let key = f.device_key();
        let Some(frame) =
            f.rt.state
                .tab()
                .and_then(|t| t.snapshot.frame.clone())
                .filter(|f| f.layers.is_some())
        else {
            self.cache = None;
            f.draw_ui();
            return;
        };
        let clear = f.rt.clear_color();
        f.ui.prepare(
            f.device,
            f.queue,
            &mut f.rt.text.atlas,
            &f.rt.instances,
            f.size,
        );
        f.ui.draw_with(f.encoder, f.target, clear, &mut |pass, site| {
            if site.mark != PAGE {
                return;
            }
            if self
                .cache
                .as_ref()
                .is_none_or(|(k, format, _)| *k != key || *format != site.format)
            {
                self.cache = Some((key, site.format, Cache::new(f.device, site.format)));
            }
            let slot = Slot::from_site(site);
            self.cache
                .as_mut()
                .unwrap()
                .2
                .draw(f.device, f.queue, pass, &frame, slot);
        });
    }
}

struct Slot {
    rect: [f32; 4],
    clip: [f32; 4],
    size: [f32; 2],
    radius: f32,
}

impl Slot {
    fn from_site(site: &rune::render::EffectSite<'_>) -> Self {
        let [x, y, w, h] = site.instance.rect;
        let [u, v] = site.origin;
        let [l, t, r, b] = site.instance.clip;
        Self {
            rect: [x - u, y - v, w, h],
            clip: [l - u, t - v, r - u, b - v],
            size: site.size.map(|n| n as f32),
            // clip_rounded is independent of the background fill radii.
            radius: rune::render::unpack_clip_radii(site.instance.fade[3])[0].abs(),
        }
    }
}

struct Cache {
    pipeline: RenderPipeline,
    surfaces: Vec<Surface>,
    sequence: Option<u64>,
    viewport: [u32; 2],
}

impl Cache {
    fn new(device: &Device, format: TextureFormat) -> Self {
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("page surfaces"),
            source: ShaderSource::Wgsl(include_str!("compositor/page.wgsl").into()),
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("page compositor"),
            layout: None,
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(ColorTargetState {
                    format,
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            surfaces: Vec::new(),
            sequence: None,
            viewport: [0; 2],
        }
    }

    /// Returns RGBA payload bytes sent to the queue (excludes draw uniforms).
    fn draw(
        &mut self,
        device: &Device,
        queue: &Queue,
        pass: &mut RenderPass<'_>,
        frame: &Frame,
        slot: Slot,
    ) -> u64 {
        let layers = frame.layers.as_ref().unwrap();
        if self.viewport != [frame.width, frame.height] {
            self.surfaces.clear();
            self.viewport = [frame.width, frame.height];
        }
        let mut bytes = 0;
        let [x, y, w, h] = slot.rect;
        let (sx, sy) = (w / frame.width as f32, h / frame.height as f32);
        pass.set_pipeline(&self.pipeline);
        // The base is always first. Match the remaining textures independently
        // of paint order, consuming each at most once.
        for i in 0..=layers.overlays.len() {
            let (size, data, [a, b, c, d, e, f], opacity, [l, t, r, bottom], scroll) = if i == 0 {
                (
                    self.viewport,
                    frame.rgba.as_slice(),
                    [1., 0., 0., 1., 0., 0.],
                    1.,
                    [0, 0, frame.width as i32, frame.height as i32],
                    layers.scroll,
                )
            } else {
                let layer = &layers.overlays[i - 1];
                let fb = &layer.bitmap;
                (
                    [fb.width, fb.height],
                    fb.pixels.as_slice(),
                    layer.matrix,
                    layer.opacity,
                    layer.clip,
                    [0, 0],
                )
            };
            let node = i.checked_sub(1).and_then(|j| layers.overlays[j].node);
            if let Some(j) = self.surfaces[i..]
                .iter()
                .position(|s| s.node == node && s.size == size)
            {
                self.surfaces.swap(i, i + j);
            } else {
                self.surfaces
                    .insert(i, Surface::new(device, &self.pipeline, size, node));
            }
            let surface = &mut self.surfaces[i];
            let origin = [
                scroll[0].rem_euclid(size[0] as i32) as u32,
                scroll[1].rem_euclid(size[1] as i32) as u32,
            ];
            if self.sequence != Some(frame.sequence) {
                surface
                    .damage
                    .update(size, origin, data, |[x, y], [width, height], pixels| {
                        queue.write_texture(
                            TexelCopyTextureInfo {
                                origin: Origin3d { x, y, z: 0 },
                                ..surface.texture.as_image_copy()
                            },
                            pixels,
                            TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(size[0] * 4),
                                rows_per_image: None,
                            },
                            Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                        );
                        bytes += width as u64 * height as u64 * 4;
                    });
            }
            let clip = [
                slot.clip[0].max(x + l as f32 * sx),
                slot.clip[1].max(y + t as f32 * sy),
                slot.clip[2].min(x + r as f32 * sx),
                slot.clip[3].min(y + bottom as f32 * sy),
            ];
            let draw = [
                slot.rect,
                clip,
                [a, b, c, d],
                [e, f, sx, sy],
                [slot.size[0], slot.size[1], opacity, slot.radius],
                [origin[0] as f32, origin[1] as f32, 0., 0.],
            ];
            let mut data = [0; 96];
            for (out, value) in data
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(draw.into_iter().flatten())
            {
                out.copy_from_slice(&value.to_ne_bytes());
            }
            queue.write_buffer(&surface.params, 0, &data);
            pass.set_bind_group(0, &surface.group, &[]);
            pass.draw(0..6, 0..1);
        }
        self.surfaces.truncate(1 + layers.overlays.len());
        self.sequence = Some(frame.sequence);
        bytes
    }
}

struct Surface {
    size: [u32; 2],
    node: Option<usize>,
    texture: Texture,
    params: Buffer,
    group: BindGroup,
    damage: damage::Damage,
}

impl Surface {
    fn new(
        device: &Device,
        pipeline: &RenderPipeline,
        size: [u32; 2],
        node: Option<usize>,
    ) -> Self {
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("page surface"),
            size: Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::COPY_DST | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let params = device.create_buffer(&BufferDescriptor {
            label: Some("page geometry"),
            size: 96,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("page surface"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(
                        &texture.create_view(&Default::default()),
                    ),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        Self {
            size,
            node,
            texture,
            params,
            group,
            damage: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests;

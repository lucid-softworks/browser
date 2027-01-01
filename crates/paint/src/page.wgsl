// Recording::encode supplies the tile index and draw records. The surface
// stores one packed RGBA8 word per pixel, including on odd-width viewports.
@group(0) @binding(0) var<storage, read> scene: array<u32>;
@group(0) @binding(1) var<storage, read> images: array<u32>;
@group(0) @binding(2) var<storage, read_write> surface: array<u32>;

fn unpack(c: u32) -> vec4u {
    return (vec4u(c) >> vec4u(0, 8, 16, 24)) & vec4u(255);
}

fn pack(c: vec4u) -> u32 {
    return c.x | (c.y << 8u) | (c.z << 16u) | (c.w << 24u);
}

fn rect(i: u32) -> vec4i {
    return bitcast<vec4i>(vec4u(scene[i], scene[i+1], scene[i+2], scene[i+3]));
}

fn distance_to_edge(p: vec2f, shape: vec4f, radius: f32) -> f32 {
    let half_size = shape.zw * 0.5;
    let r = clamp(radius, 0., min(half_size.x, half_size.y));
    let d = abs(p - shape.xy - half_size) - half_size + r;
    return length(max(d, vec2f(0))) + min(max(d.x, d.y), 0.) - r;
}

@compute @workgroup_size(16,16)
fn paint(@builtin(global_invocation_id) id: vec3u, @builtin(workgroup_id) tile: vec3u) {
    if id.x >= scene[0] || id.y >= scene[1] { return; }
    let range = 4u + tile.y * scene[3] + tile.x;
    let p = vec2f(id.xy) + 0.5;
    var dst = unpack(scene[2]);
    var saved: array<u32, 8>;
    var depth = 0u;
    for (var n = scene[range]; n < scene[range+1]; n++) {
        let i = scene[n];
        if id.x < scene[i] || id.y < scene[i+1] || id.x >= scene[i+2] || id.y >= scene[i+3] {
            continue;
        }
        let bounds = rect(i+4);
        let shape = vec4f(bounds);
        let kind = scene[i+8];
        var src = unpack(scene[i+9]);
        let radius = bitcast<f32>(scene[i+10]);
        let width = bitcast<f32>(scene[i+11]);
        switch kind {
            case 0u: {
                if radius > 0. || width > 0. {
                    let r = clamp(radius, 0., min(shape.z, shape.w) * 0.5);
                    var coverage = floor(255. * saturate(0.5 - distance_to_edge(p, shape, r)) + 0.5);
                    if width > 0. {
                        let half_size = shape.zw * 0.5;
                        let d = abs(p - (shape.xy + half_size)) - (half_size - max(r, width));
                        let inner = length(max(d, vec2f(0))) + min(max(d.x, d.y), 0.) - max(0., r - width);
                        coverage = max(0., coverage - floor(255. * saturate(0.5 - inner) + 0.5));
                    }
                    src.a = src.a * u32(coverage) / 255u;
                }
            }
            case 1u, 2u: {
                let size = vec2u(scene[i+11], scene[i+12]);
                let pos = vec2u(vec2i(id.xy) - bounds.xy) * size / vec2u(bounds.zw);
                let index = pos.y * size.x + pos.x;
                let offset = scene[i+10];
                if kind == 1u {
                    src = unpack(images[offset + index]);
                } else {
                    let mask = images[offset + index / 4u];
                    src.a = src.a * ((mask >> ((index % 4u) * 8u)) & 255u) / 255u;
                }
            }
            case 3u: {
                saved[depth] = pack(dst);
                depth++;
                continue;
            }
            case 4u: {
                depth--;
                let old = vec4f(unpack(saved[depth]));
                let coverage = saturate(0.5 - distance_to_edge(p, shape, radius));
                dst = vec4u(floor(old + (vec4f(dst) - old) * coverage + 0.5));
                continue;
            }
            case 5u: {
                let border = vec4f(rect(i+12));
                let outside = saturate(distance_to_edge(p, border, bitcast<f32>(scene[i+16])) + 0.5);
                let edge = distance_to_edge(p, shape, radius);
                var coverage = max(0., outside - saturate(edge + 0.5));
                if width > 0. {
                    let t = saturate(0.5 - edge / (2. * max(width, 0.5)));
                    coverage = outside * t * t * (3. - 2. * t);
                }
                // Allow for reciprocal rounding in t at half-integer alpha ties.
                src.a = u32(floor(f32(src.a) * coverage + 0.50001));
            }
            default: { continue; }
        }
        // Match blend_over's integer truncation after each draw.
        let alpha = src.a;
        src.a = 255u;
        dst = (src * alpha + dst * (255u - alpha)) / 255u;
    }
    surface[id.y * scene[0] + id.x] = pack(dst);
}

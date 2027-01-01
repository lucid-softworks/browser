// The page and Rune both blend premultiplied sRGB. Keep the texture unorm:
// decoding it to linear here would darken translucent CSS colours.
struct Draw {
    rect: vec4f,
    clip: vec4f,
    linear: vec4f,
    translation_scale: vec4f,
    viewport: vec4f,
    ring: vec4f,
}
@group(0) @binding(0) var surface: texture_2d<f32>;
@group(0) @binding(1) var<uniform> draw: Draw;

struct Vertex {
    @builtin(position) pos: vec4f,
    @location(0) local: vec2f,
}

@vertex fn vs(@builtin(vertex_index) i: u32) -> Vertex {
    let quad = array(vec2f(0,0),vec2f(1,0),vec2f(0,1),vec2f(0,1),vec2f(1,0),vec2f(1,1));
    let local = quad[i] * vec2f(textureDimensions(surface));
    let page = mat2x2f(draw.linear.xy,draw.linear.zw)*local + draw.translation_scale.xy;
    let p = draw.rect.xy + page*draw.translation_scale.zw;
    return Vertex(vec4f(p/draw.viewport.xy*vec2f(2,-2)+vec2f(-1,1),0,1),local);
}

@fragment fn fs(v: Vertex) -> @location(0) vec4f {
    if any(v.pos.xy < draw.clip.xy) || any(v.pos.xy >= draw.clip.zw) {discard;}
    let half_size = draw.rect.zw*0.5;
    let radius = min(draw.viewport.w,min(half_size.x,half_size.y));
    let d = abs(v.pos.xy-draw.rect.xy-half_size) - half_size + radius;
    let distance = length(max(d,vec2f(0))) + min(max(d.x,d.y),0.) - radius;
    let coverage = clamp(0.5-distance,0.,1.);
    let texel = (vec2u(v.local)+vec2u(draw.ring.xy)) % textureDimensions(surface);
    return textureLoad(surface,texel,0) * (draw.viewport.z*coverage);
}

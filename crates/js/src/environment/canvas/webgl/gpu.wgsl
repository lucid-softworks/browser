// The native shader interpreter supplies clip positions and linear colors.
// Never send page-authored shader strings to the graphics driver.
@group(0) @binding(0) var<uniform> viewport: vec4f;
struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) color: vec4f,
}
@vertex fn vs(@location(0) p: vec4f, @location(1) color: vec4f) -> Vertex {
    // Row zero is WebGL's bottom row. Convert GL clip depth to [0,w].
    let xy = p.xy * viewport.xy + p.w * viewport.zw;
    return Vertex(vec4f(xy.x, -xy.y, (p.z + p.w) * 0.5, p.w), color);
}
@fragment fn fs(v: Vertex) -> @location(0) vec4f {
    return floor(clamp(v.color, vec4f(0.), vec4f(1.)) * 255. + vec4f(0.5)) / 255.;
}

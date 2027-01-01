// Each validated expression selects four components. Indices 0..31 address
// attributes, 32..35 address literal lanes. Fragment inputs use varying and
// uniform lanes 0..7 instead. No page strings enter the driver compiler.
struct Params {
    position: vec4u, varying_out: vec4u, fragment: vec4u,
    position_literals: vec4f, varying_literals: vec4f, fragment_literals: vec4f,
    color: vec4f, viewport: vec4f,
}
@group(0) @binding(0) var<uniform> params: Params;
struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) color: vec4f,
}
@vertex fn vs(
    @location(0) a: vec4f, @location(1) b: vec4f,
    @location(2) c: vec4f, @location(3) d: vec4f,
    @location(4) e: vec4f, @location(5) f: vec4f,
    @location(6) g: vec4f, @location(7) h: vec4f,
) -> Vertex {
    var inputs = array(a,b,c,d,e,f,g,h,params.position_literals,params.varying_literals);
    var v: Vertex;
    for (var i = 0u; i < 4u; i++) {
        let p = params.position[i];
        let t = params.varying_out[i];
        v.position[i] = inputs[p / 4u][p % 4u];
        v.color[i] = inputs[t / 4u][t % 4u];
    }
    // Row zero is WebGL's bottom row. Convert GL clip depth to [0,w].
    let p = v.position;
    let xy = p.xy * params.viewport.xy + p.w * params.viewport.zw;
    v.position = vec4f(xy.x, -xy.y, (p.z + p.w) * 0.5, p.w);
    return v;
}
@fragment fn fs(v: Vertex) -> @location(0) vec4f {
    var inputs = array(v.color, params.color, params.fragment_literals);
    var result: vec4f;
    for (var i = 0u; i < 4u; i++) {
        let t = params.fragment[i];
        result[i] = inputs[t / 4u][t % 4u];
    }
    // Match the CPU byte conversion at half-integer values.
    return floor(clamp(result, vec4f(0.), vec4f(1.)) * 255. + vec4f(0.5)) / 255.;
}

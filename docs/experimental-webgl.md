# Experimental software WebGL

The default build returns null for WebGL contexts. Enable a small CPU-rendered
WebGL 1 subset with `cargo build -p webdriver --features experimental-webgl`.
It runs entirely in Rust using the ordinary canvas paint path. WebGL 2 and
offscreen WebGL are unavailable.

The subset renders indexed and unindexed triangles from floating-point vertex arrays.
Vertex shaders can assign `gl_Position` and one vec4 varying from vector
attributes and numeric literals. Fragment shaders can assign `gl_FragColor`
from a vec4 varying, uniform or constant. Unsupported shader constructs fail
compilation with an info log. The renderer clips in homogeneous coordinates
and supports a viewport, scissor, LESS depth testing and RGBA8 readback.
The drawing buffer retains straight-alpha pixels and a floating-point depth
buffer. It has no multisampling or stencil buffer.

Element arrays accept unsigned bytes and shorts. Enabling
`OES_element_index_uint` also permits 32-bit unsigned indices.

This experiment lacks textures, blending, resource deletion,
general GLSL expressions and many other WebGL methods. Applications requiring a
complete WebGL implementation may still fail during initialization. Resource
limits include 4096 pixels per axis, 4 megapixels per framebuffer, 16 MiB of
buffer storage per context, 16 MiB per readback view, 1 MiB of shader
source per context, four live contexts per realm, 1024 handles of each type
and 65536 vertices per draw. Use the feature for controlled experiments only.

Run `cargo test -p engine -p js --features experimental-webgl --lib webgl`
for the triangle, readback and clipping regressions. Run
`cargo test -p engine --lib webgl` to check default feature detection.

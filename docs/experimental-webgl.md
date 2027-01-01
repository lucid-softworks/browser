# Experimental WebGL

The default build returns null for WebGL contexts. Enable a small
WebGL 1 subset with `cargo build -p webdriver --features experimental-webgl`.
The Rust implementation presents through the ordinary canvas paint path.
WebGL 2 and OffscreenCanvas WebGL are unavailable.

Each context tries a hardware adapter through wgpu (Vulkan, Metal or DX12).
Without a usable adapter or device it uses the CPU rasterizer. Set
`BROWSER_WEBGL_BACKEND=cpu` to force software. Set
`BROWSER_WEBGL_DIAGNOSTICS=1` to log the selected adapter and the number
of draw submissions at GPU readback. Only the generic renderer name is
available through `getParameter(RENDERER)`.

Both paths use the same native validation, index decoding, shader parser and
clipped bounding-box budget of 16,777,216 samples per draw. The GPU path
packs validated attributes in draw order and passes component selectors and
literal values to fixed vertex and fragment shaders. No page source goes to
the graphics driver. Color and depth stay on the device between draws.
Canvas snapshots and `readPixels` synchronize a cached RGBA8 copy.

If a device fails after initialization, the affected context discards its
attachments, reports `isContextLost()` and returns `CONTEXT_LOST_WEBGL`
once from `getError()`. Later draws are ignored. Create a new canvas to
retry adapter selection. This subset does not restore lost contexts.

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

## Verification

Run the same fixtures twice on a machine with a graphics driver. The GPU
test setting makes an unexpected fallback fail the parity test.

```sh
BROWSER_WEBGL_BACKEND=cpu cargo test -p engine -p js --features experimental-webgl --lib webgl
BROWSER_WEBGL_BACKEND=gpu BROWSER_WEBGL_DIAGNOSTICS=1 cargo test -p engine -p js --features experimental-webgl --lib webgl -- --nocapture
```

On Linux, set `VK_DRIVER_FILES=/nonexistent` and leave the backend unset
to exercise automatic fallback with no Vulkan driver. Check for the CPU
diagnostic. Run `cargo test -p engine --lib webgl` for default detection.

For timing, build the engine tests once and run the resulting test executable
under GNU time for each backend. The benchmark warms up, then measures 60
frames of eight indexed draws into a 512 × 512 buffer with a synchronous
pixel read per frame. It reports median frame time. GNU time includes setup
and teardown in the process CPU totals.

```sh
cargo test -p engine --features experimental-webgl --lib --no-run
# Set ENGINE_TEST to the executable Cargo printed above.
for backend in cpu gpu; do
  BROWSER_WEBGL_BACKEND=$backend env time -f '%U user %S system %P CPU' \
    "$ENGINE_TEST" webgl_repeated_indexed_frames --ignored --nocapture
done
```

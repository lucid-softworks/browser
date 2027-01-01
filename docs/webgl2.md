# Experimental WebGL 2

Build with `cargo build -p webdriver --features experimental-webgl`. The
feature enables the native `WebGL2RenderingContext` interface and
`getContext("webgl2")` on HTML canvases and main-thread offscreen canvases.
Default builds expose [WebGL 1](experimental-webgl.md) and return null for
WebGL 2. Requesting a different mode after creating a context returns null.

## Rendering and validation

WebGL 2 runs in a separate software renderer. The existing WebGL 1 GPU
option does not accelerate WebGL 2. Both versions use the same native
resource interface registry. A buffer from another context retains its
JavaScript type but cannot be bound in the receiving context.

The WebGL 2 renderer compiles GLSL ES 3.00 and accepts GLSL ES 1.00
shaders. It supports vertex array objects, instanced draws, indexed
uniform buffer ranges, transform feedback, integer attributes, 3D and
array textures, multiple render targets, framebuffer blits and pixel
pack and unpack buffers. The renderer checks resource ownership, buffer
bounds, framebuffer completeness and shader version compatibility.

The renderer is experimental. Shader support is incomplete, workers
cannot render WebGL 2, and some DOM image conversions and video uploads
need further integration. A context can hold 16 MiB of buffers and
96 MiB of color images. The maximum drawing buffer has 4,194,304 pixels.
Large JavaScript views can supply smaller ranges without copying the
entire view.

## Reproduce the checks

Run the Rust tests from the repository root.

```sh
cargo test -p engine -p js --features experimental-webgl --lib -- webgl
cargo test -p engine --lib -- webgl2_stays_experimental
```

The [issue #1819](https://github.com/lucid-softworks/browser/issues/1819)
example is `webgl2_instanced_framebuffer_readback_and_blit` in
[the engine regressions](../crates/engine/src/tests/webgl2.rs). Its vertex
shader reads an instanced shift and uses `gl_InstanceID`. The fragment
shader reads a std140 uniform block. The test verifies an RGBA8 attachment,
reads back two distinct colors and an untouched transparent corner, then
blits to the canvas. It also checks missing indices, a short uniform range
and attempts to draw past the instance data.

To run an unmodified [Khronos WebGL 2.0.0 suite](https://registry.khronos.org/webgl/sdk/tests/webgl-conformance-tests.html?version=2.0.0)
page, set `TESTS` to the checkout's `sdk/tests` directory.

```sh
cargo run -p engine --features experimental-webgl --example webgl_suite -- \
  "$TESTS/conformance2/rendering/draw-buffers.html"
```

For shared pages that select their context using URL parameters, serve
the tests directory over loopback HTTP and set `WEBGL_TEST_PORT` to its
port. The runner appends `webglVersion=2&quiet=1`. Its output gives the
completion flag followed by passing and failing assertion counts.
A missing completion signal is an incomplete result, even with zero
failures. `WEBGL_TEST_WAIT_SECONDS` controls the wait for asynchronous
tests. Some tests skip optional formats or extensions.

# WebGL 1

Default builds expose `webgl` and `experimental-webgl` on HTML and offscreen
canvases. Both names select the same context. A canvas with a 2D context
cannot also create a WebGL context. The `experimental-webgl` Cargo feature
enables optional GPU acceleration. WebGL 2 is
outside the scope of [Browser #1817](https://github.com/lucid-softworks/browser/issues/1817).

**Compatibility is incomplete.** Successful context creation does not imply
that arbitrary GLSL ES 1.00 shaders or applications will run. See the
[conformance results](webgl-conformance.md) before relying on this renderer.

## Optional acceleration

With `--features experimental-webgl`, wgpu can rasterize triangles on a
hardware adapter for alpha-enabled contexts. The native vertex interpreter
supplies clip positions and colors. Eligible draws use a constant fragment
color or a directly interpolated vec4 varying. Unsupported draws on the
default framebuffer transfer color and depth to the software renderer
for the rest of the frame. Device loss triggers context loss.

Set `BROWSER_WEBGL_BACKEND=cpu` to force software rendering or
`BROWSER_WEBGL_DIAGNOSTICS=1` to log adapter selection. Run the hardware
parity test with an available GPU. The unit test also accepts
`test-software` to exercise wgpu with a software Vulkan adapter.

```sh
cargo test -p engine -p js --lib --features experimental-webgl webgl
BROWSER_WEBGL_BACKEND=gpu cargo test -p js --lib --features experimental-webgl webgl_full_buffer
```

## Implementation

The native bindings and software renderer live in
`crates/js/src/environment/canvas/webgl/`. Each context owns its resource
pools, error state, drawing buffer and extension state. A native registry uses weak
handles to track resource interfaces independently of JavaScript prototypes,
deletion and context loss. The registry is shared across realms in one
interpreter so a page can upload a bitmap transferred from a worker.
WebGL resource labels stay with their wrappers across deletion and pool reuse.
Uniform locations record the owning program and
its link generation. Relinking invalidates previously issued locations.
Web IDL argument checks precede context ownership checks.
A private WeakMap keeps bound objects reachable from the
context, attached shaders from their programs and attached images from their
framebuffers. Deleting a shader attached to a program or a program still in
use defers destruction until those references are released. The
`WEBGL_lose_context` extension queues loss and restoration events. Restoration
requires canceling the loss event and creates fresh state with invalidated
old handles. Up to four contexts per realm keep live software surfaces.
When another context needs storage, the least recently used live context
loses its resources and receives a queued loss event.

The shader compiler emits instructions interpreted per vertex and fragment.
It handles arithmetic, swizzles, vectors, matrices, uniforms, varyings,
texture sampling, conditionals, helper functions and bounded counted loops.
Both stages read `gl_DepthRange` from the current draw state.
The compiler folds scalar arithmetic and constant array bounds.
Conditional preprocessing supports integer operators, `defined`, `#elif`
and short-circuit evaluation. The preprocessor expands object-like and
function-like macros and tracks source lines across `#line` directives.
Both macro expansion and expression nesting are bounded. The compiler unrolls
short counted loops and compiles longer loops or loops with `break` or
`continue` once with a bounded iteration count. Loop indices can be integers
or floats. The compiler keeps independent registers for array elements
and structure fields and snapshots aliases before each loop update.
Shader work limits account for repeated instructions in nested loops.
A prototype can declare a helper before `main` and define it afterward.
Helpers support void returns and fixed-size array parameters. For `out`
and `inout` parameters, the compiler captures the destination during argument
evaluation and copies the result back on return. Destinations can include
structure fields, array elements, matrix columns and swizzles.
Structure fields are compiled into registers. Local and
uniform structures can nest up to four levels and contain fixed-size arrays.
The linker checks uniform precision, structure field order, varying array
lengths and invariance across stages. The compiler packs varying components
into eight four-component vectors. Arrays use consecutive rows and matrix
columns occupy separate rows. Texture lookups support projected coordinates,
explicit mip levels in vertex shaders and bias in fragment shaders.
Check compile and link status and the corresponding info logs. The compiler
does not implement the entire language. Examples of gaps include some overload
resolution, compound types, preprocessor behavior, type checking and
precision rules.

For independent triangles with blending, depth and stencil tests disabled,
the rasterizer can skip earlier duplicates with identical positions and
varyings. It clips triangles in homogeneous coordinates, interpolates
varyings with perspective correction and applies polygon offset, scissor,
depth, stencil, blending and write masks. When the shader's color and discard
decision are constant across a draw, the renderer evaluates them once.
Triangles share a subpixel grid and an edge ownership rule so shared
edges blend once. Per-fragment tests and blending still apply. Two triangles covering the
viewport can use a bulk fill when the render state permits it.

The texture path supports 2D and cube maps,
packed formats, subimages, copying, filtering and mipmaps. Framebuffers can
target textures or renderbuffers. Color and depth writes respect the
attachment precision. A texture that lacks required mip levels samples
as opaque black and cannot cause a sampling feedback loop.

The rasterizer bounds coverage tests separately from fragment shader work.
Only covered samples consume the fragment shader budget. Indexed draws
reuse transformed vertices within the draw call. For expensive vertex
shaders the renderer can also reuse results for identical attribute values
within that draw. Unsigned byte
and short indices work by default. Request `OES_element_index_uint` for
unsigned int indices. With `OES_vertex_array_object`, each array keeps its
own attribute pointers, enable flags and element buffer. Deleting a buffer
detaches it from the active array. Inactive arrays retain their references.

`OES_texture_float` stores 32-bit channels without clamping. Floating-point
textures support nearest sampling and explicitly uploaded mip levels.
Linear filtering and floating-point render targets require separate
extensions that this renderer does not expose. Context restoration resets
both the extension state and resource bindings.

`readPixels` uses a lower-left origin. It preserves row padding and bytes
outside the intersection of the requested rectangle with the framebuffer.
Canvas submission converts the image to top-down straight RGBA for the
existing paint path. With the default
`preserveDrawingBuffer: false`, read pixels in the same task as the draw
before submission. The compositor keeps its submitted image across repaints.
With preservation enabled the drawing buffer retains its contents as well.
Detached canvases retain their pixels across page paints. Reassigning an
unchanged dimension preserves WebGL color, depth and stencil. Oversized canvases
keep their DOM dimensions. The drawing buffer scales down to fit its limits
and a resize leaves the current viewport unchanged.

The default drawing buffer reports RGBA8 for alpha contexts and RGB8
for opaque contexts. `drawingBufferStorage` resizes an alpha context
without changing the canvas dimensions or viewport. The drawing buffer
and texture unpack color spaces default to sRGB. Selecting Display P3
for the drawing buffer clears it. Image consumers convert its pixels
to their target space while `readPixels` returns stored channel values.
Setting `UNPACK_COLORSPACE_CONVERSION_WEBGL` to `NONE` disables texture
upload conversion. Raw typed-array uploads keep their original values.

Image uploads use decoded frames shared by the engine with the script realm.
Raster images supply their intrinsic dimensions after EXIF orientation.
A transferred OffscreenCanvas presents through its connected HTML placeholder.
Drawing one canvas into another captures the source pixels at draw time. For retained SVG sources,
the renderer uses the image element's explicit dimensions when provided.
An SVG with only a viewBox supplies an aspect ratio and needs dimensions
before upload. A canvas without a rendering context supplies transparent
black pixels and remains free to select a context afterward.
Image access is checked using the response origin and request credentials.
Anonymous cross-origin requests omit cookies. Different credential modes
use separate requests even for identical URLs. A restricted image drawn into
a 2D canvas also restricts subsequent reads from that canvas. Bitmap sources
can be created from blobs, images, canvases, image data and other bitmaps.
Their orientation and alpha options take precedence over WebGL unpack flags.
When the engine supplies a font, a canvas texture upload includes text drawn
in the same task, even before the first page paint.

Video uploads use the current decoded frame at its intrinsic display size,
including MP4 display rotation. This works for detached videos and nested
`source` elements. The `play()` promise for progressive video settles after
the first frame becomes available or decoding fails. Longer clips use the
streaming decoder with a bounded reorder queue. The progressive path is
limited to supported AVC tracks in MP4 files up to 4 MiB. Readback requires
a data URL or a direct same-origin response. MediaSource video uploads and
cross-origin video grants remain unsupported.

There is no multisampling. Known limitations include redirected images,
texture level selection, rasterization coverage, validation
and resource reclamation. Mip selection uses approximate gradients and
does not track arbitrary shader transformations of texture coordinates.
Redirect chains lack per-hop access information,
so redirected network images are restricted. Limits include 4096 pixels
per axis, 4 megapixels per drawing buffer, 16 MiB of buffer storage and
64 MiB of texture storage per context, 1024 live slots per pooled resource type,
65,536 distinct transformed vertices and 1,048,576 indices per draw.
Shader and rasterization work also have explicit budgets.

## Verification

Run from the repository root with default features.

```sh
cargo test -p engine -p js --lib webgl
cargo build -p webdriver
python3 scripts/webgl-conformance.py /path/to/WebGL/sdk/tests target/debug/webdriver \
    --workers 4 --timeout 180 > webgl-results.jsonl
```

The engine quad regression checks four exact RGBA samples after texturing
and blending, and checks the orientation and colors of the composited
engine framebuffer after repaint. Other regressions cover invalid arguments,
context ownership, framebuffer completeness, deletion, context restoration,
subimage uploads, video playback, bitmap orientation and alpha, text in canvas snapshots,
oversized canvases, context eviction, projected textures, shader diagnostics
and image access across two loopback origins.

On Linux with Xvfb and a working Rune graphics backend, run the desktop
check on a fresh virtual screen. The optional capture is an X11 window dump.

```sh
cargo build -p browser-desktop
python3 scripts/test-webgl-desktop.py target/debug/browser --capture target/quad.xwd
```

The [desktop fixture](../crates/engine/tests/fixtures/webgl-quad.html)
draws an indexed quad using two triangles and a half-opacity texture.
It turns the margin green only when all 65,536 readback pixels match.
The [screen check](../scripts/test-webgl-desktop.py) verifies that marker
and compares every visible RGB pixel of the quad in the X server framebuffer.

Use an unmodified checkout of [Khronos WebGL](https://github.com/KhronosGroup/WebGL).
The runner serves the checkout on loopback, expands the WebGL 1.0.4 manifests
and drives Browser through WebDriver. To rerun particular pages, supply their
paths relative to `sdk/tests` after the executable. Each JSON line contains a
page path, outcome, assertion counts when available and a diagnostic excerpt.

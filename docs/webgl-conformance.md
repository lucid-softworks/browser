# WebGL 1.0.4 conformance run

Browser's default Linux debug build ran the unmodified
[Khronos manifest](https://github.com/KhronosGroup/WebGL/tree/2b9666b8a8d14939e0f3133b6b1e74f0e41b8d4b/sdk/tests)
through the [WebDriver runner](../scripts/webgl-conformance.py).
See [reproduction instructions](experimental-webgl.md#verification).

Of 971 pages, **968 passed**. One reported two failed assertions, one
completed without assertions and one hit a WebDriver script timeout.
No pages were classified as incomplete. The timed-out page passed all
92 checks in isolation. This brings the number of distinct pages with a
passing result to **969** including retries. The table covers the first
run only.

A pass requires a harness completion signal or legacy final status, at least
one passed assertion and zero reported failures. Pages that check optional
extensions can pass when the extension is unavailable. This diagnostic run
does not establish certification.

The runner used four workers and allowed 180 seconds after navigation for
completion and 180 seconds per WebDriver request. Browser also enforces
an internal script execution deadline. The lists below include every page
without a pass, relative to `sdk/tests`.

## Textured quad

The engine regression `webgl_textured_quad_blends_once_and_paints_top_down`
passed in the default workspace build. A second check used the same fixture
with a 256 × 256 canvas and sampled columns and rows 32 and 223. The WebDriver
element screenshot matched the expected color at all 65,536 pixels. The four
`readPixels` samples matched the corresponding screenshot positions after
reversing the vertical axis. The screenshot exercises the composited engine
framebuffer.

A separate check launched the default Linux desktop browser on Xvfb
using Mesa software rendering for the desktop shell. The
[desktop fixture](../crates/engine/tests/fixtures/webgl-quad.html)
linked a program and drew two indexed triangles with a 2 × 2 texture
at half opacity over opaque blue. The fixture checked all 65,536 RGBA
pixels using `readPixels`. The screen check found the quad at (297, 96)
and verified its entire 256 × 256 RGB region in the X server framebuffer.
This verifies window presentation on a virtual display. Hardware
acceleration and physical monitor output were outside the test.

| Screenshot position | Expected and observed RGBA |
| --- | --- |
| Top left | 128, 128, 128, 255 |
| Top right | 128, 128, 255, 255 |
| Bottom left | 128, 0, 128, 255 |
| Bottom right | 0, 128, 128, 255 |

## Additional API checks

An audit against [Khronos WebGL 1 IDL](https://github.com/KhronosGroup/WebGL/blob/2b9666b8a8d14939e0f3133b6b1e74f0e41b8d4b/specs/latest/1.0/webgl.idl)
checked the default WebDriver build on both HTML and offscreen canvases.
All 137 operation names and arities, 297 constant values and six context
attributes were present. Labels on all six WebGLObject resource types
retained their values after deletion. These checks cover interface shape
and selected behavior.

The manifest comments out `conformance/canvas/drawingbuffer-storage-test.html`.
An independent run passed all 20 checks on that page. It is excluded from
the 971-page totals.

## Results by group

| Directory | Passed | Failed | Incomplete | Empty | Driver errors |
| --- | ---: | ---: | ---: | ---: | ---: |
| `conformance/attribs/` | 16 | 0 | 0 | 0 | 0 |
| `conformance/buffers/` | 13 | 0 | 0 | 0 | 0 |
| `conformance/canvas/` | 17 | 0 | 0 | 0 | 1 |
| `conformance/context/` | 21 | 0 | 0 | 0 | 0 |
| `deqp/` | 31 | 0 | 0 | 0 | 0 |
| `conformance/extensions/` | 52 | 0 | 0 | 0 | 0 |
| `conformance/glsl/` | 315 | 1 | 0 | 0 | 0 |
| `conformance/limits/` | 5 | 0 | 0 | 0 | 0 |
| `conformance/misc/` | 17 | 0 | 0 | 0 | 0 |
| `conformance/more/` | 52 | 0 | 0 | 1 | 0 |
| `conformance/offscreencanvas/` | 12 | 0 | 0 | 0 | 0 |
| `conformance/ogles/` | 141 | 0 | 0 | 0 | 0 |
| `conformance/programs/` | 12 | 0 | 0 | 0 | 0 |
| `conformance/reading/` | 3 | 0 | 0 | 0 | 0 |
| `conformance/renderbuffers/` | 7 | 0 | 0 | 0 | 0 |
| `conformance/rendering/` | 44 | 0 | 0 | 0 | 0 |
| `conformance/state/` | 9 | 0 | 0 | 0 | 0 |
| `conformance/textures/` | 164 | 0 | 0 | 0 | 0 |
| `conformance/typedarrays/` | 7 | 0 | 0 | 0 | 0 |
| `conformance/uniforms/` | 30 | 0 | 0 | 0 | 0 |

## Finished with failures (1)

```text
Failed  Passed  Page
     2       1  conformance/glsl/misc/shader-with-double-underscore.html
```

## Completed without assertions (1)

```text
conformance/more/functions/bindFramebufferLeaveNonZero.html
```

## WebDriver errors (1)

```text
conformance/canvas/draw-static-webgl-to-multiple-canvas-test.html
```

## Follow-up checks

Each retry used one worker, the same executable and the same fixtures.
After the other suite workers exited, the canvas page passed all 92 assertions.

The shader failure reproduced. The reserved-word page rejects `__foo`
and `foo__bar` and passed all 761 checks. The double-underscore page
expects `foo__bar` to compile in both stages. It also declares an
attribute in the fragment shader. Browser rejects double underscores
in identifiers and rejects fragment attributes. Both diagnostics remain
visible in this run.

The framebuffer page again finished without assertions. It binds a
non-default framebuffer and leaves it bound for garbage collection to
exercise a historical crash. Browser stayed running. The runner requires
an assertion to count a pass.

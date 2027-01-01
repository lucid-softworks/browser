#!/usr/bin/env python3
"""Verify WebGL readback and the visible desktop window on a private Xvfb screen."""

import argparse
import contextlib
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import time

FIXTURE = Path(__file__).resolve().parents[1] / "crates/engine/tests/fixtures/webgl-quad.html"


def check_screen(data):
    # Xvfb -fbdir writes a network-order XWD header, color table, then
    # native-order pixels. Ignore the unused high byte of each XRGB word.
    header = struct.unpack_from(">25I", data)
    if (
        header[1:4] != (7, 2, 24)
        or header[11] != 32
        or header[14:17] != (0xFF0000, 0xFF00, 0xFF)
    ):
        raise RuntimeError("Expected an XWD TrueColor screen at depth 24")
    stride = header[12]
    start = header[0] + header[19] * 12
    frame = data[start:]
    if len(frame) < stride * header[5]:
        return None

    def pixel(r, g, b):
        return bytes([b, g, r]) if header[7] == 0 else bytes([r, g, b])

    # The fixture turns the margin green only after checking every RGBA
    # byte via readPixels. Locate the quad independently of browser chrome.
    margin = pixel(225, 247, 235)
    top = margin + pixel(128, 128, 128) * 128 + pixel(128, 128, 255) * 128
    bottom = margin + pixel(128, 0, 128) * 128 + pixel(0, 128, 128) * 128
    first = 0 if header[7] == 0 else 1
    rgb = bytearray(len(frame) // 4 * 3)
    for channel in range(3):
        rgb[channel::3] = frame[first + channel::4]
    row_bytes = stride // 4 * 3
    pos = rgb.find(top)
    if pos < 0 or pos % 3 or pos % row_bytes + len(top) > row_bytes:
        return None
    for row in range(256):
        if not rgb.startswith(top if row < 128 else bottom, pos + row * row_bytes):
            return None
    return (pos % row_bytes) // 3 + 1, pos // row_bytes


@contextlib.contextmanager
def running(command, **options):
    with subprocess.Popen(command, **options) as process:
        try:
            yield process
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("browser", type=Path)
    parser.add_argument("--capture", type=Path, help="Save the full screen as an XWD file")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        screen = Path(directory) / "Xvfb_screen0"
        command = ["Xvfb", "-displayfd", "1", "-nolisten", "tcp",
                   "-screen", "0", "1440x960x24", "-fbdir", directory]
        with running(command, stdout=subprocess.PIPE, text=True) as server:
            display = server.stdout.readline().strip()
            if not display.isdecimal():
                raise RuntimeError("Xvfb failed to start")
            env = dict(os.environ, DISPLAY=":" + display, XDG_RUNTIME_DIR=directory,
                       BROWSER_STORAGE_DIR=str(Path(directory) / "profile"))
            env.pop("WAYLAND_DISPLAY", None)
            command = [args.browser.resolve(), "--wait-for-page", "--url", FIXTURE.as_uri()]
            with running(command, env=env) as app:
                deadline = time.monotonic() + 60
                while time.monotonic() < deadline:
                    if app.poll() is not None:
                        raise RuntimeError("Browser closed before the quad was displayed")
                    time.sleep(0.25)
                    data = screen.read_bytes()
                    origin = check_screen(data)
                    if origin:
                        if args.capture:
                            args.capture.write_bytes(data)
                        print(f"All 65,536 readPixels and desktop pixels matched at {origin}")
                        return
                raise RuntimeError("Missing readback confirmation or incorrect desktop pixels")


if __name__ == "__main__":
    main()

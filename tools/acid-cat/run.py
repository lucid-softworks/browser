"""Run the pinned offline Acid Cat fixture using Browser's native WebDriver."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import time
import urllib.request
from pathlib import Path

FIXTURE = Path(__file__).with_name("acid-cat-1.1.html")
SHA256 = "291588ebc6f68148e01409c002cab237c18f4083392f8731436d9bbf074d49bd"
VIEWPORT = [1280, 800]


def run(out):
    out.mkdir(parents=True, exist_ok=True)
    report = out / "acid-cat.json"
    report.unlink(missing_ok=True)
    if hashlib.sha256(FIXTURE.read_bytes()).hexdigest() != SHA256:
        raise ValueError("Acid Cat fixture differs from the pinned 1.1 release")

    with (out / "acid-cat-driver.log").open("w") as log:
        driver = subprocess.Popen(
            [os.environ["WEBDRIVER_BIN"], "--port", "0"], stderr=log, stdout=log
        )
        try:
            # Let the OS reserve the port, then read WebDriver's bound address.
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                if driver.poll() is not None:
                    raise RuntimeError("WebDriver exited during startup")
                log_text = (out / "acid-cat-driver.log").read_text(errors="replace")
                match = re.search(
                    r"webdriver listening on (http://127\.0\.0\.1:\d+)", log_text
                )
                if match:
                    break
                time.sleep(0.1)
            else:
                raise TimeoutError("WebDriver did not start")

            base = match[1] + "/session"
            deadline = time.monotonic() + 120

            def post(path, data):
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise TimeoutError("Acid Cat did not finish within 120 seconds")
                request = urllib.request.Request(
                    base + path,
                    json.dumps(data).encode(),
                    {"Content-Type": "application/json"},
                )
                with urllib.request.urlopen(request, timeout=remaining) as response:
                    return json.load(response)["value"]

            session = "/" + post("", {"capabilities": {"alwaysMatch": {}}})["sessionId"]
            post(session + "/window/rect", dict(zip(("width", "height"), VIEWPORT)))
            post(session + "/url", {"url": FIXTURE.resolve().as_uri()})
            while True:
                raw = post(
                    session + "/execute/sync",
                    {
                        "script": "return JSON.stringify(window.acidCatResults || null)",
                        "args": [],
                    },
                )
                if raw and raw != "null":
                    report.write_text(raw, encoding="utf-8")
                    return
                time.sleep(0.25)
        finally:
            driver.terminate()
            try:
                driver.wait(timeout=5)
            except subprocess.TimeoutExpired:
                driver.kill()
                driver.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    run(parser.parse_args().directory)

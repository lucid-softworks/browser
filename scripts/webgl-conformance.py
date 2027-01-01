#!/usr/bin/env python3
"""Exercise unmodified Khronos WebGL 1.0.4 pages in Browser via WebDriver.

Writes one JSON array per page to stdout: path, outcome, assertion counts,
and a diagnostic excerpt. Tests that never notify the harness or never
report a result remain separate from both passing and failing pages.
"""

import argparse
import concurrent.futures
import functools
import http.server
import json
import pathlib
import queue
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request

VERSION = (1, 0, 4)
READ_RESULT = """
// The older conformance/more unit.js harness writes its final status to
// the document instead of exposing RESULTS and the usual completion flag.
const status = document.getElementById('test-status');
const legacy = document.getElementById('test-log');
if (legacy && status && ["PASS", "FAIL", "NO TESTS FOUND"].includes(status.textContent)) {
    const counts = {pass: 0, fail: 0};
    for (const label of legacy.querySelectorAll('h3 > span')) {
        if (label.textContent === 'PASS: ') ++counts.pass;
        if (label.textContent === 'FAIL: ') ++counts.fail;
    }
    if (status.textContent === 'FAIL' && !counts.fail) counts.fail = 1;
    return JSON.stringify([true, counts, legacy.textContent.slice(-450)]);
}
const log = document.getElementById('console') || document.body;
// OGLES can stop after trying to attach a shader that failed to compile.
// Its utility keeps the compiler log even if the page never signals completion.
const utils = window.WebGLTestUtils;
const diagnostic = !window._didNotifyFinishedToHarness &&
    utils && typeof utils.getLastError === 'function' && utils.getLastError();
return JSON.stringify([
    !!window._didNotifyFinishedToHarness,
    typeof RESULTS === 'undefined' ? null : RESULTS,
    (diagnostic ? String(diagnostic).slice(0, 250) + '\\n' : '') +
        (log ? log.textContent.slice(-450) : '')
]);
"""


def cases(manifest):
    for line in manifest.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line or line.startswith(("#", "//")):
            continue
        opts = line.split()

        def version(flag, opts=opts):
            return tuple(map(int, opts[opts.index(flag) + 1].split(".")))

        if "--min-version" in opts and version("--min-version") > VERSION:
            continue
        if "--max-version" in opts and version("--max-version") < VERSION:
            continue
        path = manifest.parent / opts[-1]
        if path.suffix == ".txt":
            yield from cases(path)
        else:
            yield path


class Fixtures(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass


def run_page(post, session, url, timeout):
    post(session + "url", {"url": url})
    deadline = time.monotonic() + timeout
    while True:
        result = post(session + "execute/sync", {"script": READ_RESULT, "args": []})
        done, counts, detail = json.loads(result)
        if done or time.monotonic() >= deadline:
            break
        time.sleep(0.12)
    if not done or counts is None:
        status = "incomplete"
    elif counts["fail"]:
        status = "fail"
    elif counts["pass"]:
        status = "pass"
    else:
        status = "empty"
    return status, counts, detail if status != "pass" else ""


def worker(args, requests, base):
    proc = None

    def post(route, data):
        req = urllib.request.Request(
            f"http://127.0.0.1:{port}/" + route,
            json.dumps(data).encode(),
            {"Content-Type": "application/json"},
        )
        try:
            with urllib.request.urlopen(req, timeout=max(12, args.timeout)) as res:
                return json.load(res)["value"]
        except urllib.error.HTTPError as error:
            with error:
                detail = error.read(450).decode("utf-8", errors="replace")
            raise RuntimeError(
                f"{error} on {route.split('/')[-1]}: {detail}"
            ) from error

    try:
        while True:
            try:
                path = requests.get_nowait()
            except queue.Empty:
                return
            try:
                if proc is None:
                    with socket.socket() as s:
                        s.bind(("127.0.0.1", 0))
                        port = s.getsockname()[1]
                    proc = subprocess.Popen(
                        [args.driver, "--port", str(port)],
                        stdout=subprocess.DEVNULL,
                        stderr=subprocess.DEVNULL,
                    )
                    for _ in range(100):
                        if proc.poll() is not None:
                            raise RuntimeError("WebDriver exited during startup")
                        try:
                            session = (
                                "session/"
                                + post("session", {"capabilities": {}})["sessionId"]
                                + "/"
                            )
                            break
                        except OSError:
                            time.sleep(0.05)
                    else:
                        raise RuntimeError("WebDriver did not create a session")
                if args.timeout > 30:
                    post(session + "timeouts", {"script": int(args.timeout * 1000)})
                result = run_page(post, session, base + path, args.timeout)
            except (OSError, ValueError, KeyError, TypeError, RuntimeError) as error:
                result = "error", None, str(error)
                if proc:
                    proc.kill()
                    proc.wait()
                    proc = None
            print(json.dumps([path, *result]), flush=True)
    finally:
        if proc:
            proc.kill()
            proc.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "root", type=pathlib.Path, help="Khronos WebGL sdk/tests directory"
    )
    parser.add_argument(
        "driver", type=pathlib.Path, help="Browser webdriver executable"
    )
    parser.add_argument("pages", nargs="*", help="optional paths relative to sdk/tests")
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument(
        "--timeout",
        type=float,
        default=2,
        help="seconds to await completion after navigation",
    )
    args = parser.parse_args()
    if args.workers < 1 or args.timeout <= 0 or not args.driver.is_file():
        parser.error(
            "Expected positive workers and timeout and an existing WebDriver binary"
        )
    args.driver = args.driver.resolve()
    pages = args.pages or [
        p.relative_to(args.root).as_posix()
        for p in cases(args.root / "00_test_list.txt")
    ]
    print(f"Running {len(pages)} pages", file=sys.stderr)
    requests = queue.Queue()
    for path in pages:
        requests.put(path)
    handler = functools.partial(Fixtures, directory=str(args.root))
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            base = f"http://127.0.0.1:{server.server_port}/"
            with concurrent.futures.ThreadPoolExecutor(args.workers) as pool:
                jobs = [
                    pool.submit(worker, args, requests, base)
                    for _ in range(args.workers)
                ]
                for job in jobs:
                    job.result()
        finally:
            server.shutdown()


if __name__ == "__main__":
    main()

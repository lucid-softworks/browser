#!/usr/bin/env python3
"""Linux desktop smoke test. Run under Xvfb or a real display after building browser-desktop."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

WORKER = """
const log = (key, value) => chrome.storage.local.set({[key]: value});
chrome.tabs.onRemoved.addListener((id, info) => log("closed" + id, info));
chrome.windows.onRemoved.addListener(id => log("removed", id));
chrome.runtime.onStartup.addListener(async () => {
  try {
    const opened = await chrome.windows.create({width: 780, height: 525});
    const added = await chrome.tabs.create({windowId: opened.id});
    await chrome.windows.update(opened.id, {width: 820, height: 580});
    const moved = await chrome.tabs.move(added.id, {windowId: 1, index: 0});
    await chrome.tabs.update(added.id, {muted: true});
    const muted = await chrome.tabs.query({muted:true});
    await chrome.tabs.update(added.id, {muted: false});
    const unmuted = await chrome.tabs.query({muted:true});
    await chrome.tabs.setZoom(added.id, 1.25);
    const zoom = await chrome.tabs.getZoom(added.id);
    const id = await chrome.tabs.group({tabIds: [added.id]});
    const group = await chrome.tabGroups.update(id, {title: "Docs", color: "red"});
    const all = await chrome.windows.getAll({populate: true});
    const brought = await chrome.windows.create({tabId: added.id});
    await chrome.storage.local.set({opened, added, moved, zoom, group, all, brought, muted, unmuted});
    await chrome.windows.remove(opened.id);
  } catch (error) {
    await log("error", String(error));
  }
});
"""


def verify(process, profile):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        time.sleep(0.1)
        if process.poll() is not None:
            raise RuntimeError(f"Browser exited early with status {process.returncode}")
        for path in (profile / "lucid-browser/extensions").glob("*.json"):
            data = json.loads(path.read_text()).get("local", {})
            if "error" in data:
                raise RuntimeError(data["error"])
            if "removed" not in data:
                continue
            window = data["opened"]
            closed = "closed" + str(window["tabs"][0]["id"])
            if closed not in data:
                continue
            assert data[closed] == {"isWindowClosing": True, "windowId": window["id"]}
            assert data["removed"] == window["id"]
            assert data["moved"]["id"] == data["added"]["id"]
            assert data["moved"]["windowId"] == 1
            assert [tab["id"] for tab in data["muted"]] == [data["added"]["id"]]
            assert data["muted"][0]["mutedInfo"]["reason"] == "extension"
            assert data["unmuted"] == []
            assert data["zoom"] == 1.25 and data["group"]["title"] == "Docs"
            assert sorted(len(w["tabs"]) for w in data["all"]) == [1, 2]
            assert data["brought"]["tabs"][0]["id"] == data["added"]["id"]
            assert data["brought"]["id"] not in (1, window["id"])
            return
    raise TimeoutError("Missing extension result or window closure events")


def main():
    if not sys.platform.startswith("linux"):
        raise SystemExit("This test uses Linux XDG profile isolation")
    binary = sys.argv[1] if len(sys.argv) > 1 else "target/debug/browser"
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory) / "ext"
        root.mkdir()
        profile = Path(directory) / "profile"
        (root / "manifest.json").write_text(json.dumps({
            "name": "Native Window Check", "version": "1", "manifest_version": 3,
            "permissions": ["storage", "tabs", "tabGroups"],
            "background": {"service_worker": "worker.js"},
        }))
        (root / "worker.js").write_text(WORKER)
        env = dict(os.environ, XDG_DATA_HOME=str(profile))
        with subprocess.Popen([binary, f"--load-extension={root}"], env=env) as process:
            try:
                verify(process, profile)
            finally:
                process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()


if __name__ == "__main__":
    main()

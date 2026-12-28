"""A headless browser of its own, driven over a pipe: no window, no port, a profile that is gone afterwards.

Only the standard library. The program is `chrome-headless-shell` in `.tools/web`, or what BROWSER names.
"""
import base64
import contextlib
import functools
import http.server
import json
import os
import shutil
import subprocess
import tempfile
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PLACE = ROOT / ".tools/web/chrome-headless-shell-linux64/chrome-headless-shell"


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


@contextlib.contextmanager
def served(folder):
    """The folder on this computer only, below another folder, as it may lie on a server: gives the address."""
    with tempfile.TemporaryDirectory(prefix="boardsim-site-") as top:
        (Path(top) / "some").mkdir()
        (Path(top) / "some/where").symlink_to(folder, target_is_directory=True)
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=top))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/some/where"
        finally:
            server.shutdown()


class Browser:
    def __init__(self, webgl=False):
        # With WebGL, which the online version draws with, a processor does the work of a graphics chip. Tall pages then come out wrong.
        drawing = ["--use-angle=swiftshader", "--enable-unsafe-swiftshader"] if webgl else []
        self.profile = tempfile.mkdtemp(prefix="boardsim-site-")
        to_read, self.to = os.pipe()
        self.back, to_write = os.pipe()

        def pipes():
            # The program reads commands from descriptor 3 and answers on 4. Both may be in the way of each other: move them up first.
            high_read, high_write = os.dup2(to_read, 100), os.dup2(to_write, 101)
            os.dup2(high_read, 3)
            os.dup2(high_write, 4)

        self.process = subprocess.Popen(
            [
                os.environ.get("BROWSER", str(PLACE)), "--remote-debugging-pipe", f"--user-data-dir={self.profile}",
                "--no-first-run", "--no-default-browser-check", "--disable-extensions", "--disable-background-networking",
                "--hide-scrollbars", "--force-color-profile=srgb", *drawing, "about:blank",
            ],
            preexec_fn=pipes, close_fds=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        os.close(to_read)
        os.close(to_write)
        self.count, self.rest, self.events = 0, b"", []

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.terminate()
        try:
            self.process.wait(5)
        except subprocess.TimeoutExpired:
            # Busy with drawing. Nothing in it is worth keeping.
            self.process.kill()
            self.process.wait()
        shutil.rmtree(self.profile, ignore_errors=True)

    def _message(self):
        while b"\0" not in self.rest:
            more = os.read(self.back, 1 << 20)
            if not more:
                raise RuntimeError("the browser has ended")
            self.rest += more
        first, self.rest = self.rest.split(b"\0", 1)
        return json.loads(first)

    def call(self, method, params=None, session=None):
        self.count += 1
        message = {"id": self.count, "method": method, "params": params or {}}
        if session:
            message["sessionId"] = session
        os.write(self.to, json.dumps(message).encode() + b"\0")
        while True:
            answer = self._message()
            if answer.get("id") == self.count:
                if "error" in answer:
                    raise RuntimeError(f"{method}: {answer['error']['message']}")
                return answer["result"]
            self.events.append(answer)

    def page(self, width=1280, height=800, scale=1, scheme="dark", motion=True, script=True):
        return Page(self, width, height, scale, scheme, motion, script)


class Page:
    def __init__(self, browser, width, height, scale, scheme, motion, script):
        self.browser, self.width, self.height = browser, width, height
        target = browser.call("Target.createTarget", {"url": "about:blank"})["targetId"]
        self.target = target
        self.session = browser.call("Target.attachToTarget", {"targetId": target, "flatten": True})["sessionId"]
        for domain in ("Page", "Runtime", "Network", "Log"):
            self.call(f"{domain}.enable")
        self.call("Emulation.setDeviceMetricsOverride",
                  {"width": width, "height": height, "deviceScaleFactor": scale, "mobile": width < 700})
        self.call("Emulation.setEmulatedMedia", {"features": [
            {"name": "prefers-color-scheme", "value": scheme},
            {"name": "prefers-reduced-motion", "value": "no-preference" if motion else "reduce"}]})
        if not script:
            self.call("Emulation.setScriptExecutionDisabled", {"value": True})

    def call(self, method, params=None):
        return self.browser.call(method, params, self.session)

    def open(self, url):
        self.browser.events.clear()
        self.call("Page.navigate", {"url": url})
        self.wait(lambda event: event.get("method") == "Page.loadEventFired")

    def wait(self, wanted):
        for event in self.browser.events:
            if wanted(event):
                return event
        while True:
            event = self.browser._message()
            self.browser.events.append(event)
            if wanted(event):
                return event

    def run(self, code):
        answer = self.call("Runtime.evaluate", {"expression": code, "awaitPromise": True, "returnByValue": True})
        if "exceptionDetails" in answer:
            raise RuntimeError(json.dumps(answer["exceptionDetails"])[:600])
        return answer["result"].get("value")

    def settle(self):
        """Scrolls through the page once, so that everything that loads late is there, and waits for pictures and type."""
        self.run("""(async () => {
            for (const image of document.images) image.loading = "eager";
            for (let y = 0; y < document.documentElement.scrollHeight; y += innerHeight / 2) {
                scrollTo(0, y); await new Promise(done => requestAnimationFrame(done)); }
            scrollTo(0, 0);
            await document.fonts.ready;
            await Promise.all([...document.images].map(image => image.complete ? 0 : Promise.race([
                new Promise(done => image.onload = image.onerror = done), new Promise(done => setTimeout(done, 5000))])));
            await Promise.all([...document.images].map(image => image.decode().catch(() => 0)));
        })()""")

    def picture(self, file, whole=True, clip=None):
        params = {"format": "png"}
        if clip:
            x, y, width, height = clip
            params |= {"clip": {"x": x, "y": y, "width": width, "height": height, "scale": 1}, "captureBeyondViewport": True}
        elif whole:
            tall = self.run("document.documentElement.scrollHeight")
            params |= {"clip": {"x": 0, "y": 0, "width": self.width, "height": tall, "scale": 1}, "captureBeyondViewport": True}
        Path(file).write_bytes(base64.b64decode(self.call("Page.captureScreenshot", params)["data"]))

    def close(self):
        self.browser.call("Target.closeTarget", {"targetId": self.target})

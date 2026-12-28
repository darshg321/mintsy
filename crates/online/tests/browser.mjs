// A browser without a window and with a profile of its own, for tests of the page: node 22 or later, and chrome-headless-shell in
// .tools/web or $CHROME. It only ever opens addresses of this computer.
import { spawn } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";

const TYPES = { html: "text/html", js: "text/javascript", css: "text/css", wasm: "application/wasm", json: "application/json", zip: "application/zip" };

/** Serves a folder at /sub/, the way any web server does. `asked` collects the paths. */
export async function serve(folder, asked = []) {
  const server = http.createServer((request, answer) => {
    const name = decodeURIComponent(new URL(request.url, "http://x").pathname);
    asked.push(name);
    const file = path.join(folder, path.normalize(name.replace(/^\/sub\//, "/")));
    if (!name.startsWith("/sub/")) return answer.writeHead(404).end();
    fs.readFile(name.endsWith("/") ? path.join(file, "index.html") : file, (error, bytes) => {
      if (error) return answer.writeHead(404).end();
      const type = TYPES[path.extname(name).slice(1)] ?? (name.endsWith("/") ? "text/html" : "application/octet-stream");
      answer.writeHead(200, { "Content-Type": type, "Content-Length": bytes.length }).end(bytes);
    });
  });
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  return { address: `http://127.0.0.1:${server.address().port}/sub/`, close: () => server.close() };
}

export class Browser {
  static async start({ width = 1280, height = 800, profile } = {}) {
    const chrome = process.env.CHROME ?? new URL("../../../.tools/web/chrome-headless-shell-linux64/chrome-headless-shell", import.meta.url).pathname;
    const own = profile ?? fs.mkdtempSync(path.join(os.tmpdir(), "boardsim-browser-"));
    const child = spawn(chrome, [
      "--remote-debugging-port=0", `--user-data-dir=${own}`, `--window-size=${width},${height}`, "--no-first-run", "--hide-scrollbars", "--mute-audio",
      "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist", "about:blank",
    ], { stdio: ["ignore", "ignore", "pipe"] });
    const line = await new Promise((resolve, reject) => {
      let text = "";
      child.stderr.on("data", part => {
        text += part;
        const found = /DevTools listening on (ws:\S+)/.exec(text);
        if (found) resolve(found[1]);
      });
      child.on("exit", code => reject(new Error(`the browser ended with ${code}: ${text}`)));
    });
    const browser = new Browser();
    Object.assign(browser, { child, profile: own, keeps: !!profile, console: [], waiting: new Map(), number: 0, downloads: path.join(own, "downloads") });
    const port = new URL(line).port;
    const pages = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
    browser.line = new WebSocket(pages.find(page => page.type === "page").webSocketDebuggerUrl);
    await new Promise(resolve => (browser.line.onopen = resolve));
    browser.line.onmessage = ({ data }) => browser.hear(JSON.parse(data));
    for (const part of ["Page", "Runtime", "Log"]) await browser.send(`${part}.enable`);
    fs.mkdirSync(browser.downloads, { recursive: true });
    await browser.send("Browser.setDownloadBehavior", { behavior: "allow", downloadPath: browser.downloads });
    await browser.send("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
    return browser;
  }
  hear({ id, result, error, method, params }) {
    if (id) {
      const { resolve, reject } = this.waiting.get(id);
      this.waiting.delete(id);
      return error ? reject(new Error(error.message)) : resolve(result);
    }
    if (method === "Runtime.consoleAPICalled") this.console.push(`${params.type}: ${params.args.map(arg => arg.value ?? arg.description).join(" ")}`);
    if (method === "Runtime.exceptionThrown") this.console.push(`error: ${params.exceptionDetails.exception?.description ?? params.exceptionDetails.text}`);
    if (method === "Log.entryAdded") this.console.push(`${params.entry.level}: ${params.entry.text} ${params.entry.url ?? ""}`);
  }
  send(method, params = {}) {
    return new Promise((resolve, reject) => {
      this.waiting.set(++this.number, { resolve, reject });
      this.line.send(JSON.stringify({ id: this.number, method, params }));
    });
  }
  open(address) {
    if (new URL(address).hostname !== "127.0.0.1") throw new Error("only addresses of this computer");
    return this.send("Page.navigate", { url: address });
  }
  async run(script) {
    const { result, exceptionDetails } = await this.send("Runtime.evaluate", { expression: script, awaitPromise: true, returnByValue: true });
    if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    return result.value;
  }
  /** Waits until a script gives something true. */
  async until(script, seconds = 30) {
    for (const end = Date.now() + seconds * 1000; Date.now() < end; await new Promise(resolve => setTimeout(resolve, 50))) {
      const value = await this.run(script);
      if (value) return value;
    }
    throw new Error(`after ${seconds} s still not: ${script}\n${this.console.join("\n")}`);
  }
  pause(milliseconds) {
    return new Promise(resolve => setTimeout(resolve, milliseconds));
  }
  async picture(file) {
    const { data } = await this.send("Page.captureScreenshot", { format: "png" });
    fs.writeFileSync(file, Buffer.from(data, "base64"));
  }
  mouse(type, x, y, more = {}) {
    return this.send("Input.dispatchMouseEvent", { type, x, y, button: type === "mouseMoved" ? "none" : "left", clickCount: 1, ...more });
  }
  async click(x, y, hold = 60) {
    await this.mouse("mouseMoved", x, y);
    await this.pause(60);
    await this.mouse("mousePressed", x, y);
    await this.pause(hold);
    await this.mouse("mouseReleased", x, y);
  }
  async key(key, { code = key, modifiers = 0, text, number = 0 } = {}) {
    const about = { key, code, modifiers, // signs have other numbers than letters: that of "(" would be the arrow down
      windowsVirtualKeyCode: number || (/^[a-z0-9]$/i.test(key) ? key.toUpperCase().charCodeAt(0) : 0) };
    await this.send("Input.dispatchKeyEvent", { type: text ? "keyDown" : "rawKeyDown", text, ...about });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", ...about });
  }
  async type(text) {
    for (const letter of text) await this.key(letter, { text: letter });
  }
  /** Drops files or folders of this computer on the page. */
  async drop(files, x = 400, y = 300) {
    const data = { items: [], files, dragOperationsMask: 1 };
    for (const type of ["dragEnter", "dragOver", "drop"]) await this.send("Input.dispatchDragEvent", { type, x, y, data });
  }
  async close() {
    const gone = new Promise(resolve => this.child.on("exit", resolve));
    this.child.removeAllListeners("exit");
    this.child.on("exit", () => {});
    this.child.kill();
    await Promise.race([gone, this.pause(3000)]);
    if (this.child.exitCode === null && !this.child.killed) this.child.kill("SIGKILL");
    if (!this.keeps) fs.rmSync(this.profile, { recursive: true, force: true });
  }
}

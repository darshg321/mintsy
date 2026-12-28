// The page without a browser: fetches it from a server, and runs its scripts on the document of dom.mjs.
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { open } from "./dom.mjs";

/** Returns {$, until, modules, commands, close}. `size`: of the board's window in pixels. */
export async function openPage(server, size = { width: 1000, height: 700 }) {
  const plainFetch = globalThis.fetch;
  const problems = [];
  const sent = []; // commands that the page gave: [name, arguments]
  globalThis.fetch = (path, options) => {
    if (options?.method === "POST" && String(path).startsWith("/api/")) sent.push([path.slice(5), JSON.parse(options.body)]);
    return plainFetch(new URL(path, server), options);
  };
  process.on("unhandledRejection", (error) => problems.push(error));
  console.error = (error) => problems.push(error);

  /** Server-sent events, as far as the page needs them. */
  globalThis.EventSource = class {
    constructor(path) { this.read(path); }
    async read(path) {
      const decoder = new TextDecoder();
      let text = "";
      for await (const chunk of (await fetch(path)).body) {
        const events = (text + decoder.decode(chunk, { stream: true })).split("\n\n");
        text = events.pop();
        for (const event of events) if (event.startsWith("data: ")) this.onmessage({ data: event.slice(6) });
      }
    }
  };

  const document = open(await (await fetch("/")).text(), size.width);
  const $ = (id) => document.getElementById(id);
  $("pcb").clientWidth = size.width;
  $("pcb").clientHeight = size.height;
  const folder = await mkdtemp(join(tmpdir(), "boardsim-page-"));
  const modules = {};
  const names = ["app"];
  for (const name of names) {
    const code = await (await fetch(`/${name}.js`)).text();
    for (const [, other] of code.matchAll(/from "\/(\w+)\.js"/g)) if (!names.includes(other)) names.push(other);
    await writeFile(join(folder, `${name}.mjs`), code.replace(/from "\/(\w+)\.js"/g, 'from "./$1.mjs"'));
  }
  for (const name of names) modules[name] = await import(pathToFileURL(join(folder, `${name}.mjs`)));

  return {
    $, document, modules, sent,
    async until(what, test) {
      for (let tries = 0; tries < 400; tries += 1) {
        if (problems.length) throw problems[0];
        if (test()) return;
        await new Promise((done) => setTimeout(done, 25));
      }
      assert.fail(`never happened: ${what}. Notice: ${$("notice").textContent}`);
    },
    close: () => rm(folder, { recursive: true }),
  };
}

// The worker of the page with a stand-in for the program, to see how it goes about its time: node worker.mjs
import assert from "node:assert";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

const folder = fs.mkdtempSync(path.join(os.tmpdir(), "boardsim-worker-"));
for (const name of ["worker.js", "parcel.js", "store.js"]) fs.copyFileSync(new URL(`../web/${name}`, import.meta.url), path.join(folder, name));
fs.writeFileSync(path.join(folder, "package.json"), '{ "type": "module" }');
// a board that this computer cannot run as fast as the real one: it always wants more time
fs.writeFileSync(path.join(folder, "program.js"), `
  export default async () => {};
  export class Simulation {
    turn() { globalThis.turns++; return 0; }
    order() {}
    warm() {}
    take() { return []; }
    aside() { return []; }
    gifts() { return []; }
    files() { return []; }
  }`);

globalThis.turns = 0;
/** What waits for its turn, one after the other as in a browser. */
const queue = [];
globalThis.MessageChannel = class {
  port1 = {};
  port2 = { postMessage: () => queue.push(() => this.port1.onmessage()) };
};
const said = [];
globalThis.postMessage = message => said.push(message);
globalThis.onmessage = null;

await import(pathToFileURL(path.join(folder, "worker.js")));
fs.rmSync(folder, { recursive: true });
const tell = data => globalThis.onmessage({ data });
tell({ program: "a stand-in", keep: false });
while (!said.some(message => message.ready)) await new Promise(setImmediate);

for (let orders = 0; orders < 100; orders++) {
  tell(new Uint8Array(1));
  queue.shift()();
}
assert(queue.length <= 1, `after 100 orders the next one waits for ${queue.length} turns of the board`);
const before = globalThis.turns;
for (let turn = 0; turn < 10; turn++) queue.shift()();
assert.equal(globalThis.turns, before + 10, "the board goes on by itself");

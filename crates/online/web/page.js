// The page: fetches the program once, runs it here as the window and in a worker as the simulation, and carries messages
// between the two. Files of the visitor go from here into the worker and nowhere else.
//
// After # in the address: NAME or example=NAME opens one of examples/. With embed nothing is kept, as inside another page.
import init, { about, board, crashed, hear, note, open_board, open_window, picked, progress, project } from "./program.js";
import { pack, unpack } from "./parcel.js";

const asked = new URLSearchParams(location.hash.slice(1));
/** Shown small on another page: nothing is kept, and an example starts as new every time. */
const embedded = window.parent !== window || asked.has("embed");
const $ = id => document.getElementById(id);
const canvas = $("window");
let program, examples = [], has_window = false;

function say(text, more, share) {
  $("says").textContent = text;
  if (more !== undefined) $("more").textContent = more;
  $("share").hidden = share === undefined;
  if (share !== undefined) $("share").value = share;
}
function give_up(why, more) {
  if (has_window) crashed(why);
  else say(why, more ?? "Load the page again to try once more.");
  console.error(why);
}

/** Compiles while it arrives, and says how far it is. */
async function fetch_program() {
  const answer = await fetch(new URL("program_bg.wasm", import.meta.url));
  if (!answer.ok) throw new Error(`the program could not be fetched (${answer.status})`);
  // what arrives is counted unpacked, and only the page knows how much that is
  const whole = Number(document.documentElement.dataset.program) || Infinity;
  let done = 0;
  const counted = answer.body.pipeThrough(new TransformStream({
    transform(part, out) {
      done += part.length;
      say("Loading boardsim", undefined, Math.min(done / whole, 1));
      out.enqueue(part);
    },
  }));
  return WebAssembly.compileStreaming(new Response(counted, { headers: { "Content-Type": "application/wasm" } }));
}

// ---- the simulation ---------------------------------------------------------------------------------------------------------
const worker = new Worker(new URL("worker.js", import.meta.url), { type: "module" });
const brought = new Map(); // what waits for a path of files that were given to the worker
let is_ready, number = 0;
const ready = new Promise(resolve => (is_ready = resolve));
let has_started;
const started = new Promise(resolve => (has_started = resolve));

worker.onerror = event => give_up(event.message ?? "the simulation could not be started");
worker.onmessage = ({ data }) => {
  if (data instanceof Uint8Array) hear(data);
  else if (data.ready) is_ready();
  else if (data.crashed) give_up(data.crashed);
  else if (data.unsaved) unsaved(data.unsaved);
  else if (data.progress !== undefined) has_window && progress(data.progress);
  else if (data.brought) {
    brought.get(data.brought)(data);
    brought.delete(data.brought);
  } else if (data.gift) give(data.gift);
  else if (data.aside) do_aside(data.aside);
};

/** What takes seconds has a worker of its own, which ends with it. Files that it writes go to the first one. */
function do_aside(messages) {
  const { ask } = unpack(messages.at(-1)).head;
  const helper = new Worker(new URL("worker.js", import.meta.url), { type: "module" });
  const end = why => {
    helper.terminate();
    if (why) hear(pack({ is: "answer", number: ask, error: why }));
  };
  helper.onerror = event => end(event.message ?? "it could not be started");
  helper.onmessage = ({ data }) => {
    if (data.crashed) end(`a mistake in BoardSim: ${data.crashed}`);
    else if (data.done) end();
    else if (data.progress !== undefined) return;
    else if (unpack(data).head.file) worker.postMessage(data, [data.buffer]);
    else hear(data);
  };
  helper.postMessage({ program, aside: messages }, messages.map(bytes => bytes.buffer));
}

/** Said once: what somebody does here is gone when he closes the page. */
let is_said = false;
async function unsaved(why) {
  console.warn(`files are not kept: ${why}`);
  if (is_said) return;
  is_said = true;
  await started;
  note(`Nothing is kept when this page is closed: ${why}. Download what matters.`);
}

/** Puts files into the program: `[{ name, bytes }]`, names with the folders in front. Resolves to { path } or { error }. */
function bring(name, files) {
  return new Promise(resolve => {
    brought.set(++number, resolve);
    const names = files.map(file => file.name), contents = files.map(file => file.bytes);
    worker.postMessage({ bring: number, name, names, contents, keep: !embedded }, contents.map(bytes => bytes.buffer));
  });
}
async function open(name, files, hint = "") {
  const { path, error } = await bring(name, files);
  open_board(path ?? "", error ?? "", hint);
}

// ---- files of the visitor ---------------------------------------------------------------------------------------------------
/** Folders that no board needs, and files that are too large for one. */
const SKIPPED = /^(\.|node_modules$|target$|__pycache__$)|-backups$/;
const LARGEST = 256 << 20;

async function read(file, name) {
  return file.size > LARGEST ? [] : [{ name, bytes: new Uint8Array(await file.arrayBuffer()) }];
}
async function read_entry(entry, above = "") {
  if (SKIPPED.test(entry.name)) return [];
  const name = above + entry.name;
  if (entry.isFile) return read(await new Promise((resolve, reject) => entry.file(resolve, reject)), name);
  const reader = entry.createReader(), all = [];
  for (;;) {
    // a hundred at a time
    const some = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
    if (!some.length) break;
    all.push(...some);
  }
  return (await Promise.all(all.map(inside => read_entry(inside, `${name}/`)))).flat();
}

// before the canvas gets it, which would only see names
addEventListener("drop", async event => {
  if (!event.dataTransfer?.types.includes("Files")) return;
  event.preventDefault();
  event.stopImmediatePropagation();
  canvas.dispatchEvent(new DragEvent("dragleave", { bubbles: true }));
  const entries = [...event.dataTransfer.items].map(item => item.webkitGetAsEntry?.()).filter(Boolean);
  if (!entries.length) return;
  const files = (await Promise.all(entries.map(entry => read_entry(entry)))).flat();
  open(entries[0].name, files);
}, { capture: true });
addEventListener("dragover", event => event.preventDefault());

/** Asks for files, or for a folder with everything in it. */
function pick(number, folder, endings) {
  const field = document.createElement("input");
  field.type = "file";
  field.multiple = true;
  if (folder) field.webkitdirectory = true;
  else if (endings.length) field.accept = endings.map(ending => `.${ending}`).join();
  field.oncancel = () => picked(number, undefined);
  field.onchange = async () => {
    const wanted = [...field.files].filter(file => !file.webkitRelativePath.split("/").some(part => SKIPPED.test(part)));
    const files = (await Promise.all(wanted.map(file => read(file, file.webkitRelativePath || file.name)))).flat();
    const { path, error } = await bring(files[0]?.name.split("/")[0] ?? "", files);
    picked(number, path);
    if (error) open_board("", error, "");
  };
  field.click();
}

/** A file from the program for the visitor. */
function give({ name, purpose, bytes }) {
  const type = { html: "text/html", wav: "audio/wav", zip: "application/zip" }[name.split(".").pop()] ?? "application/octet-stream";
  const address = URL.createObjectURL(new Blob([bytes], { type }));
  if (purpose === "play") {
    const player = new Audio(address);
    player.onended = () => URL.revokeObjectURL(address);
    player.play().catch(error => console.warn(`the browser does not play it: ${error}`));
    return;
  }
  const link = document.createElement("a");
  link.href = address;
  if (purpose === "show") link.target = "_blank";
  else link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(address), 60_000);
}

// ---- keys -------------------------------------------------------------------------------------------------------------------
// The app has keys that browsers use for something of theirs. Copying, reloading, tabs and the tools for developers stay as they are.
const OURS = /^(Key[BDEFGHJKLOPSU]|Digit[0-9]|Equal|Minus|Comma|Slash|Numpad(Add|Subtract|0))$/;
addEventListener("keydown", event => {
  const has_command = event.ctrlKey || event.metaKey;
  const for_developers = event.shiftKey && /^Key[CIJ]$/.test(event.code);
  if (has_command ? OURS.test(event.code) && !for_developers : ["F1", "F3", "F5", "F6", "F8", "F10"].includes(event.key)) event.preventDefault();
}, { capture: true });

// ---- the start --------------------------------------------------------------------------------------------------------------
async function open_example(name) {
  // one that was opened before is as the visitor has left it
  const own = embedded ? undefined : project(name);
  if (own) return open_board(own, "", "");
  const answer = await fetch(new URL(`examples/${encodeURIComponent(name)}.zip`, import.meta.url));
  if (!answer.ok) return open_board("", `there is no example called ${name}`, "");
  const hint = examples.find(example => example.name === name)?.hint;
  await open(`${name}.zip`, [{ name: `${name}.zip`, bytes: new Uint8Array(await answer.arrayBuffer()) }], hint);
}

document.addEventListener("visibilitychange", () => document.hidden && worker.postMessage("keep"));

try {
  if (!document.createElement("canvas").getContext("webgl2")) {
    throw new Error("This browser has no WebGL 2, which boardsim draws with");
  }
  program = await fetch_program();
  say("Starting boardsim");
  worker.postMessage({ program, keep: !embedded });
  await Promise.all([init({ module_or_path: program }), ready]);
  examples = await (await fetch(new URL("examples/index.json", import.meta.url))).json();
  const words = examples.flatMap(({ name, title, about, hint }) => [name, title, about, hint ?? ""]);
  await open_window(canvas, message => worker.postMessage(message, [message.buffer]), pick, name => open_example(name), words);
  has_window = true;
  has_started();
  // the tab says which board it has
  setInterval(() => (document.title = board() ? `${board()} \u2013 boardsim` : "boardsim"), 1000);
  globalThis.boardsim = { about: () => JSON.parse(about()) };
  $("start").hidden = true;
  if (!embedded) canvas.focus();
  const [first] = asked.keys();
  const example = asked.get("example") ?? (first && first !== "embed" && !asked.get(first) ? first : undefined);
  if (example) await open_example(example);
} catch (error) {
  give_up(error.message ?? String(error));
}

// Runs the page against a server, without a browser: node page.mjs http://127.0.0.1:8420
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { open } from "./dom.mjs";

const server = process.argv[2];
const plainFetch = globalThis.fetch;
const problems = [];
globalThis.fetch = (path, options) => plainFetch(new URL(path, server), options);
process.on("unhandledRejection", (error) => problems.push(error));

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

const document = open(await (await fetch("/")).text());
const $ = (id) => document.getElementById(id);
async function until(what, test) {
  for (let tries = 0; tries < 200; tries += 1) {
    if (test()) return;
    if (problems.length) throw problems[0];
    await new Promise((done) => setTimeout(done, 25));
  }
  assert.fail(`never happened: ${what}. Notice: ${$("notice").textContent}`);
}

const folder = await mkdtemp(join(tmpdir(), "boardsim-page-"));
try {
  for (const name of ["app", "board", "controls", "forms", "logic", "model", "panels"]) {
    const code = await (await fetch(`/${name}.js`)).text();
    await writeFile(join(folder, `${name}.mjs`), code.replace(/from "\/(\w+)\.js"/g, 'from "./$1.mjs"'));
  }
  await import(pathToFileURL(join(folder, "app.mjs")));
  const panel = $("panel");
  const button = (within, text) => {
    const found = within.querySelectorAll("button").find((node) => node.textContent.startsWith(text));
    assert.ok(found, `no button ${text} in: ${within.textContent.slice(0, 300)}`);
    return found;
  };
  /** Finds something in the search box, as a person does. */
  const find = (text) => {
    document.activeElement = $("find");
    $("find").value = text;
    $("find").fire("input");
    assert.ok($("hits").children.length, `nothing found for ${text}`);
    const enter = new Event("keydown", { cancelable: true });
    enter.key = "Enter";
    $("find").dispatchEvent(enter);
    document.activeElement = document.body;
  };

  // first of all: which board, and what is wrong with it
  await until("the board has a name", () => $("name").textContent === "demo");
  await until("the library lacks U3", () => panel.textContent.includes("Not in the library yet") && panel.textContent.includes("XY1234"));
  assert.ok(button($("tabs"), "What is wrong").getAttribute("aria-pressed") === "true");
  assert.equal($("notice").textContent, "");
  const tabs = $("tabs").children.map((node) => node.textContent);
  assert.ok(!tabs.includes("Screen"), `no screen on this board, no panel for one: ${tabs}`);

  // a part from the search box, with its voltages
  find("u2");
  await until("the regulator with its pins", () => /U2 {2}AMS1117/.test(panel.textContent) && /3\.\d\d V/.test(panel.textContent));
  // and its net from there
  button(panel, "+3V3").fire("click");
  await until("the net", () => panel.querySelector("h2").textContent === "+3V3" && panel.textContent.includes("U1"));

  // around the board: the plug is pulled and the supply is gone
  button($("tabs"), "Around the board").fire("click");
  const volts = () => panel.querySelector("dl").children.map((row) => row.textContent);
  await until("supplies and not signals", () => /^\+3V3 ?3\.\d\d V$/.test(volts()[0]) && volts().length === 2);
  const box = panel.querySelectorAll("label").find((label) => label.textContent.includes("PC1")).querySelector("input");
  await until("the plug shows as plugged in", () => box.checked === true);
  box.checked = false;
  box.fire("input"); // a hand is on it
  box.fire("change");
  await until("the supply is gone", () => volts().every((text) => !/[1-9]\.\d\d V/.test(text)));
  box.checked = true;
  box.fire("change");
  await until("the supply is back", () => /[1-9]\.\d\d V/.test(volts()[0]));
  assert.equal(panel.querySelector("ul").children.length, 1, "one LED");

  // recording what the program does
  button($("tabs"), "Record signals").fire("click");
  panel.querySelectorAll("select")[1].value = "0.0001";
  panel.querySelector("input").value = "LED";
  panel.querySelector("input").fire("change");
  button(panel, "Record").fire("click");
  await until("the recording", () => panel.querySelectorAll("button").some((node) => node.textContent === "Fit" && !node.hidden));
  assert.equal(panel.querySelector("p").textContent, "");

  // every command has a form, also those without a panel
  const { makeForm, read } = await import(pathToFileURL(join(folder, "forms.mjs")));
  const { h } = await import(pathToFileURL(join(folder, "app.mjs")));
  const commands = await (await fetch("/commands.json")).json();
  for (const command of commands) {
    const nodes = makeForm({ h, call: async () => ({}) }, command, { parts: [], nets: [] });
    const labels = nodes.flatMap((node) => node.querySelectorAll?.("label") ?? []);
    assert.equal(labels.length, command.args.length, command.name);
  }
  assert.deepEqual(read({ kind: "table" }, { value: "VBUS=J1.A4,J1.B4\nGND=J1.A1" }), { VBUS: ["J1.A4", "J1.B4"], GND: "J1.A1" });
  assert.deepEqual([read({ kind: "texts" }, { value: "a b, c" }), read({ kind: "any" }, { value: "[1,2]" }), read({ kind: "number" }, { value: "" })], [["a b", "c"], [1, 2], undefined]);
  find("measure");
  panel.querySelector("input").value = "VBUS";
  $("command-form").fire("submit");
  await until("the measurement", () => /"volts": [45]/.test($("result").textContent));
  find("fault");
  panel.querySelector("input").value = "remove U99";
  $("command-form").fire("submit");
  await until("a mistake explained", () => $("result").textContent.includes("U99"));

  // time stands still when it should
  $("run").fire("click");
  await until("the pause", () => $("run").textContent === "Run");
  assert.deepEqual(problems, []);
  console.log("the page works");
} finally {
  await rm(folder, { recursive: true });
}
process.exit(0);

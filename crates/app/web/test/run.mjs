// What a person does with the page, on the demo board: node run.mjs http://127.0.0.1:8420 [phone]
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { openPage } from "./page.mjs";

const isPhone = process.argv[3] === "phone";
const page = await openPage(process.argv[2], isPhone ? { width: 390, height: 420 } : undefined);
const { $, document, until, sent, modules } = page;
const { live, voltsOf } = modules.live;
const { board } = modules.app;
const { act } = modules.dom;
const beside = () => ($("beside").hidden ? "" : $("beside").textContent);
const button = (within, text) => {
  const found = within.querySelectorAll("button").find((node) => node.textContent.trim() === text);
  assert.ok(found, `no button "${text}" in: ${within.textContent.slice(0, 300)}`);
  return found;
};
const find = (text) => {
  $("find").focus();
  $("find").value = text;
  $("find").fire("input");
};
const hand = (ref) => board.hands.children.find((node) => node.dataset.part === ref);
const given = (command) => sent.filter(([name]) => name === command).map(([, args]) => args);

/** On a phone there is room for the board and one more thing. */
async function phone() {
  await until("what is wrong", () => beside().includes("What is wrong"));
  button($("tools"), "Signals").fire("click");
  await until("the tool instead", () => !$("tool").hidden && $("beside").hidden);
  const { node } = board.parts.get("U2").pads[0];
  node.fire("pointermove", { pointerType: "touch" });
  assert.ok($("probe").hidden, "a finger does not hover");
  node.fire("click");
  await until("the net instead", () => $("tool").hidden && /GND/.test(beside()));
  assert.equal(JSON.parse(localStorage.getItem("boardsim demo")).tool, "signals", "it comes back next time");
  assert.equal(hand("PC1").querySelector("text").textContent, "PC1", "short names for signs");
}

try {
  // ---- the board and the bar ----
  await until("the board", () => live.ns > 0 && !$("board").hidden);
  if (isPhone) {
    await phone();
    await page.close();
    process.exit(0);
  }
  assert.equal($("name").textContent, "demo");
  assert.ok($("start").hidden);
  assert.equal(board.svg.querySelectorAll(".body").length, live.spec.parts.filter((part) => !part.external).length, "every part is drawn");
  assert.ok(board.parts.get("U3").body.classList.contains("unknown") || !board.parts.has("U3"), "a part that the library lacks looks different");
  await until("how it is", () => /^Runs/.test($("says").textContent));
  // the first thing to see: what is wrong, and what the library lacks
  await until("what is wrong", () => /What is wrong/.test(beside()) && /not in the library yet/.test(beside()) && beside().includes("XY1234"));
  $("beside").querySelector(".close").fire("click");
  await until("the board alone", () => $("beside").hidden);

  // ---- a probe ----
  const pad = (name) => { const [ref, number] = name.split("."); return board.parts.get(ref).pads.find((pad) => pad.number === number).node; };
  pad("U2.2").fire("pointermove", { clientX: 300, clientY: 200 });
  assert.match($("probe").textContent, /^\+3V3 ?3\.\d\d V ?U2\.2 OUT$/);
  pad("U1.15").fire("pointermove", { clientX: 300, clientY: 200 });
  assert.match($("probe").textContent, /BUTTON ?3\.\d\d V, high ?U1\.15 PA1/);
  board.svg.fire("pointermove");
  assert.ok($("probe").hidden);

  // ---- choosing ----
  find("u2");
  assert.equal($("hits").children[0].textContent.slice(0, 2), "U2");
  $("find").fire("keydown", { key: "Enter" });
  await until("the regulator with its pins", () => /^U2AMS1117/.test(beside()) && /3\.\d\d V/.test(beside()));
  assert.ok(board.parts.get("U2").body.classList.contains("on"), "it is marked on the board");
  await until("what it takes", () => /power[\d.]+ .?W/.test(beside()) && /temperature, roughly[23]\d °C/.test(beside()) && /3\.\d\d V[\d.-]+ .?A/.test(beside()));
  button($("beside"), "+3V3").fire("click");
  await until("its net", () => $("beside").querySelector("h2").textContent === "+3V3" && beside().includes("U1"));
  assert.ok(pad("U2.2").classList.contains("on") && !board.parts.get("U2").body.classList.contains("on"));
  pad("U1.15").fire("click");
  await until("the net of a pad", () => $("beside").querySelector("h2").textContent === "BUTTON");
  pad("U1.15").fire("click");
  await until("then its part", () => $("beside").querySelector("h2").textContent === "U1");
  globalThis.tellWindow({ type: "keydown", key: "Escape" });
  await until("nothing", () => $("beside").hidden);

  // ---- hands ----
  const cap = hand("SW1").querySelector(".cap");
  const sign = hand("SW1").querySelector(".hold");
  assert.match(cap.getAttribute("aria-label"), /SW1 BUTTON/);
  cap.fire("pointerdown", { pointerId: 7 });
  await until("the button is closed", () => voltsOf("/BUTTON") < 0.1);
  assert.equal(cap.getAttribute("aria-pressed"), "true");
  cap.fire("pointerup", { pointerId: 7 });
  await until("and open again", () => voltsOf("/BUTTON") > 3);
  location.hash = "#part=U1";
  await until("a part", () => !$("beside").hidden);
  cap.fire("click"); // what a browser sends after the two
  await new Promise((done) => setTimeout(done, 50));
  assert.ok(!$("beside").hidden, "a press chooses nothing");
  // up again before anybody has answered: the order stays
  cap.fire("pointerdown");
  cap.fire("pointerup");
  await until("both were told", () => given("release").length === 2 && voltsOf("/BUTTON") > 3 && !modules.hands.isHeld("SW1"));
  assert.deepEqual(given("hold").at(-1), { part: "SW1", react: 0 });
  cap.fire("keydown", { key: " " });
  await until("a key presses it", () => voltsOf("/BUTTON") < 0.1);
  cap.fire("keydown", { key: " ", repeat: true });
  cap.fire("keyup", { key: " " });
  await until("and lets go", () => voltsOf("/BUTTON") > 3);
  sign.fire("click");
  await until("it is held", () => voltsOf("/BUTTON") < 0.1 && sign.textContent === "Let go");
  globalThis.tellWindow({ type: "blur" });
  await new Promise((done) => setTimeout(done, 300));
  assert.ok(voltsOf("/BUTTON") < 0.1, "a held button stays down without a hand");
  cap.fire("pointerdown");
  cap.fire("pointerup");
  await until("a press lets it go", () => voltsOf("/BUTTON") > 3 && sign.textContent === "Hold");
  // a hand that leaves the window lets go
  cap.fire("pointerdown");
  await until("down", () => voltsOf("/BUTTON") < 0.1);
  globalThis.tellWindow({ type: "blur" });
  await until("nobody holds it", () => voltsOf("/BUTTON") > 3);
  cap.fire("pointerup");

  // ---- the plug ----
  const plug = () => $("plugs").children[0];
  assert.equal(plug().textContent, "USB in");
  const at = hand("PC1");
  assert.ok(at && !at.classList.contains("out"));
  plug().fire("click");
  await until("the supply is gone", () => plug().textContent === "USB out" && (voltsOf("+3V3") ?? 0) < 0.5 && at.classList.contains("out"));
  await until("it says so", () => /^Has no power/.test($("says").textContent));
  at.querySelector(".pull").fire("click");
  await until("the supply is back", () => voltsOf("+3V3") > 3 && /^Runs/.test($("says").textContent));

  // the cable tells what this computer sees
  at.querySelector(".more").fire("click");
  await until("the USB devices of the board", () => $("beside").querySelector("h2").textContent === "PC1" && /Nothing answers so far/.test(beside()));

  // ---- tools ----
  const tool = $("tool");
  button($("tools"), "Signals").fire("click");
  const [kind, length] = tool.querySelectorAll("select");
  const net = tool.querySelectorAll("input")[0];
  length.value = "0.0001";
  net.value = "LED";
  net.fire("change");
  button(tool, "Record").fire("click");
  await until("the recording", () => tool.querySelectorAll("button").some((node) => node.textContent === "Show all" && !node.hidden));
  assert.equal(tool.querySelector(".error").textContent, "", "the LED blinks");
  kind.value = "volts";
  kind.fire("change");
  button(tool, "Record").fire("click");
  await until("voltages over time", () => tool.querySelectorAll("button").some((node) => node.textContent === "Show all" && !node.hidden));
  button($("tools"), "Power").fire("click");
  await until("the supplies", () => /\+3V3 ?3\.\d\d V/.test(tool.textContent) && !tool.textContent.includes("BUTTON"));
  await until("where the power comes from and goes to", () => /PC1 UsbHost5\.\d\d V[\d.]+ .?A[\d.]+ .?W/.test(tool.textContent) && /U1/.test(tool.textContent));
  assert.equal(JSON.parse(localStorage.getItem("boardsim demo")).tool, "power", "remembered for next time");

  // breaking something builds the board again, and everything is still there
  button($("tools"), "Faults").fire("click");
  tool.querySelectorAll("input")[0].value = "R2";
  tool.querySelector("form").fire("submit");
  await until("the resistor is gone", () => live.spec.faults.length === 1 && !live.spec.parts.some((part) => part.ref === "R2"));
  await until("and it is written down", () => /remove R2/.test(tool.textContent));
  assert.ok(board.parts.get("R2").body.classList.contains("gone"));
  assert.ok(hand("SW1") && hand("PC1") && board.hands.children.filter((node) => node.dataset.part === "SW1").length === 1);
  button(tool, "Mend").fire("click");
  await until("mended", () => live.spec.faults.length === 0 && live.spec.parts.some((part) => part.ref === "R2"));
  button($("tools"), "Faults").fire("click");
  assert.ok(tool.hidden, "a second click closes a tool");

  // what was so until something was changed is no problem any more
  const now = live.findings;
  modules.live.changed({ findings: [{ severity: "error", message: "it was so", over_ns: 5 }, { severity: "error", message: "it is so" }] });
  assert.deepEqual(modules.glance.problems().map((finding) => finding.message), ["it is so"]);
  modules.live.changed({ findings: now });

  // ---- nothing is out of reach ----
  const commands = await (await fetch("/commands.json")).json();
  for (const command of commands) {
    find(command.name);
    const hit = $("hits").children.find((node) => node.querySelector("strong").textContent === command.name && node.querySelector("small").textContent === "command");
    assert.ok(hit, `${command.name} is not found`);
    hit.fire("click");
    await until(command.name, () => $("beside").querySelector("h2")?.textContent === command.name);
    assert.equal($("beside").querySelector("form").querySelectorAll("label").length, command.args.length, command.name);
  }
  for (const [text, kind, title] of [["U1.15", "pin", "U1.15"], ["button", "net", "BUTTON"], ["conso", "open", "Console"], ["power", "open", "Power"]]) {
    find(text);
    const hits = $("hits").children.map((node) => [node.querySelector("small").textContent, node.querySelector("strong").textContent]);
    assert.ok(kind === "open" && title === "Console" ? !live.ports.length || hits.some(([k, t]) => k === kind && t === title) : hits.some(([k, t]) => k === kind && t === title), `${text}: ${JSON.stringify(hits.slice(0, 5))}`);
  }
  const { read } = modules.forms;
  assert.deepEqual(read({ kind: "table" }, { value: "VBUS=J1.A4,J1.B4\nGND=J1.A1" }), { VBUS: ["J1.A4", "J1.B4"], GND: "J1.A1" });
  assert.deepEqual([read({ kind: "texts" }, { value: "a b, c" }), read({ kind: "any" }, { value: "[1,2]" }), read({ kind: "number" }, { value: "" })], [["a b", "c"], [1, 2], undefined]);
  // what nobody has touched is left out, also a choice, and a flag that is on
  assert.deepEqual([[false, false], [true, false], [false, true], [true, true]].map(([on, checked]) => read({ kind: "flag", on }, { checked })), [undefined, false, true, undefined]);
  location.hash = "#do=physics";
  await until("a choice", () => $("beside").querySelector("select")?.value === "");
  location.hash = "#do=measure";
  await until("the form", () => $("beside").querySelector("h2")?.textContent === "measure");
  $("beside").querySelector("input").value = "VBUS";
  $("command-form").fire("submit");
  await until("the measurement", () => /"volts": [45]/.test($("result").textContent));
  $("beside").querySelector("input").value = "U99.1";
  $("command-form").fire("submit");
  await until("a mistake explained", () => $("result").textContent.includes("U99"));

  // ---- places and drawing without a page ----
  const { settle, arrange, sketch } = modules.plan;
  const placed = settle([{ want: 50, size: 60 }, { want: 60, size: 60 }, { want: 390, size: 60 }], 400);
  assert.ok(placed[1].middle - placed[0].middle >= 68 && placed[2].middle === 370 && placed.every(({ row }) => row === 0));
  assert.equal(settle(Array.from({ length: 9 }, () => ({ want: 100, size: 100 })), 360).at(-1).row, 2, "what does not fit goes into another row");
  for (const [width, height] of [[1000, 700], [360, 420]]) {
    const signs = [{ x: 1, y: 10, w: 120, h: 30 }, { x: 25, y: 0, w: 120, h: 30 }, { x: 49, y: 10, w: 120, h: 132 }];
    const { mm, x, y, signs: places } = arrange({ left: 0, top: 0, right: 50, bottom: 20 }, signs, width, height);
    for (const [i, { side, out, x: sx, y: sy }] of places.entries()) {
      const [right, below] = modules.plan.outward[side];
      const [cx, cy] = [(sx - x) / mm + right * out, (sy - y) / mm + below * out];
      assert.ok(cx - signs[i].w / 2 >= 0 && cx + signs[i].w / 2 <= width && cy - signs[i].h / 2 >= 0 && cy + signs[i].h / 2 <= height, `sign ${i} is in a window of ${width}: ${cx} ${cy}`);
    }
    assert.ok(-x / mm >= 0 && (50 - x) / mm <= width && (20 - y) / mm <= height, "the whole board is seen");
  }
  assert.deepEqual(sketch({ parts: [] }).parts, []);
  // a tall sign at the side stays clear of those below
  const corner = arrange({ left: 0, top: 0, right: 30, bottom: 60 }, [{ x: 20, y: 60, w: 160, h: 30 }, { x: 30, y: 57, w: 136, h: 132 }], 900, 420);
  const [low, beside_] = corner.signs.map(({ out, x, y, side }, i) => { const [r, b] = modules.plan.outward[side]; return { x: (x - corner.x) / corner.mm + r * out, y: (y - corner.y) / corner.mm + b * out, w: [160, 136][i], h: [30, 132][i] }; });
  assert.ok(Math.abs(low.x - beside_.x) >= (low.w + beside_.w) / 2 || Math.abs(low.y - beside_.y) >= (low.h + beside_.h) / 2, "signs cover each other");
  const { shortName, facts, volts, amps } = modules.glance;
  assert.deepEqual([shortName("USB-C cable to a computer"), shortName("JHEMCU EM-40A, EX1103 7000KV"), shortName("CNHL MiniStar HV 2S 450 mAh")], ["USB-C cable", "JHEMCU EM-40A", "CNHL MiniStar HV 2S…"]);
  assert.deepEqual([volts(null), volts(3.3), volts(0.0123), volts(-0.0000001), amps(0.0596), amps(5e-9), amps(0.000012)], ["floating", "3.30 V", "12 mV", "0.00 V", "59.6 mA", "0 A", "12 µA"]);
  assert.deepEqual(facts("", { amps: 0.5, input_volts: 5, volts_in: 8, clock_hz: 168e6, on: true, deep: { er: [1, 2] } }), [["current", "500 mA"], ["input", "5.00 V"], ["voltage in", "8.00 V"], ["clock", "168 MHz"], ["on", "yes"], ["deep er", "1  2"]]);

  // ---- the end ----
  $("run").fire("click");
  await until("the pause", () => $("run").textContent === "Run" && /^Paused/.test($("says").textContent));
  const paused = live.ns;
  hand("SW1").querySelector(".cap").fire("pointerdown");
  await until("pressed", () => given("hold").length > 0 && modules.live.stateOf("SW1").closed === true);
  hand("SW1").querySelector(".cap").fire("pointerup");
  await until("released", () => modules.live.stateOf("SW1").closed === false);
  assert.equal(live.ns, paused, "a hand on a paused board lets no time pass");
  find("");
  $("name").fire("click");
  button(document.getElementById("menu"), "Switch off for good").fire("click");
  await until("the start page", () => $("board").hidden && !$("start").hidden && /Load a board/.test($("start").textContent));
  const field = $("start").querySelector("input");
  field.value = "/no/such/board";
  $("start").querySelector("form").fire("submit");
  await until("a mistake explained", () => /no\/such\/board/.test($("start").querySelector(".error").textContent));

  // commands that need no board are there without one
  find("parts search");
  $("hits").children[0].fire("click");
  await until("the form", () => $("beside").querySelector("h2")?.textContent === "parts search");
  $("beside").querySelector("input").value = "AMS1117";
  $("command-form").fire("submit");
  await until("an answer", () => /ams1117/i.test($("result")?.textContent ?? ""));

  // ---- a board dropped on the page ----
  const demo = new URL("../../tests/demo/demo.net", import.meta.url);
  const entry = (name, contents) => ({ name, isFile: true, file: (done) => done(new Blob([contents])) });
  const folder = (name, entries) => ({ name, isFile: false, createReader: () => { const left = [entries, []]; return { readEntries: (done) => done(left.shift()) }; } });
  const wires = 'wires = { VBUS = "J1.A4", GND = "J1.A1", CC = "J1.A5" }';
  const dropped = folder("Dropped", [entry("notes.txt", "no"), folder("PCB", [entry("demo.net", await readFile(demo))]), entry("board.toml", `[board]\nname = "dropped"\nschematic = "PCB/demo.net"\n[plugs.PC1]\nmodel = "UsbHost"\n${wires}\n`)]);
  $("start").querySelector(".drop").fire("drop", { dataTransfer: { items: [{ webkitGetAsEntry: () => dropped }] } });
  // where it is kept is for the user to say; the exact folder is shown before it is made
  const kept = join(await mkdtemp(join(tmpdir(), "boardsim-page-")), "dropped");
  const asked = $("start").querySelector("#project");
  await until("the question for a folder", () => !asked.hidden);
  asked.querySelector("input").value = kept;
  let shown = "";
  globalThis.confirm = (text) => ((shown = text), true);
  asked.fire("submit");
  await until("the dropped board", () => live.spec.name === "dropped" && !$("board").hidden && $("start").hidden && voltsOf("+3V3") > 3);
  assert.equal($("name").textContent, "dropped");
  assert.ok(shown.endsWith(kept), shown);
  assert.equal((await (await fetch("/start.json")).json()).boards[0].path, kept, "it is among the last ones");
  await act("stop");
  await rm(join(kept, ".."), { recursive: true });
  console.log("the page works");
} catch (error) {
  console.log(error.stack);
  await page.close();
  process.exit(1);
}
await page.close();
process.exit(0);

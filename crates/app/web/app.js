import { BoardView, bucket } from "/board.js";
import { setupControls } from "/controls.js";
import { setupLogic } from "/logic.js";

const $ = (id) => document.getElementById(id);
const live = { library: {}, generation: null, spec: null, volts: [], parts: {}, findings: [], update: null };
let selection = null; // {kind: "part", ref, pad} | {kind: "net", net} | {kind: "finding", refs}

/** Small DOM helper: h("td", {class: "number"}, "3.3 V", child) */
export function h(tag, attributes = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attributes)) {
    if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else if (value !== false && value !== null && value !== undefined) node.setAttribute(key, value === true ? "" : value);
  }
  node.append(...children.filter((c) => c !== null && c !== undefined));
  return node;
}

/** Sends a request to the simulation. Resolves to an error text, or null. */
export async function act(action) {
  try {
    const response = await fetch("/act", { method: "POST", body: JSON.stringify(action) });
    return response.ok ? null : await response.text();
  } catch {
    return "boardsim is not answering";
  }
}
async function actOrTell(action) {
  notice(await act(action));
}
function notice(text) {
  $("notice").textContent = text ?? "";
  $("notice").hidden = !text;
}

// ---- lookups ----
const part = (ref) => live.spec?.parts.find((p) => p.ref === ref);
const netNames = () => live.spec?.nets ?? [];
const pinsOf = (net) => (live.spec?.parts ?? []).flatMap((p) => p.pins.filter((q) => q.net === net).map((q) => ({ part: p, pin: q })));
const voltsOf = (net) => live.volts[netNames().indexOf(net)] ?? null;
const showVolts = (volts) => (volts === null ? "floating" : `${volts.toFixed(2)} V`);
const shortNet = (net) => net.replace(/^\//, "");

function levelName(volts) {
  return { "v-float": "floating", "v-low": "low", "v-mid": "between levels", "v-high": "high", "v-rail": "above 3.6 V" }[bucket(volts)];
}

/** What a name in a finding or in the search box means. */
function resolve(name) {
  if (netNames().includes(name)) return { kind: "net", net: name };
  if (netNames().includes(`/${name}`)) return { kind: "net", net: `/${name}` };
  if (part(name)) return { kind: "part", ref: name };
  const dot = name.lastIndexOf(".");
  const owner = part(name.slice(0, dot));
  const pin = owner?.pins.find((p) => p.number === name.slice(dot + 1) || p.name === name.slice(dot + 1));
  return pin ? { kind: "part", ref: owner.ref, pad: pin.number } : null;
}

// ---- selection ----
function select(next) {
  selection = next;
  const marks = { parts: [], nets: [], pads: [] };
  for (const item of next?.kind === "finding" ? next.refs.map(resolve).filter(Boolean) : next ? [next] : []) {
    if (item.kind === "net") marks.nets.push(item.net);
    else {
      marks.parts.push(item.ref);
      if (item.pad) marks.pads.push(`${item.ref}.${item.pad}`);
    }
  }
  if (next && marks.parts.length) board.reveal(marks.parts);
  board.highlight(marks);
  drawSelection();
}
export const selectPart = (ref) => select({ kind: "part", ref });
export const selectNet = (net) => select({ kind: "net", net });

const partLink = (ref) => h("button", { class: "link", onclick: () => selectPart(ref) }, ref);
const netLink = (net) => (net ? h("button", { class: "link", onclick: () => selectNet(net) }, shortNet(net)) : h("span", { class: "dim" }, "not connected"));

function drawSelection() {
  const box = $("selection");
  const top = box.scrollTop;
  if (selection?.kind === "part" && part(selection.ref)) box.replaceChildren(...partPanel(part(selection.ref)));
  else if (selection?.kind === "net" && netNames().includes(selection.net)) box.replaceChildren(...netPanel(selection.net));
  else if (selection?.kind === "finding") box.replaceChildren(...findingPanel(selection));
  else box.replaceChildren(...boardPanel());
  box.scrollTop = top;
}

function partPanel(item) {
  const state = live.parts[item.ref];
  const dead = state?.powered === false;
  // What the firmware uses each pin for, e.g. "SPI1_SCK".
  const functions = live.update?.status?.[item.ref]?.pins ?? {};
  const facts = live.spec.processors.includes(item.ref) ? cpuFacts(item.ref) : Object.entries(state?.state ?? {}).flatMap(([key, value]) => flatten(words(key), value));
  return [
    h("header", {}, h("h2", {}, `${item.ref}  ${item.value}`),
      h("span", { class: dead ? "error" : "dim" }, dead ? "no power" : item.model === "Unmodelled" ? "not simulated" : item.external ? "plugged in" : "")),
    ...libraryPanel(item.ref),
    facts.length ? factList(facts) : null,
    pinTable(item.pins.map((pin) => ({ label: pin.number, name: pin.name === pin.number ? "" : `${pin.name}  ${functions[pin.name] ?? ""}`, net: pin.net, on: pin.number === selection.pad }))),
  ].filter(Boolean);
}

const TRUST = {
  verified: "Tested against its datasheet and with a real driver talking to it",
  tested: "Tested against its datasheet",
  assumed: "Typical figures, not from the part's own datasheet",
};
let rulesOpen = false; // survives the redraw ten times a second

/** What the parts library says about a part, and where it got that from. */
function libraryPanel(ref) {
  const entry = live.library[ref];
  if (entry === undefined) return [];
  if (entry === null) return [h("p", { class: "error" }, "This chip is not in the parts library.")];
  const sheets = entry.datasheet.filter((sheet) => /^https?:/.test(sheet.url))
    .map((sheet) => h("a", { href: sheet.url, target: "_blank", rel: "noopener noreferrer" }, `Datasheet ${sheet.title}`));
  const rules = Object.entries(entry.rules);
  const list = h("details", { open: rulesOpen, ontoggle: (event) => (rulesOpen = event.target.open) },
    h("summary", {}, `${rules.length} rules from the datasheet`),
    h("table", {}, h("tbody", {}, ...rules.map(([rule, figure]) =>
      h("tr", {}, h("td", {}, words(rule)), h("td", {}, JSON.stringify(figure.value)), h("td", { class: "dim" }, figure.source))))));
  return [
    h("p", { class: "library" }, h("span", { title: TRUST[entry.status] }, entry.generic ? `falls under: ${entry.name}` : `library: ${entry.status}`), ...sheets),
    entry.leaves_out ? h("p", { class: "dim" }, `Not simulated: ${entry.leaves_out}`) : null,
    rules.length ? list : null,
  ].filter(Boolean);
}

const factList = (facts) =>
  h("dl", {}, ...facts.map(([key, value]) => h("div", { class: value.length > 18 ? "wide" : false }, h("dt", {}, key), h("dd", {}, value))));

/** Nothing selected: how the processors are doing. */
function boardPanel() {
  const hint = h("p", { class: "dim" }, "Select a part, a pad or a net.");
  const panels = (live.spec?.processors ?? []).flatMap((ref) => {
    const facts = cpuFacts(ref);
    return facts.length ? [h("header", {}, h("h2", {}, ref), h("span", { class: "dim" }, part(ref)?.value ?? "")), factList(facts)] : [];
  });
  return [...panels, hint];
}
function cpuFacts(ref) {
  const status = live.update?.status?.[ref];
  if (!status) return [];
  const resets = Object.entries(status.resets ?? {}).map(([cause, count]) => `${cause.replace(/\B[A-Z]/g, " $&").toLowerCase()} ${count}`).join(", ");
  return Object.entries({
    state: status.state,
    clock: status.hclk_hz ? `${status.hclk_hz / 1e6} MHz` : null,
    supply: typeof status.vdd === "number" ? `${status.vdd.toFixed(2)} V` : null,
    "boots from": status.boot,
    resets,
    USB: live.update.usb.ready ? (live.update.usb.client ? "open" : "ready") : "not connected",
    firmware: status.firmware,
  }).filter(([, value]) => value);
}

function pinTable(rows) {
  const head = h("tr", {}, ...["Pin", "Name", "Net"].map((t) => h("th", {}, t)), h("th", { class: "number" }, "Volts"));
  const body = rows.map((row) =>
    h("tr", {}, h("td", {}, row.on ? h("strong", {}, row.label) : row.label), h("td", {}, row.name), h("td", {}, netLink(row.net)),
      h("td", { class: "number" }, row.net ? showVolts(voltsOf(row.net)) : "")));
  return h("table", {}, h("thead", {}, head), h("tbody", {}, ...body));
}

function netPanel(net) {
  const volts = voltsOf(net);
  const rows = pinsOf(net).map(({ part: owner, pin }) =>
    h("tr", {}, h("td", {}, partLink(owner.ref)), h("td", {}, pin.number), h("td", {}, pin.name === pin.number ? "" : pin.name), h("td", { class: "dim" }, owner.value)));
  const level = levelName(volts);
  return [
    h("header", {}, h("h2", {}, shortNet(net)), h("span", {}, showVolts(volts)), h("span", { class: "dim" }, volts === null ? "" : level)),
    h("table", {}, h("thead", {}, h("tr", {}, ...["Part", "Pin", "Name", "Value"].map((t) => h("th", {}, t)))), h("tbody", {}, ...rows)),
  ];
}

function findingPanel(finding) {
  const links = finding.refs.map((name) => {
    const target = resolve(name);
    return target ? h("button", { class: "link", onclick: () => select(target) }, name) : name;
  });
  return [h("p", {}, finding.message), h("p", { class: "dim" }, ...links.flatMap((link, i) => (i ? [", ", link] : [link])))];
}

const words = (key) => key.replaceAll("_", " ").replace(/ dps$/, ", °/s").replace(/ hz$/, ", Hz").replace(/ g$/, ", g").replace(/ mw$/, ", mW");
function flatten(key, value) {
  if (value === null || value === undefined) return [[key, "none"]];
  if (Array.isArray(value)) {
    if (value.length > 16) return [];
    if (value.some((v) => v && typeof v === "object")) return value.flatMap((v, i) => flatten(`${key} ${i + 1}`, v));
    return [[key, value.map(plain).join("  ")]];
  }
  if (typeof value === "object") return Object.entries(value).flatMap(([k, v]) => flatten(`${key} ${words(k)}`, v));
  return [[key, plain(value)]];
}
function plain(value) {
  if (typeof value === "boolean") return value ? "yes" : "no";
  if (typeof value === "number") return Number.isInteger(value) ? (value || 0).toLocaleString("en") : value.toFixed(3); // no "-0"
  return String(value);
}

// ---- board ----
const board = new BoardView($("pcb"), (ref, pad) => {
  if (!ref) return select(null);
  if (pad === null) return selectPart(ref);
  // A pad stands for its net; a second click goes on to the part.
  const net = part(ref)?.pins.find((p) => p.number === pad)?.net;
  if (net && !(selection?.kind === "net" && selection.net === net)) selectNet(net);
  else select({ kind: "part", ref, pad });
});
board.onSide = (back) => $("side").setAttribute("aria-pressed", back);
$("side").addEventListener("click", () => {
  board.showSide(!board.back);
  if (selection?.kind === "net") select(selection);
  else select(null);
});
$("fit").addEventListener("click", () => board.fit());
$("find").addEventListener("change", (event) => {
  const found = resolve(event.target.value.trim());
  if (found) {
    select(found);
    event.target.value = "";
  }
});

// LED brightness 0 to 1, whatever the model calls it.
function lit(ref) {
  const state = live.parts[ref]?.state ?? {};
  return Number(state.brightness ?? state.lit ?? state.on ?? 0);
}

async function loadArt(tries = 40) {
  const missing = new Set(["front-copper", "front-silk", "back-copper", "back-silk"]);
  while (missing.size && tries-- > 0) {
    for (const name of [...missing]) {
      const response = await fetch(`/art/${name}.svg`);
      if (!response.ok) break;
      board.addArt(name, await response.text());
      missing.delete(name);
    }
    if (missing.size) await new Promise((done) => setTimeout(done, 1500)); // KiCad is still plotting
  }
}

// ---- goggles ----
const screen = $("screen");
let onScreen = true;
new IntersectionObserver(([entry]) => (onScreen = entry.isIntersecting)).observe(screen);
async function goggles() {
  const pen = screen.getContext("2d");
  for (;;) {
    const started = performance.now();
    const wanted = onScreen && !document.hidden && live.update;
    if (wanted) {
      try {
        const picture = await createImageBitmap(await (await fetch("/video.png")).blob());
        if (screen.height !== picture.height) screen.height = picture.height;
        pen.drawImage(picture, 0, 0);
      } catch {
        // the server went away; the event stream says so
      }
    }
    const every = !wanted || !live.update.running ? 400 : live.update.video?.live ? 50 : 250;
    await new Promise((done) => setTimeout(done, Math.max(10, every - (performance.now() - started))));
  }
}

let shownPath = "";
function drawPath(video) {
  const text = JSON.stringify(video);
  if (text === shownPath) return;
  shownPath = text;
  const box = $("path");
  if (!video) return box.replaceChildren("There is no camera and video transmitter on this board.");
  const stop = video.stops_at ?? Infinity;
  const hops = video.hops.map((ref, i) => {
    const name = h("span", { class: i > stop ? "after" : false }, partLink(ref));
    return i ? h("span", {}, i - 1 === stop ? h("strong", {}, " × ") : " → ", name) : name;
  });
  box.replaceChildren(...hops, ...(video.reason ? [h("br"), h("span", { class: "error" }, `No signal: ${video.reason}.`)] : []));
}

// ---- findings, motors, faults ----
// When each finding last happened again, so that passing trouble can be told from lasting trouble.
const lastSeen = new Map();
const QUIET_NS = 3e9;
const findingKey = (finding) => `${finding.code} ${finding.refs}`;
const isOver = (finding) => live.update && live.update.ns - (lastSeen.get(findingKey(finding))?.ns ?? 0) > QUIET_NS;
let shownOver = "";
function watchFindings(ns) {
  for (const finding of live.findings) {
    const key = findingKey(finding);
    if (lastSeen.get(key)?.count !== finding.count) lastSeen.set(key, { count: finding.count, ns });
  }
  const over = live.findings.filter(isOver).map(findingKey).join();
  if (over !== shownOver) drawFindings();
  shownOver = over;
}

const RANK = { error: 0, warning: 1, info: 2 };
function drawFindings() {
  const sorted = [...live.findings].sort((a, b) => RANK[a.severity] - RANK[b.severity] || a.first_ns - b.first_ns);
  $("finding-list").replaceChildren(
    ...(sorted.length ? sorted.map((finding) =>
      h("li", {}, h("span", { class: finding.severity === "error" ? "error" : "dim" }, finding.severity),
        h("button", { class: "text", onclick: () => select({ kind: "finding", ...finding }) }, finding.message,
          finding.count > 1 ? h("span", { class: "dim" }, ` (${finding.count} times${isOver(finding) ? ", not any more" : ""})`) : null))) : [h("li", {}, "Nothing found.")]));
  const count = (severity) => live.findings.filter((f) => f.severity === severity).length;
  const [errors, warnings] = [count("error"), count("warning")];
  const many = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
  $("verdict").textContent = [errors ? many(errors, "error") : "", warnings ? many(warnings, "warning") : ""].filter(Boolean).join(", ") || "no errors";
  $("verdict").classList.toggle("bad", errors > 0);
}

function drawMotors() {
  const esc = live.spec.parts.find((p) => p.model === "Esc4in1");
  const motors = esc && live.parts[esc.ref]?.state?.motors;
  $("motors").hidden = !motors;
  if (!motors) return;
  const rows = motors.map((motor, i) => {
    const share = Math.max(0, Math.min(1, motor.throttle ?? 0));
    return h("tr", {}, h("td", {}, `M${i + 1}`), h("td", {}, h("div", { class: "level" }, h("span", { style: `width:${(share * 100).toFixed(1)}%` }))),
      h("td", { class: "number" }, `${(share * 100).toFixed(1)} %`), h("td", { class: "number" }, `${Math.round(motor.rpm ?? 0).toLocaleString("en")} rpm`));
  });
  $("motor-table").replaceChildren(h("tbody", {}, ...rows));
}

const FAULT_HINTS = {
  cut: ["Pin, like U2.1", null],
  swap: ["Pin, like U2.13", "with pin, like U2.14"],
  short: ["Net or pin", "to net or pin"],
  value: ["Part, like R23", "New value, like 10k"],
  remove: ["Part, like R19", null],
  move: ["Wire, like ESC1.M1", "to pad, like J2.4"],
};
function drawFaultForm() {
  const [first, second] = FAULT_HINTS[$("fault-kind").value];
  $("fault-a").placeholder = first;
  $("fault-a").setAttribute("aria-label", first);
  $("fault-b").hidden = !second;
  $("fault-b").required = Boolean(second);
  $("fault-b").placeholder = second ?? "";
  $("fault-b").setAttribute("aria-label", second ?? "");
}
$("fault-kind").addEventListener("change", drawFaultForm);
$("fault-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const [kind, a, b] = ["fault-kind", "fault-a", "fault-b"].map((id) => $(id).value.trim());
  const fault = FAULT_HINTS[kind][1] ? `${kind} ${a} ${b}` : `${kind} ${a}`;
  if (await restart([...live.spec.faults, fault])) event.target.reset();
  drawFaultForm();
});
/** Restarts with these faults, and goes back to the old ones when they make no sense. */
async function restart(faults) {
  const before = live.spec?.faults ?? [];
  const button = $("fault-form").querySelector("button");
  button.disabled = true;
  notice("Restarting the board.");
  const error = await act({ do: "restart", faults });
  button.disabled = false;
  $("fault-error").textContent = error ?? "";
  $("fault-error").hidden = !error;
  if (error && faults.length !== before.length) await act({ do: "restart", faults: before });
  return !error;
}
function drawFaults() {
  $("fault-list").replaceChildren(...live.spec.faults.map((fault, index) =>
    h("li", {}, fault, h("button", { onclick: () => restart(live.spec.faults.filter((_, i) => i !== index)) }, "Remove"))));
}

// ---- run bar ----
$("run").addEventListener("click", () => actOrTell({ do: "run", on: !live.update?.running }));
$("speed").addEventListener("click", () => actOrTell({ do: "speed", max: !live.update?.max_speed }));
$("power").addEventListener("click", () => actOrTell({ do: "power_cycle" }));
$("restart").addEventListener("click", () => restart(live.spec?.faults ?? []));

// ---- live data ----
async function loadBoard(generation) {
  const { spec, generation: now } = await (await fetch("/board.json")).json();
  live.generation = now;
  live.spec = spec;
  $("name").textContent = spec.name;
  document.title = `${spec.name} - boardsim`;
  board.netNames = spec.nets;
  board.setSpec(spec);
  const names = [...spec.parts.map((p) => p.ref), ...spec.nets, ...spec.parts.flatMap((p) => (p.pins.length > 2 ? p.pins.map((q) => `${p.ref}.${q.number}`) : []))];
  $("everything").replaceChildren(...names.map((name) => new Option("", name)));
  $("net-names").replaceChildren(...spec.nets.map((name) => new Option("", name)));
  controls.refresh();
  logic.refresh();
  drawFaults();
  select(selection);
  return now === generation;
}

let loading = false;
async function receive(update) {
  if (update.generation !== live.generation) {
    if (loading) return;
    loading = true;
    try {
      await loadBoard(update.generation);
    } finally {
      loading = false;
    }
    live.parts = {};
    lastSeen.clear();
  }
  live.update = update;
  live.volts = update.volts;
  Object.assign(live.parts, update.parts);
  if (update.findings) {
    live.findings = update.findings;
    drawFindings();
  }
  watchFindings(update.ns);
  $("clock").textContent = `${(update.ns / 1e9).toFixed(2)} s`;
  $("ratio").textContent = update.running ? `${update.ratio.toFixed(2)}×` : "paused";
  $("run").textContent = update.running ? "Pause" : "Run";
  $("speed").textContent = update.max_speed ? "Speed: max" : "Speed: 1×";
  notice(update.error ?? update.notice);
  board.update(live.volts, live.parts, lit);
  drawPath(update.video);
  drawMotors();
  controls.update(update);
  if (selection?.kind !== "finding" && !box().contains(document.activeElement)) drawSelection();
}
const box = () => $("selection");

function connect() {
  const source = new EventSource("/events");
  source.onmessage = (event) => receive(JSON.parse(event.data));
  source.onerror = () => {
    // The browser tries again by itself. After a new start everything is sent again.
    live.generation = null;
    notice("Lost the connection to boardsim. Trying again.");
  };
}

const controls = setupControls({ act: actOrTell, spec: () => live.spec, partState: (ref) => live.parts[ref]?.state ?? {}, h });
const logic = setupLogic({ netNames, selectNet, chips: busChips });

/** Parts whose nets are worth recording together, buses first. */
function busChips() {
  const signal = (pin) => pin.net && !/^\/?(GND|VBUS|\+.*)$/.test(pin.net) && !/^(V(DD|CC|BAT|BUS).*|[ADP]VDD|[ADP]?GND)$/.test(pin.name);
  const order = ["CS", "CSB", "SCLK", "SCK", "CLK", "SDI", "DI", "SDIN", "SDO", "DO", "SDOUT"];
  const place = (pin) => (order.indexOf(pin.name) + order.length + 1) % (order.length + 1);
  const wanted = { ICM42688P: 0, BMP280: 1, W25Q128: 1, AT7456E: 1, Qmc5883l: 2, Esc4in1: 3, CrsfReceiver: 3, GpsUblox: 3, VtxTramp: 3, UsbHost: 4 };
  return (live.spec?.parts ?? [])
    .filter((p) => p.model in wanted)
    .sort((a, b) => wanted[a.model] - wanted[b.model])
    .map((p) => ({ ref: p.ref, label: `${p.ref} ${p.value}`, nets: [...new Set(p.pins.filter(signal).sort((a, b) => place(a) - place(b)).map((q) => q.net))] }))
    .filter((chip) => chip.nets.length);
}

drawFaultForm();
drawSelection();
board.load(await (await fetch("/geometry.json")).json());
live.library = await (await fetch("/library.json")).json();
loadArt();
connect();
goggles();

// The page: the board, one panel next to it, and a search box that reaches everything.
import { BoardView, bucket } from "/board.js";
import { makeControls } from "/controls.js";
import { makeForm } from "/forms.js";
import { setupLogic } from "/logic.js";
import { Lamps, Printed, controlGroups, mix, signalChips } from "/model.js";
import { lampList, screenPanel, serialPanel } from "/panels.js";

const $ = (id) => document.getElementById(id);
const live = { board: null, name: "", spec: null, settings: {}, supplies: [], lacks: {}, volts: [], parts: {}, findings: [], update: null };
let commands = [];
let lamps = {};
let lampClock = new Lamps();
let printed = [];
/** What the panel shows: {tab: "wrong" | "part" | ...}, with ref, net or command. */
let shown = { tab: "wrong" };
let panel = null; // {update()} of the panel, if it has something that lives

/** Small DOM helper: h("td", {class: "number"}, "3.3 V", child) */
export function h(tag, attributes = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attributes)) {
    if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else if (value !== false && value !== null && value !== undefined) node.setAttribute(key, value === true ? "" : value);
  }
  node.append(...children.flat().filter((child) => child !== null && child !== undefined && child !== false));
  return node;
}

/** Carries out a command. Resolves to its result, or throws what it says. */
async function call(command, given = {}) {
  let response;
  try {
    response = await fetch(`/api/${command.replaceAll(" ", "_")}`, { method: "POST", body: JSON.stringify(given) });
  } catch {
    throw new Error("boardsim is not answering");
  }
  if (!response.ok) throw new Error(await response.text());
  return response.json();
}
/** The same for a button: trouble goes to the line on top. */
async function act(command, given) {
  try {
    const result = await call(command, given);
    notice(null);
    return result;
  } catch (error) {
    notice(error.message);
    return null;
  }
}
function notice(text) {
  $("notice").textContent = text ?? "";
  $("notice").hidden = !text;
}

// ---- lookups ----
const partOf = (ref) => live.spec?.parts.find((part) => part.ref === ref);
const nets = () => live.spec?.nets ?? [];
const plain = (net) => net.replace(/^\//, "");
const voltsOf = (net) => live.volts[nets().indexOf(net)] ?? null;
const showVolts = (volts) => (volts === null ? "floating" : `${volts.toFixed(2)} V`);

/** What a name in a finding means: a part, a net, or a pin like "U1.5" or "U1 pin 5 (SCL)". */
function resolve(name) {
  const net = [name, `/${name}`].find((candidate) => nets().includes(candidate));
  if (net) return { tab: "net", net };
  const [, ref, pin] = name.match(/^([^. ]+)(?:\.| pin )?([^ ]*)/) ?? [];
  const part = partOf(ref);
  const pad = part?.pins.find((p) => p.number === pin || p.name === pin)?.number;
  return part ? { tab: "part", ref, pad } : null;
}

// ---- the panel ----
const partLink = (ref) => h("button", { class: "link", onclick: () => show({ tab: "part", ref }) }, ref);
const netLink = (net) => (net ? h("button", { class: "link", onclick: () => show({ tab: "net", net }) }, plain(net)) : h("span", { class: "dim" }, "not connected"));
const kit = { h, act, call, partLink, netLink, showVolts, voltsOf, partOf, plain, live, notice };

/** Panels by name. A tab is there only if the board has something for it. */
const PANELS = {
  wrong: { title: () => `What is wrong${live.findings.length ? ` (${live.findings.length})` : ""}`, make: wrongPanel },
  part: { make: () => partPanel(shown.ref, shown.pad) },
  net: { make: () => netPanel(shown.net) },
  serial: { title: () => "Serial port", when: () => live.update?.ports.length, make: () => serialPanel(kit, () => live.update?.ports ?? [], () => printed) },
  screens: { title: () => "Screen", when: () => Object.keys(live.update?.screens ?? {}).length, make: () => screenPanel(kit, () => live.update?.screens ?? {}) },
  around: { title: () => "Around the board", when: () => controlGroups(live.spec, live.settings).length, make: aroundPanel },
  record: { title: () => "Record signals", when: () => nets().length, make: recordPanel },
  command: { make: () => makeForm(kit, commands.find((command) => command.name === shown.name), names()) },
};

function show(next) {
  shown = next;
  const make = PANELS[next.tab].make;
  panel = null;
  const nodes = make();
  if (nodes?.update) panel = nodes;
  $("panel").replaceChildren(...[nodes].flat().filter(Boolean));
  $("panel").scrollTop = 0;
  drawTabs();
  mark();
  panel?.update?.();
}

function drawTabs() {
  const tabs = Object.entries(PANELS).filter(([, tab]) => tab.title && (!tab.when || tab.when()));
  const key = JSON.stringify([shown.tab, tabs.map(([name, tab]) => [name, tab.title()])]);
  if (drawTabs.shown === key) return;
  drawTabs.shown = key;
  $("tabs").replaceChildren(...tabs.map(([name, tab]) =>
    h("button", { "aria-pressed": String(shown.tab === name), onclick: () => show({ tab: name }) }, tab.title())));
}

/** Shows on the board what the panel is about. */
function mark() {
  const about = shown.tab === "finding" ? shown.about : [shown];
  const parts = about.filter((item) => item.tab === "part").map((item) => item.ref);
  board.highlight({
    parts,
    nets: about.filter((item) => item.tab === "net").map((item) => item.net),
    pads: about.filter((item) => item.pad).map((item) => `${item.ref}.${item.pad}`),
  });
  if (parts.length) board.reveal(parts);
}

const RANK = { error: 0, warning: 1, info: 2 };
function wrongPanel() {
  const list = h("ul", { id: "finding-list" });
  const lacks = h("div", {});
  let seen = "";
  panel = {
    update() {
      const key = JSON.stringify([live.board, live.findings.map((f) => [f.code, f.refs, f.count > 1])]);
      if (key === seen) return;
      seen = key;
      const sorted = [...live.findings].sort((a, b) => RANK[a.severity] - RANK[b.severity] || a.first_ns - b.first_ns);
      const row = (finding) => {
        const about = finding.refs.map(resolve).filter(Boolean);
        const links = finding.refs.map((name) => (resolve(name) ? h("button", { class: "link", onclick: () => show(resolve(name)) }, name) : null)).filter(Boolean);
        const over = (on) => () => board.highlight(on ? { parts: about.map((a) => a.ref).filter(Boolean), nets: about.map((a) => a.net).filter(Boolean) } : {});
        return h("li", { class: finding.severity, onpointerenter: over(true), onpointerleave: over(false) }, h("p", {}, finding.message), links.length ? h("p", { class: "about" }, links.flatMap((link, i) => (i ? [" ", link] : [link]))) : null);
      };
      const [serious, notes] = [sorted.filter((f) => f.severity !== "info"), sorted.filter((f) => f.severity === "info")];
      list.replaceChildren(...(serious.length ? serious.map(row) : [h("li", {}, "Nothing is wrong so far.")]),
        ...(notes.length ? [h("li", {}, h("details", {}, h("summary", {}, `${notes.length} small notes`), h("ul", {}, ...notes.map(row))))] : []));
      const missing = live.lacks.missing ?? [];
      lacks.replaceChildren(...(missing.length ? [h("h2", {}, "Not in the library yet"), h("ul", {}, ...missing.map((entry) => h("li", {}, entry.parts.flatMap((ref, i) => (i ? [" ", partLink(ref)] : [partLink(ref)])), h("span", { class: "dim" }, `  ${entry.value}`))))] : []));
    },
  };
  return [list, lacks];
}

const words = (key) => key.replaceAll("_", " ");
/** A state as lines of name and value; long lists are left out. */
function facts(key, value) {
  if (value === null || value === undefined) return [];
  if (Array.isArray(value)) {
    if (value.length > 16) return [];
    if (value.some((v) => v && typeof v === "object")) return value.flatMap((v, i) => facts(`${key} ${i + 1}`, v));
    return [[key, value.map(short).join("  ")]];
  }
  if (typeof value === "object") return Object.entries(value).flatMap(([k, v]) => facts(`${key} ${words(k)}`.trim(), v));
  return [[key, short(value)]];
}
function short(value) {
  if (typeof value === "boolean") return value ? "yes" : "no";
  if (typeof value === "number") return Number.isInteger(value) ? (value || 0).toLocaleString("en") : value.toFixed(3); // no "-0"
  return String(value);
}

function partPanel(ref, pad) {
  const part = partOf(ref);
  if (!part) return h("p", {}, `${ref} is not on the board.`);
  const own = live.settings[ref] ?? [];
  const controls = own.length ? makeControls(kit, [{ title: "", controls: own.map((setting) => ({ ...setting, parts: [ref] })) }]) : null;
  const state = h("span", {});
  const list = h("dl", {});
  const pins = part.pins.map((pin) => ({ pin, volts: h("td", { class: "number" }), used: h("span", { class: "dim" }) }));
  const table = h("table", {}, h("tbody", {}, ...pins.map(({ pin, volts, used }) =>
    h("tr", { class: pin.number === pad ? "chosen" : false }, h("td", {}, pin.number), h("td", {}, pin.name === pin.number ? "" : pin.name, " ", used), h("td", {}, netLink(pin.net)), volts))));
  const about = h("div", {});
  call("part", { part: ref }).then((full) => about.replaceChildren(...libraryLines(full)), () => {});
  panel = {
    update() {
      const now = live.parts[ref];
      const dead = now?.powered === false;
      state.className = dead ? "error" : "dim";
      state.textContent = dead ? "no supply" : part.model === "Unmodelled" ? "not simulated" : part.external ? "plugged in" : "";
      const status = { ...live.update?.status?.[ref] };
      const functions = status.pins ?? {};
      for (const key of ["pins", "cores", "console", "time_ns", "instructions", "name"]) delete status[key];
      const lines = [...facts("", status), ...facts("", now?.state ?? {})].filter(([key]) => !own.some((setting) => words(setting.key) === key) && key !== "leaves out");
      list.replaceChildren(...lines.map(([key, value]) => h("div", { class: value.length > 18 ? "wide" : false }, h("dt", {}, key), h("dd", {}, value))));
      for (const { pin, volts, used } of pins) {
        volts.textContent = pin.net ? showVolts(voltsOf(pin.net)) : "";
        used.textContent = functions[pin.name] ?? "";
      }
      controls?.update();
    },
  };
  return [h("header", {}, h("h2", {}, `${ref}  ${part.value}`), state), controls?.node, list, table, about];
}

function libraryLines({ library, note, findings }) {
  const sheets = (library?.datasheets ?? []).filter((sheet) => /^https?:/.test(sheet.url))
    .map((sheet) => h("a", { href: sheet.url, target: "_blank", rel: "noopener noreferrer" }, sheet.title));
  const figures = Object.entries(library?.figures ?? {});
  return [
    ...findings.map((finding) => h("p", { class: finding.severity === "info" ? "dim" : "error" }, finding.message)),
    note ? h("p", { class: "dim" }, note) : null,
    library?.not_simulated ? h("p", { class: "dim" }, `Not simulated: ${library.not_simulated}`) : null,
    sheets.length ? h("p", { class: "about" }, sheets.flatMap((sheet, i) => (i ? [" ", sheet] : [sheet]))) : null,
    figures.length ? h("details", {}, h("summary", {}, `${figures.length} figures from the datasheet`),
      h("table", {}, h("tbody", {}, ...figures.map(([name, figure]) => h("tr", {}, h("td", {}, words(name)), h("td", {}, JSON.stringify(figure.value)), h("td", { class: "dim" }, figure.source)))))) : null,
  ].filter(Boolean);
}

function netPanel(net) {
  if (!nets().includes(net)) return h("p", {}, `${plain(net)} is not on the board.`);
  const volts = h("span", {});
  const pins = live.spec.parts.flatMap((part) => part.pins.filter((pin) => pin.net === net).map((pin) => ({ part, pin })));
  panel = { update: () => (volts.textContent = showVolts(voltsOf(net))) };
  return [
    h("header", {}, h("h2", {}, plain(net)), volts, h("button", { onclick: () => show({ tab: "record", nets: [net] }) }, "Record")),
    h("table", {}, h("tbody", {}, ...pins.map(({ part, pin }) =>
      h("tr", {}, h("td", {}, partLink(part.ref)), h("td", {}, pin.name === pin.number ? pin.number : `${pin.number}  ${pin.name}`), h("td", { class: "dim" }, part.value))))),
  ];
}

/** Supplies, buttons and what the sensors feel, with what comes of it: voltages and LEDs. */
function aroundPanel() {
  const controls = makeControls(kit, controlGroups(live.spec, live.settings));
  const rails = live.supplies.map((net) => ({ net, volts: h("dd", {}) }));
  const lights = lampList(kit);
  panel = {
    update() {
      controls.update();
      rails.forEach(({ net, volts }) => (volts.textContent = showVolts(voltsOf(net))));
      lights.update(lamps);
    },
  };
  return [
    controls.node,
    rails.length ? h("dl", { id: "rail-list" }, ...rails.map(({ net, volts }) => h("div", {}, h("dt", {}, netLink(net)), volts))) : null,
    lights.node,
  ];
}

function recordPanel() {
  const logic = setupLogic(kit, { chips: signalChips(live.spec, live.supplies), nets: shown.nets ?? [] });
  return logic.nodes;
}

// ---- search ----
function names() {
  return { parts: (live.spec?.parts ?? []).map((part) => part.ref), nets: nets().map(plain) };
}
/** Parts, nets and commands that fit, best first. */
function hits(text) {
  const wanted = text.trim().toLowerCase();
  if (!wanted) return commands.map((command) => ({ kind: "command", title: command.name, about: command.about, go: () => show({ tab: "command", name: command.name }) }));
  const all = [
    ...(live.spec?.parts ?? []).map((part) => ({ kind: "part", title: part.ref, about: part.value, go: () => show({ tab: "part", ref: part.ref }) })),
    ...nets().map((net) => ({ kind: "net", title: plain(net), about: showVolts(voltsOf(net)), go: () => show({ tab: "net", net }) })),
    ...commands.map((command) => ({ kind: "command", title: command.name, about: command.about, go: () => show({ tab: "command", name: command.name }) })),
  ];
  const rank = ({ title, about }) => {
    const name = title.toLowerCase();
    return name === wanted ? 0 : name.startsWith(wanted) ? 1 : name.includes(wanted) ? 2 : about.toLowerCase().includes(wanted) ? 3 : 9;
  };
  return all.map((hit) => [rank(hit), hit]).filter(([rank]) => rank < 9).sort(([a], [b]) => a - b).map(([, hit]) => hit);
}
let found = [];
let at = 0;
function drawHits() {
  const open = document.activeElement === $("find");
  $("hits").hidden = !open || !found.length;
  $("find").setAttribute("aria-expanded", String(open && found.length > 0));
  $("hits").replaceChildren(...found.map((hit, index) =>
    h("li", { role: "option", "aria-selected": String(index === at), onpointerdown: (event) => { event.preventDefault(); choose(hit); } }, h("strong", {}, hit.title), h("span", { class: "dim" }, hit.about), h("span", { class: "kind" }, hit.kind))));
}
function choose(hit) {
  $("find").value = "";
  $("find").blur();
  found = [];
  drawHits();
  hit?.go();
}
function search() {
  found = hits($("find").value).slice(0, 60);
  at = 0;
  drawHits();
}
$("find").addEventListener("input", search);
$("find").addEventListener("focus", search);
$("find").addEventListener("blur", drawHits);
$("find").addEventListener("keydown", (event) => {
  const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
  if (step && found.length) {
    event.preventDefault();
    at = (at + step + found.length) % found.length;
    drawHits();
    $("hits").children[at]?.scrollIntoView({ block: "nearest" });
  } else if (event.key === "Enter") {
    event.preventDefault();
    choose(found[at]);
  } else if (event.key === "Escape") {
    $("find").blur();
  }
});
addEventListener("keydown", (event) => {
  if (event.key !== "/" || /^(input|select|textarea)$/i.test(document.activeElement?.tagName ?? "")) return;
  event.preventDefault();
  $("find").focus();
});

// ---- the board ----
const board = new BoardView($("pcb"), (ref, pad) => {
  if (!ref) return show({ tab: "wrong" });
  if (pad === null) return show({ tab: "part", ref });
  // A pad stands for its net; a second click goes on to the part.
  const net = partOf(ref)?.pins.find((pin) => pin.number === pad)?.net;
  show(net && !(shown.tab === "net" && shown.net === net) ? { tab: "net", net } : { tab: "part", ref, pad });
});
board.onSide = (back) => $("side").setAttribute("aria-pressed", String(back));
$("side").addEventListener("click", () => {
  board.showSide(!board.back);
  mark();
});
$("fit").addEventListener("click", () => board.fit());
$("run").addEventListener("click", () => act(live.update?.running ? "pause" : "run"));

async function loadArt(tries = 40) {
  const missing = new Set(["front-copper", "front-silk", "back-copper", "back-silk"]);
  while (missing.size && tries-- > 0) {
    for (const name of [...missing]) {
      const response = await fetch(`/art/${name}.svg`);
      if (!response.ok) return; // a board without a drawing works too
      board.addArt(name, await response.text());
      missing.delete(name);
    }
  }
}

// ---- live data ----
async function loadBoard() {
  const { name, spec, settings, supplies, library_lacks: lacks } = await (await fetch("/board.json")).json();
  if (live.name !== name) {
    board.load(await (await fetch("/geometry.json")).json());
    loadArt().catch(() => {});
  }
  Object.assign(live, { name, spec, settings, supplies, lacks, parts: {} });
  $("name").textContent = spec.name;
  document.title = `${spec.name} - boardsim`;
  board.netNames = spec.nets;
  board.setSpec(spec);
  lampClock = new Lamps();
  printed = [];
}

async function receive(update) {
  if (update.ended) {
    notice("This board has been switched off for good.");
    return;
  }
  const fresh = update.board !== live.board;
  if (fresh) {
    await loadBoard();
    live.board = update.board;
  }
  live.update = update;
  live.volts = update.volts;
  Object.assign(live.parts, update.parts);
  if (update.findings) live.findings = update.findings;
  update.ports.forEach((port, index) => {
    printed[index] ??= new Printed();
    if (port.text) printed[index].add(port.text);
  });
  lamps = lampClock.look(update.ns, live.parts);
  $("clock").textContent = `${(update.ns / 1e9).toFixed(2)} s`;
  $("clock").title = update.running ? `Simulated time, running at ${update.ratio.toFixed(2)} of real time` : "Simulated time, paused";
  $("run").textContent = update.running ? "Pause" : "Run";
  board.update(live.volts, live.parts, (ref) => mix(lamps[ref] ?? []));
  if (fresh) show(shown);
  drawTabs();
  panel?.update?.();
}

function connect() {
  const source = new EventSource("/events");
  // One after the other: each update only has what is new since the one before.
  let turn = Promise.resolve();
  source.onmessage = (event) => {
    turn = turn.then(() => receive(JSON.parse(event.data))).catch((error) => notice(`This page has a problem: ${error.message}`));
  };
  source.onopen = () => notice(null);
  source.onerror = () => {
    // The browser tries again by itself. After a new start everything is sent again.
    live.board = null;
    notice("Lost the connection to boardsim. Trying again.");
  };
}

commands = await (await fetch("/commands.json")).json();
connect();

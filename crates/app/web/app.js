// The page: the board, a bar above it, what is chosen beside it, and one tool below it.
import { Board } from "/board.js";
import { $, act, h, notice } from "/dom.js";
import { setupFind } from "/find.js";
import { makeForm } from "/forms.js";
import { problems, plain, probed, shortName, verdict } from "/glance.js";
import { connect, drawHands, isIn, letGo, mainPlugs, update as updateHands } from "/hands.js";
import { netView, page, partView, problemsView } from "/inspect.js";
import { built, changed, live } from "/live.js";
import { mix } from "/model.js";
import { sketch } from "/plan.js";
import { startView } from "/start.js";
import { TOOLS } from "/tools.js";

let commands = [];
let isOver = false; // the board has been switched off from here
let beside = null; // the view beside the board
let tool = null; // the open tool: {name, update, node}
let kept = {}; // what is remembered about this board

// ---- places ----
/** A place is written after the # of the address: the way back works, and it can be sent to somebody. */
const KEYS = { part: "part", pad: "pad", net: "net", problems: "problems", command: "do" };
function placeNow() {
  const given = new URLSearchParams(location.hash.slice(1));
  return Object.fromEntries(Object.entries(KEYS).filter(([, key]) => given.has(key)).map(([name, key]) => [name, given.get(key)]));
}
function go(place) {
  if (place.tool) return openTool(place.tool, place);
  const next = new URLSearchParams(Object.entries(place).filter(([, value]) => value !== null && value !== undefined).map(([name, value]) => [KEYS[name], value]));
  const hash = next.size ? `#${next}` : "#";
  if (location.hash === hash || (hash === "#" && !location.hash)) return arrive();
  location.hash = hash; // `hashchange` does the rest
}
/** Shows what the address says. */
function arrive() {
  const place = placeNow();
  const { part, pad = null, net, command } = place;
  const make = part ? () => partView(part, pad) : net ? () => netView(net) : "problems" in place ? problemsView : command ? () => commandView(command) : null;
  beside = make?.() ?? null;
  const aside = $("beside");
  aside.hidden = !beside;
  if (beside) {
    aside.replaceChildren(
      h("header", {}, h("h2", { tabindex: "-1" }, beside.title), beside.about ? h("span", { class: "dim" }, beside.about) : null, h("button", { class: "plain close", "aria-label": "Close", onclick: () => go({}) }, "×")),
      h("div", { class: "inside" }, ...beside.nodes));
    aside.scrollTop = 0;
    beside.update?.();
    // what was chosen from has gone: a reader goes on with what has opened
    if (document.activeElement === document.body) aside.querySelector("h2").focus();
    if (tool && small.matches) openTool(null, { forget: false });
  }
  if (part) board.reveal(part);
  mark();
}
/** Shows on the board what is chosen, or for a moment something else. */
function mark(instead = null) {
  const { part, pad, net } = placeNow();
  board.select(instead ?? { parts: part ? [part] : [], nets: net ? [net] : [], pads: part && pad ? [`${part}.${pad}`] : [] });
}
function commandView(name) {
  const command = commands.find((command) => command.name === name);
  if (!command) return { title: name, nodes: [h("p", {}, "There is no such command.")] };
  return { title: name, nodes: makeForm(command, { parts: live.spec.parts.map((part) => part.ref), nets: live.spec.nets.map(plain) }) };
}
Object.assign(page, { go, highlight: mark, hasCommand: (name) => commands.some((command) => command.name === name) });
addEventListener("hashchange", arrive);

// ---- tools, one at a time ----
/** There is room for either a tool or what is chosen. */
const small = matchMedia("(max-width: 719px)");
const offered = () => TOOLS.filter((tool) => tool.when());
function openTool(name, given = {}) {
  const wanted = offered().find((tool) => tool.name === name);
  tool?.close?.();
  tool = wanted ? { ...wanted, ...wanted.make(given) } : null;
  $("tool").hidden = !tool;
  $("tool").setAttribute("aria-label", tool?.title ?? "");
  $("tool").replaceChildren(...(tool ? [h("div", { class: "inside" }, ...tool.nodes)] : []));
  if (given.forget !== false) remember({ tool: tool?.name ?? null });
  drawTools();
  tool?.update?.();
  if (tool && beside && small.matches) go({});
}
function drawTools() {
  const names = offered().map(({ name }) => name).join();
  const key = `${names} ${tool?.name}`;
  if (drawTools.shown === key) return;
  drawTools.shown = key;
  $("tools").replaceChildren(...offered().map(({ name, title }) =>
    h("button", { class: "plain", "aria-pressed": String(tool?.name === name), onclick: () => openTool(tool?.name === name ? null : name) }, title)));
}
function remember(more) {
  kept = { ...kept, ...more };
  try {
    localStorage.setItem(`boardsim ${live.spec.name}`, JSON.stringify(kept));
  } catch {
    // a private window keeps nothing
  }
}
function recall() {
  try {
    kept = JSON.parse(localStorage.getItem(`boardsim ${live.spec.name}`)) ?? {};
  } catch {
    kept = {};
  }
}
page.kept = () => kept;
page.remember = remember;

// ---- the board ----
export const board = new Board($("pcb"), {
  pick(under) {
    if (!under) return go({});
    const { net, ref } = probed(under);
    // a pad stands for its net; a second click goes on to its part
    if (net && placeNow().net !== net) return go({ net });
    if (ref) return go({ part: ref, pad: net ? under.pad : null });
  },
  point(under, event) {
    const probe = $("probe");
    probe.hidden = !under;
    if (!under) return (pointed = null);
    pointed = under;
    readProbe();
    const { left, top, width } = $("board").getBoundingClientRect();
    const [x, y] = [event.clientX - left, event.clientY - top];
    probe.setAttribute("style", `${x > width - 220 ? `right:${width - x + 14}px` : `left:${x + 14}px`};top:${Math.max(4, y - 44)}px`);
  },
});
let pointed = null; // what is under the mouse
function readProbe() {
  if (!pointed) return;
  const { title, where, reads } = probed(pointed);
  const key = [title, where, reads].join("\n");
  if ($("probe").dataset.shown === key && !$("probe").hidden) return;
  $("probe").setAttribute("data-shown", key);
  $("probe").replaceChildren(h("strong", {}, title), reads ? h("span", {}, reads) : "", where ? h("small", {}, where) : "");
}
board.onTurn = (back) => {
  $("turn").textContent = back ? "Show front" : "Show back";
};
board.onLook = (closer) => ($("whole").hidden = !closer);
$("turn").addEventListener("click", () => board.turn(!board.back));
$("whole").addEventListener("click", () => board.fit());

// ---- the bar ----
$("run").addEventListener("click", () => act(live.running ? "pause" : "run"));
$("status").addEventListener("click", () => go("problems" in placeNow() ? {} : { problems: "" }));
$("notice-close").addEventListener("click", () => notice(null));
function drawBar() {
  const { sign, text } = verdict();
  if ($("says").textContent !== text) {
    $("says").textContent = text;
    $("status").className = `plain ${sign}`;
    $("sign").textContent = { wrong: "!", good: "✓", still: "–" }[sign];
  }
  $("run").textContent = live.running ? "Pause" : "Run";
  $("run").title = `${(live.ns / 1e9).toFixed(1)} s have passed on the board${live.running ? `, at ${live.ratio.toFixed(2)} of real speed` : ""}`;
  const plugs = mainPlugs();
  const key = JSON.stringify(plugs.map(({ plug }) => [plug, isIn(plug)]));
  if (drawBar.plugs === key) return;
  drawBar.plugs = key;
  $("plugs").replaceChildren(...plugs.map(({ plug, is, model }) => {
    const name = model === "UsbHost" ? (plugs.length > 1 ? `USB ${plug}` : "USB") : shortName(is || plug, 14);
    return h("button", { class: isIn(plug) ? "in" : "out", "aria-pressed": String(isIn(plug)), title: isIn(plug) ? "Pull it out" : "Plug it in", onclick: () => connect(plug, !isIn(plug)) }, h("span", { class: "socket", "aria-hidden": "true" }), `${name} ${isIn(plug) ? "in" : "out"}`);
  }));
}

/** Other boards that run, another one to load, and what is done to this one as a whole. */
async function menu() {
  const open = $("menu");
  if (open) return closeMenu();
  const node = h("div", { id: "menu", role: "menu" });
  const item = (text, does, about = "") => h("button", { class: "plain", role: "menuitem", onclick: () => { closeMenu(); does(); } }, text, about ? h("span", { class: "dim" }, about) : null);
  const fill = (others) => node.replaceChildren(
    ...others.map((other) => item(other.name, () => (other.page && !other.here ? (location.href = other.page) : act("use", { name: other.name })), "running")),
    item("Load another board", () => startView(true)),
    item("Switch on from the start", () => act("reset")),
    item("Take all power away and back", () => act("power", { to: "cycle" })),
    item("Switch off for good", () => { isOver = true; act("stop"); }));
  fill([]);
  $("who").append(node);
  $("name").setAttribute("aria-expanded", "true");
  node.children[0].focus();
  const running = await act("sessions");
  if (running) fill(running.sessions.filter((other) => other.name !== live.name));
}
function closeMenu() {
  $("menu")?.remove();
  $("name").setAttribute("aria-expanded", "false");
}
$("name").addEventListener("click", () => (live.board ? menu() : null));
addEventListener("click", (event) => { if ($("menu") && !$("who").contains(event.target)) closeMenu(); });
addEventListener("keydown", (event) => {
  if (event.key !== "Escape") return;
  if ($("menu")) closeMenu();
  else if (beside) go({});
  else if (tool) openTool(null);
});

// ---- live data ----
async function load() {
  const about = await (await fetch("/board.json")).json();
  if (about.none) return false;
  // a drawing made of the schematic is as good as new while it has all the parts
  const has = new Set(live.drawing?.parts.map((part) => part.ref));
  const known = live.drawing && live.drawn === about.drawn && live.spec.name === about.spec.name && (!live.drawing.isSketch || about.spec.parts.every((part) => part.external || !part.pins.length || has.has(part.ref)));
  const another = live.spec.name !== about.spec.name;
  const drawing = known ? live.drawing : await fetch("/drawing.json").then((response) => (response.ok ? response.json() : null), () => null);
  built({ ...about, drawing: drawing?.parts?.length ? drawing : sketch(about.spec) });
  if (another) recall();
  $("name").textContent = live.spec.name;
  document.title = `${live.spec.name} - boardsim`;
  return true;
}
let drawn = null; // the drawing that is shown

/** Everything on the page for a board that is new or built again. */
function open() {
  startView(false);
  $("status").hidden = $("run").hidden = false;
  if (drawn !== live.drawing) board.load((drawn = live.drawing));
  board.reset();
  board.connect(new Set((live.lacks.missing ?? []).flatMap((entry) => entry.parts)));
  drawHands(board, (ref) => go({ part: ref }));
  drawTools.shown = null;
  openTool(tool?.name ?? kept.tool);
  if (!kept.seen) {
    // the first thing to know about a board: what is wrong, and what is simulated
    remember({ seen: true });
    if (!location.hash && (problems().length || live.lacks.missing?.length)) return go({ problems: "" });
  }
  arrive();
}

async function receive(news) {
  if (news.none) {
    live.board = null;
    isOver = false;
    $("status").hidden = $("run").hidden = $("tool").hidden = true;
    if (!("command" in placeNow())) go({});
    $("plugs").replaceChildren();
    drawBar.plugs = null;
    $("name").textContent = "boardsim";
    return startView(true, true);
  }
  const fresh = news.board !== undefined && news.board !== live.board;
  if (fresh && !(await load())) return;
  changed(news);
  if (fresh) open();
  board.update(new Set(problems().flatMap((finding) => finding.parts)), (ref) => mix(live.lamps[ref]));
  updateHands();
  drawBar();
  drawTools();
  readProbe();
  beside?.update?.();
  tool?.update?.();
}

function listen() {
  const source = new EventSource("/events");
  // One after the other: each only has what is new since the one before.
  let turn = Promise.resolve();
  source.onmessage = (event) => {
    turn = turn.then(() => receive(JSON.parse(event.data))).catch((error) => {
      console.error(error);
      notice(`This page has a problem: ${error.message}`);
    });
  };
  source.onopen = () => notice(null);
  source.onerror = () => {
    // The browser tries again by itself, and then gets everything again.
    live.board = null;
    notice(isOver ? "The board is switched off, and boardsim has ended with it." : "Lost the connection to boardsim. Trying again.");
  };
}
/** A page that goes away must not leave a finger on a button. */
const leave = () => letGo((ref) => navigator.sendBeacon?.("/api/release", JSON.stringify({ part: ref, react: 0 })));
addEventListener("pagehide", leave);
addEventListener("blur", () => letGo());

commands = await (await fetch("/commands.json")).json();
setupFind({ commands, tools: offered, go });
listen();

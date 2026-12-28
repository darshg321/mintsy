// What stands beside the board: a part, a net, or what is wrong. Each view is {title, about, nodes, update}.
import { call, h } from "/dom.js";
import { makeControls } from "/controls.js";
import { count, facts, isSupply, level, plain, problems, problemsAt, volts, words } from "/glance.js";
import { connect, hold, isHeld, isIn, pressable } from "/hands.js";
import { hasNet, live, partOf, pinsOn, stateOf, voltsOf } from "/live.js";

/** Set by app.js: `go(place)`, `highlight({parts, nets})`, `hasCommand(name)`. */
export const page = {};

export const partLink = (ref) => h("button", { class: "link", onclick: () => page.go({ part: ref }) }, ref);
export const netLink = (net) => (net ? h("button", { class: "link", onclick: () => page.go({ net }) }, plain(net)) : h("span", { class: "dim" }, "not connected"));
const spaced = (nodes) => nodes.flatMap((node, i) => (i ? [" ", node] : [node]));

// ---- what is wrong ----
/** Things from "SHT41 answers at 0x44" down to small notes, with what follows from each. `own`: leaves its name out. */
function findingRow(finding, own = null) {
  const over = (on) => () => page.highlight(on ? finding : null);
  const names = [...finding.parts.filter((ref) => ref !== own).map(partLink), ...finding.nets.filter((net) => net !== own).map(netLink)];
  const after = finding.cause === undefined ? [] : live.findings.filter((other) => other.cause !== null && live.findings[other.cause] === finding);
  return h("li", { class: finding.severity, onpointerenter: over(true), onpointerleave: over(false) },
    h("p", {}, finding.message),
    ...(finding.evidence ?? []).map(({ what, shows }) => h("p", { class: "dim" }, `${what}: ${shows}`)),
    names.length ? h("p", {}, spaced(names)) : null,
    after.length ? h("details", {}, h("summary", {}, `${after.length} more because of this`), h("ul", { class: "findings" }, ...after.map((f) => findingRow(f)))) : null);
}
const fold = (title, ...nodes) => h("details", {}, h("summary", {}, title), ...nodes);

export function problemsView() {
  const list = h("ul", { class: "findings" });
  const notes = h("div", {});
  let seen = null;
  const lacks = (title, entries) => fold(title, h("ul", { class: "lacks" }, ...entries.map((entry) => h("li", {}, spaced(entry.parts.map(refLink)), h("span", { class: "dim" }, ` ${entry.value}${entry.why ? `. ${entry.why}` : ""}`)))));
  // a part that is not simulated has nothing to open, but a place
  const refLink = (ref) => (partOf(ref) ? partLink(ref) : h("button", { class: "link", onclick: () => page.highlight({ parts: [ref], nets: [] }) }, ref));
  const { missing = [], roughly = [] } = live.lacks;
  const parts = (entries) => entries.reduce((sum, entry) => sum + entry.parts.length, 0);
  const library = h("section", {}, h("h3", {}, "Parts"),
    h("p", {}, live.simulated.parts ? `${live.simulated.parts} parts are simulated.` : ""),
    missing.length ? open(lacks(`${count(parts(missing), "part")} not in the library yet`, missing)) : null,
    missing.length && page.hasCommand("parts new") ? h("button", { onclick: () => page.go({ command: "parts new" }) }, "Add a part") : null,
    roughly.length ? lacks(`${count(parts(roughly), "part")} only roughly`, roughly) : null);
  return {
    title: "What is wrong",
    nodes: [list, notes, library],
    update() {
      const key = JSON.stringify(live.findings.map((f) => [f.message, f.cause, f.evidence]));
      if (key === seen) return;
      seen = key;
      const serious = problems();
      const small = live.findings.filter((f) => f.severity === "info" && (f.cause ?? null) === null);
      list.replaceChildren(...(serious.length ? serious.map((f) => findingRow(f)) : [h("li", {}, "Nothing so far.")]));
      notes.replaceChildren(...(small.length ? [fold(count(small.length, "small note"), h("ul", { class: "findings" }, ...small.map((f) => findingRow(f))))] : []));
    },
  };
}
function open(details) {
  details.open = true;
  return details;
}

// ---- a part ----
/** What can be done to it by hand, with the same words as on the board. */
function handles(ref) {
  const control = live.controls.find(({ part }) => part === ref);
  const plugs = live.plugs.filter(({ plug, at }) => plug === ref || at[0] === ref);
  const nodes = [];
  const updates = [];
  if (control?.is === "button") {
    const press = h("button", {}, "Press");
    pressable(press, ref);
    const keep = h("button", { onclick: () => hold(ref, !isHeld(ref)) });
    updates.push(() => {
      keep.textContent = isHeld(ref) ? "Let go" : "Hold down";
      keep.setAttribute("aria-pressed", String(isHeld(ref)));
    });
    nodes.push(press, keep);
  }
  for (const { plug, is } of plugs) {
    const button = h("button", { onclick: () => connect(plug, !isIn(plug)) });
    updates.push(() => (button.textContent = `${isIn(plug) ? "Pull out" : "Plug in"}${plug === ref ? "" : ` ${is || plug}`}`));
    nodes.push(button);
  }
  return nodes.length ? { node: h("div", { class: "row" }, ...nodes), update: () => updates.forEach((show) => show()) } : null;
}

const HIDDEN = new Set(["pins", "cores", "console", "time_ns", "instructions", "cycles", "name", "leaves_out", "closed", "latching", "connected", "lit", "lit_ns", "lit_since", "color", "junctions"]);
/** The state of a part as lines, without what is shown elsewhere. */
function stateLines(ref, settings) {
  const own = Object.fromEntries(Object.entries({ ...live.status[ref], ...stateOf(ref) }).filter(([key]) => !HIDDEN.has(key) && !settings.some((setting) => setting.key === key)));
  const lamps = live.lamps[ref] ?? [];
  const light = lamps.map(({ color, share }) => [lamps.length > 1 ? color : "light", share > 0.995 ? "on" : share < 0.005 ? "off" : `${(share * 100).toFixed(share < 0.1 ? 1 : 0)} %`]);
  return [...light, ...facts("", own)];
}
export function lines() {
  const list = h("dl", {});
  const rows = new Map();
  /** Only what is different is written, so that marked text and the place of the page stay. */
  function show(entries) {
    if ([...rows.keys()].join("\n") !== entries.map(([name]) => name).join("\n")) {
      rows.clear();
      list.replaceChildren(...entries.map(([name]) => {
        const value = h("dd", {});
        rows.set(name, value);
        return h("div", {}, h("dt", {}, name), value);
      }));
    }
    for (const [name, value] of entries) {
      const node = rows.get(name);
      if (node.textContent !== value) node.textContent = value;
      node.parentElement.classList.toggle("wide", value.length > 22);
    }
  }
  return { node: list, show };
}

export function partView(ref, pad = null) {
  const part = partOf(ref);
  if (!part) return { title: ref, nodes: [h("p", {}, "It is not simulated, or not on this board.")] };
  // whether it is plugged in has a button of its own
  const settings = (live.settings[ref] ?? []).filter(({ key }) => key !== "connected" && key !== "closed");
  const controls = settings.length ? makeControls([{ title: "", controls: settings.map((setting) => ({ ...setting, parts: [ref] })) }]) : null;
  const hands = handles(ref);
  const state = h("p", { class: "error", hidden: true });
  const wrong = h("ul", { class: "findings" });
  const list = lines();
  const picture = ref in live.screens ? h("img", { class: "picture", alt: `Picture on ${ref}`, hidden: true }) : null;
  const pins = part.pins.map((pin) => ({ pin, value: h("td", { class: "number" }), used: h("span", { class: "dim" }) }));
  const table = h("table", {}, h("tbody", {}, ...pins.map(({ pin, value, used }) =>
    h("tr", { class: pin.number === pad ? "chosen" : false }, h("td", { class: "dim" }, pin.number), h("td", {}, pin.name === pin.number ? "" : pin.name, " ", used), h("td", {}, netLink(pin.net)), value))));
  const about = h("div", { class: "about" });
  call("part", { part: ref }).then((full) => about.replaceChildren(...libraryLines(full)), () => {});
  const runs = live.spec.processors?.includes(ref);
  let seen = null;
  let version = 0;
  return {
    title: ref,
    about: part.value,
    nodes: [state, hands?.node, runs ? h("div", { class: "row" }, h("button", { onclick: () => page.go({ tool: "programs" }) }, "Program")) : null, wrong, controls?.node, picture, list.node, pins.length > 12 && !pad ? fold(`${pins.length} pins`, table) : table, about],
    update() {
      const out = part.external && !isIn(ref);
      const dead = live.parts[ref]?.powered === false;
      const says = out ? "Not plugged in." : dead ? "It has no supply." : "";
      state.hidden = !says;
      state.className = out ? "dim" : "error";
      state.textContent = says;
      const own = problemsAt(ref);
      const key = JSON.stringify(own.map((f) => [f.message, f.evidence]));
      if (key !== seen) wrong.replaceChildren(...own.map((f) => findingRow({ ...f, cause: undefined }, ref)));
      seen = key;
      list.show(stateLines(ref, settings));
      const used = live.status[ref]?.pins ?? {};
      for (const row of pins) {
        row.value.textContent = row.pin.net ? volts(voltsOf(row.pin.net)) : "";
        row.used.textContent = used[row.pin.name] ?? "";
      }
      hands?.update();
      controls?.update();
      const [width, , newest] = live.screens[ref] ?? [];
      if (picture && width && newest !== version && picture.dataset.busy !== "1") {
        version = newest;
        picture.hidden = false;
        picture.setAttribute("data-busy", "1");
        picture.onload = picture.onerror = () => picture.setAttribute("data-busy", "0");
        picture.src = `/screen.png?${new URLSearchParams({ part: ref, version })}`;
      }
    },
  };
}

function libraryLines({ library, note, state }) {
  const sheets = (library?.datasheets ?? []).filter((sheet) => /^https?:/.test(sheet.url ?? ""))
    .map((sheet) => h("a", { href: sheet.url, target: "_blank", rel: "noopener noreferrer" }, sheet.title || "Datasheet"));
  const figures = Object.entries(library?.figures ?? {});
  const leaves = library?.not_simulated ?? state?.leaves_out;
  return [
    note ? h("p", { class: "dim" }, note) : null,
    leaves ? h("p", { class: "dim" }, `Not simulated: ${leaves}`) : null,
    sheets.length ? h("p", {}, spaced(sheets)) : null,
    figures.length ? fold(count(figures.length, "figure from the datasheet", "figures from the datasheet"),
      h("table", {}, h("tbody", {}, ...figures.map(([name, figure]) => h("tr", {}, h("td", {}, words(name)), h("td", {}, typeof figure.value === "object" ? JSON.stringify(figure.value) : String(figure.value)), h("td", { class: "dim" }, figure.source ?? "")))))) : null,
  ].filter(Boolean);
}

// ---- a net ----
export function netView(net) {
  if (!hasNet(net)) return { title: plain(net), nodes: [h("p", {}, "It is not on this board.")] };
  const reads = h("p", { class: "reads" });
  const wrong = h("ul", { class: "findings" }, ...problemsAt(net).map((f) => findingRow({ ...f, cause: undefined }, net)));
  const pins = pinsOn(net);
  return {
    title: plain(net),
    nodes: [reads, h("div", { class: "row" }, h("button", { onclick: () => page.go({ tool: "signals", nets: [net] }) }, "Record")), wrong,
      h("table", {}, h("tbody", {}, ...pins.slice(0, 200).map(({ part, pin }) =>
        h("tr", {}, h("td", {}, partLink(part.ref)), h("td", {}, pin.name === pin.number ? pin.number : `${pin.number} ${pin.name}`), h("td", { class: "dim" }, part.value)))))],
    update: () => (reads.textContent = [volts(voltsOf(net)), isSupply(net) ? "" : level(net)].filter(Boolean).join(", ")),
  };
}

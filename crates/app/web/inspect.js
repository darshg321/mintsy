// What stands beside the board: a part, a net, or what is wrong. Each view is {title, about, nodes, update}.
import { act, call, h } from "/dom.js";
import { makeControls } from "/controls.js";
import { amps, count, facts, isDead, isSupply, level, plain, power, problems, problemsAt, volts, words } from "/glance.js";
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
    ...finding.evidence.map(({ what, shows }) => h("p", { class: "dim" }, `${what}: ${shows}`)),
    names.length ? h("p", {}, spaced(names)) : null,
    after.length ? h("details", {}, h("summary", {}, `${after.length} more because of this`), h("ul", { class: "findings" }, ...after.map((f) => findingRow(f)))) : null);
}
const fold = (title, ...nodes) => h("details", {}, h("summary", {}, title), ...nodes);

export function problemsView() {
  const list = h("ul", { class: "findings" });
  const notes = h("div", {});
  let seen = null;
  const needs = h("section", { hidden: true });
  let asked = -Infinity;
  const need = ({ next = [] }) => {
    needs.hidden = !next.length;
    needs.replaceChildren(h("h3", {}, "What the board still needs"), ...next.map((text) => h("p", {}, text)));
  };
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
    nodes: [list, notes, needs, library],
    update() {
      if (performance.now() - asked > 3000 && !document.hidden) {
        asked = performance.now();
        call("board").then(need, () => {});
      }
      const key = JSON.stringify(live.findings.map((f) => [f.message, f.cause, f.evidence, f.over_ns]));
      if (key === seen) return;
      seen = key;
      const serious = problems();
      const small = live.findings.filter((f) => f.severity === "info" && f.cause === null && f.over_ns === null);
      const over = live.findings.filter((f) => f.severity !== "info" && f.over_ns !== null);
      const folded = (title, own) => (own.length ? [fold(title, h("ul", { class: "findings" }, ...own.map((f) => findingRow(f))))] : []);
      list.replaceChildren(...(serious.length ? serious.map((f) => findingRow(f)) : [h("li", {}, "Nothing so far.")]));
      notes.replaceChildren(...folded(count(small.length, "small note"), small), ...folded(`${count(over.length, "problem")} until something was changed`, over));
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

/** What this computer sees of the board through a USB cable. */
function usbSection() {
  const list = h("ul", {});
  const button = h("button", {});
  let connected = false;
  let asked = -Infinity;
  const show = (usb) => {
    connected = usb.connected_to_this_computer;
    button.textContent = connected ? "Take them away from this computer" : "Let every program use them";
    button.hidden = !page.hasCommand(connected ? "usb disconnect" : "usb connect"); // from another computer
    const row = (device) => h("li", {}, device.name ?? device.part, h("span", { class: "dim" }, ` ${[device.id, ...(device.files ?? device.serial_ports ?? []), device.trouble].filter(Boolean).join(", ")}`));
    list.replaceChildren(...(usb.devices.length ? usb.devices.map(row) : [h("li", { class: "dim" }, "Nothing answers so far.")]));
  };
  button.addEventListener("click", async () => {
    const usb = await act(connected ? "usb disconnect" : "usb connect");
    if (usb) show(usb);
    else setup.hidden = false;
  });
  const setup = h("button", { hidden: true, onclick: () => page.go({ command: "setup usb" }) }, "What has to be allowed once");
  return {
    node: h("section", {}, h("h3", {}, "USB devices of the board"), list, h("div", { class: "row" }, button, setup)),
    update() {
      if (performance.now() - asked < 2000 || document.hidden) return;
      asked = performance.now();
      call("usb").then(show, () => {});
    },
  };
}
/** Records a speaker for a moment and plays it here. */
function listenRow(ref) {
  const player = h("audio", { controls: true, hidden: true });
  const button = h("button", {}, "Listen");
  button.addEventListener("click", async () => {
    button.disabled = true;
    button.textContent = "Listening";
    const sound = await act("sound", { part: ref, seconds: 2, data: true });
    button.disabled = false;
    button.textContent = "Listen";
    if (!sound?.wav_base64) return;
    player.src = `data:audio/wav;base64,${sound.wav_base64}`;
    player.hidden = false;
    player.play?.()?.catch?.(() => {}); // a browser may want a click on the player first
  });
  return h("div", { class: "row" }, button, player);
}

const MEASURE_EVERY = 1000; // milliseconds
const HIDDEN = new Set(["pins", "cores", "console", "time_ns", "instructions", "cycles", "name", "leaves_out", "closed", "latching", "connected", "lit", "lit_ns", "lit_since", "color", "junctions", "registers", "flash", "pc", "lockup", "crash", "trouble"]);
/** The state of a part as lines, without what is shown elsewhere. */
function stateLines(ref, settings) {
  const { state, firmware } = live.status[ref] ?? {}; // these first
  const own = Object.fromEntries(Object.entries({ state, firmware, ...live.status[ref], ...stateOf(ref) }).filter(([key]) => !HIDDEN.has(key) && !settings.some((setting) => setting.key === key)));
  const lamps = live.lamps[ref] ?? [];
  const light = lamps.map(({ color, share }) => [lamps.length > 1 ? color : "light", share > 0.995 ? "on" : share < 0.005 ? "off" : `${(share * 100).toFixed(share < 0.1 ? 1 : 0)} %`]);
  return [...light, ...facts("", own)];
}
const FIRST = 12; // lines that are shown at once
/** A list of names and values that is written again and again. */
function lines() {
  const [list, rest, title] = [h("dl", {}), h("dl", {}), h("summary", {})];
  const more = h("details", { hidden: true }, title, rest);
  const rows = new Map();
  /** Only what is different is written, so that marked text and the place of the page stay. */
  function show(entries) {
    if ([...rows.keys()].join("\n") !== entries.map(([name]) => name).join("\n")) {
      rows.clear();
      const all = entries.map(([name]) => {
        const value = h("dd", {});
        rows.set(name, value);
        return h("div", {}, h("dt", {}, name), value);
      });
      const shown = all.length > FIRST + 2 ? FIRST : all.length;
      list.replaceChildren(...all.slice(0, shown));
      rest.replaceChildren(...all.slice(shown));
      more.hidden = shown === all.length;
      title.textContent = `${all.length - shown} more`;
    }
    for (const [name, value] of entries) if (rows.get(name).textContent !== value) rows.get(name).textContent = value;
  }
  return { node: [list, more], show };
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
  const pins = part.pins.map((pin) => ({ pin, value: h("td", { class: "number" }), current: h("td", { class: "number dim" }), used: h("span", { class: "dim" }) }));
  const table = h("table", {}, h("tbody", {}, ...pins.map(({ pin, value, current, used }) =>
    h("tr", { class: pin.number === pad ? "chosen" : false }, h("td", { class: "dim" }, pin.number), h("td", {}, pin.name === pin.number ? "" : pin.name, " ", used), h("td", {}, netLink(pin.net)), value, current))));
  const about = h("div", { class: "about" });
  const meter = { asked: -Infinity, busy: false, reads: [], pins: new Map() };
  /** What is only worked out when somebody asks: currents, power, temperature. */
  async function measure() {
    if (meter.busy || document.hidden || performance.now() - meter.asked < MEASURE_EVERY) return;
    const first = meter.asked === -Infinity;
    Object.assign(meter, { busy: true, asked: performance.now() });
    const full = await call("part", { part: ref }).catch(() => null);
    meter.busy = false;
    if (!full) return;
    if (first) about.replaceChildren(...libraryLines(full));
    const { watts, celsius } = full;
    meter.reads = [...(typeof watts === "number" ? [["power", power(watts)]] : []), ...(typeof celsius === "number" ? [["temperature, roughly", `${Math.round(celsius)} °C`]] : [])];
    meter.pins = new Map((full.pins ?? []).map((pin) => [pin.pin, pin.amps]));
  }
  const runs = live.spec.processors?.includes(ref);
  const usb = part.model === "UsbHost" ? usbSection() : null;
  let seen = null;
  let version = 0;
  return {
    title: ref,
    about: part.value,
    nodes: [state, hands?.node, runs && page.hasCommand("program") ? h("div", { class: "row" }, h("button", { onclick: () => page.go({ tool: "programs" }) }, "Program")) : null, /Speaker/.test(part.model) ? listenRow(ref) : null, wrong, usb?.node, controls?.node, picture, list.node, pins.length > 12 && !pad ? fold(`${pins.length} pins`, table) : table, about],
    update() {
      measure();
      const out = part.external && !isIn(ref);
      const dead = isDead(ref);
      const { lockup, crash, trouble } = live.status[ref] ?? {};
      const says = out ? "Not plugged in." : dead ? "It has no supply." : [lockup, crash, trouble].find((text) => typeof text === "string") ?? "";
      state.hidden = !says;
      state.className = out ? "dim" : "error";
      state.textContent = says;
      const own = problemsAt(ref);
      const key = JSON.stringify(own.map((f) => [f.message, f.evidence]));
      if (key !== seen) wrong.replaceChildren(...own.map((f) => findingRow({ ...f, cause: undefined }, ref)));
      seen = key;
      list.show([...meter.reads, ...stateLines(ref, settings)]);
      const used = live.status[ref]?.pins ?? {};
      for (const row of pins) {
        const through = meter.pins.get(row.pin.number);
        row.value.textContent = row.pin.net ? volts(voltsOf(row.pin.net)) : "";
        row.current.textContent = typeof through === "number" ? amps(through) : "";
        row.used.textContent = used[row.pin.name] ?? "";
      }
      hands?.update();
      usb?.update();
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
    .map((sheet) => h("a", { href: sheet.url, target: "_blank", rel: "noopener noreferrer" }, `Datasheet ${sheet.title ?? ""}`.trim()));
  const figures = Object.entries(library?.figures ?? {});
  const leaves = library?.not_simulated ?? state?.leaves_out;
  return [
    note ? h("p", { class: "dim" }, note) : null,
    leaves ? h("p", { class: "dim" }, `Not simulated: ${leaves}`) : null,
    sheets.length ? h("p", {}, spaced(sheets)) : null,
    figures.length ? fold(count(figures.length, "figure from the datasheet", "figures from the datasheet"),
      h("table", {}, h("tbody", {}, ...figures.map(([name, figure]) => h("tr", {}, h("td", {}, words(name)), h("td", {}, typeof figure.value === "object" ? JSON.stringify(figure.value) : String(figure.value)), h("td", { class: "dim" }, cited(figure, library))))))) : null,
  ].filter(Boolean);
}

/** Where a figure is from: table or section, and the document at that page if there is a link. */
function cited({ source = "", page: at }, library) {
  const url = library.datasheets?.[0]?.url;
  const says = [source, at ? `page ${at}` : ""].filter(Boolean).join(", ");
  return at && /^https?:/.test(url ?? "") ? h("a", { href: `${url}#page=${at}`, target: "_blank", rel: "noopener noreferrer" }, says) : says;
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

// The tools below the board, one open at a time, and only those that this board has a use for.
import { consoleTool } from "/console.js";
import { makeControls } from "/controls.js";
import { act, call, h } from "/dom.js";
import { amps, plain, power, volts, words } from "/glance.js";
import { netLink, page, partLink } from "/inspect.js";
import { live, partOf, voltsOf } from "/live.js";
import { controlGroups, signalChips } from "/model.js";
import { pathField } from "/paths.js";
import { signalsTool } from "/signals.js";

/** {name, title, about, when(), make(given)}; `make` returns {nodes, update, close}. */
export const TOOLS = [
  { name: "console", title: "Console", about: "What the board prints, and a line to answer", when: () => live.ports.length > 0, make: consoleTool },
  { name: "signals", title: "Signals", about: "Record nets: levels with decoded bytes, or voltages", when: () => live.spec.nets.length > 0, make: ({ nets = [] }) => signalsTool({ chips: signalChips(live.spec, live.supplies), wanted: nets }) },
  { name: "power", title: "Power", about: "Voltages of the supplies, and what is drawn from them", when: () => live.supplies.length > 0, make: powerTool },
  { name: "around", title: "Surroundings", about: "What the sensors feel", when: () => surroundings().length > 0, make: aroundTool },
  { name: "programs", title: "Programs", about: "What the processors run, and giving them something else", when: () => (live.spec.processors ?? []).length > 0 && page.hasCommand("program"), make: programsTool },
  { name: "faults", title: "Faults", about: "Break something, and mend it", when: () => live.spec.parts.length > 0, make: faultsTool },
];

const surroundings = () => controlGroups(live.spec, live.settings, new Set(live.controls.map(({ part }) => part)));
function aroundTool() {
  const controls = makeControls(surroundings());
  return { nodes: [controls.node], update: controls.update };
}

const COUNT_EVERY = 2000; // milliseconds
/** Voltages of the supplies, and once in a while what a power meter at every part would show. */
function powerTool() {
  const rails = live.supplies.map((net) => ({ net, value: h("td", { class: "number" }) }));
  const [from, to, notes] = [h("tbody", {}), h("tbody", {}), h("div", {})];
  const cell = (text) => h("td", { class: "number" }, text);
  const row = (part, ...cells) => h("tr", {}, h("td", {}, partLink(part.part), h("span", { class: "dim" }, ` ${part.is ?? ""}`)), ...cells.map(cell));
  const list = (title, body) => h("section", {}, h("h3", {}, title), h("table", {}, body));
  let [asked, busy] = [-Infinity, false];
  async function count() {
    if (busy || document.hidden || performance.now() - asked < COUNT_EVERY) return;
    [asked, busy] = [performance.now(), true];
    // no time passes on a paused board because somebody looks at it
    const sum = await call("consumption", { seconds: live.running ? 0.1 : 0 }).catch(() => null);
    busy = false;
    if (!sum) return;
    from.replaceChildren(...sum.supplies.map((part) => row(part, volts(part.volts), amps(part.amps), power(part.watts))));
    to.replaceChildren(...sum.parts.map((part) => row(part, power(part.watts), `${part.celsius} °C`)));
    const hours = Object.entries(sum.hours_of_battery_at_this_rate ?? sum.hours_of_battery_at_most ?? {});
    const most = "hours_of_battery_at_most" in sum ? " at most" : "";
    notes.replaceChildren(...hours.map(([ref, time]) => h("p", {}, partLink(ref), ` lasts ${lasting(time)}${most} like this.`)), sum.not_counted ? h("p", { class: "dim" }, `${sum.not_counted}.`) : "");
  }
  return {
    nodes: [h("div", { class: "columns" }, list("Voltages", h("tbody", {}, ...rails.map(({ net, value }) => h("tr", {}, h("td", {}, netLink(net)), value)))), list("Fed by", from), list("Taken by", to)), notes],
    update() {
      for (const { net, value } of rails) value.textContent = volts(voltsOf(net));
      count();
    },
  };
}
const lasting = (hours) => (hours < 1 ? `${Math.round(hours * 60)} min` : hours < 48 ? `${Number(hours.toPrecision(2))} h` : `${Math.round(hours / 24)} days`);

function programsTool() {
  const rows = live.spec.processors.map((ref) => {
    const state = h("span", { class: "dim" });
    const field = pathField({ label: `Program for ${ref}`, value: live.programs?.[ref] ?? "", placeholder: "Path of the firmware or bitstream" });
    const button = h("button", {}, "Load");
    const form = h("form", { class: "line" }, field.node, button);
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      button.disabled = true;
      await act("program", { processor: ref, file: field.value() });
      button.disabled = false;
    });
    return { ref, state, node: h("div", { class: "program" }, h("p", {}, partLink(ref), ` ${partOf(ref)?.value ?? ""} `, state), form) };
  });
  return {
    nodes: [...rows.map(({ node }) => node), h("p", { class: "dim" }, "The board is switched on again from the start with it.")],
    update() {
      for (const { ref, state } of rows) state.textContent = words(String(live.status[ref]?.state ?? ""));
    },
  };
}

/** What can be broken: the word for it, and what it needs. */
const FAULTS = [
  ["remove", "Take a part off", ["Part"]],
  ["cut", "Cut a pin loose", ["Pin, like U1.5"]],
  ["short", "Join two nets", ["Net or pin", "Net or pin"]],
  ["swap", "Swap two pins", ["Pin", "Pin"]],
  ["value", "Fit another value", ["Part", "Value"]],
  ["move", "Move a wire of a plug", ["Wire, like BAT1.POS", "Net or pin"]],
];
function faultsTool() {
  const broken = live.spec.faults ?? [];
  const what = h("select", { "aria-label": "What to break" }, ...FAULTS.map(([verb, title]) => h("option", { value: verb }, title)));
  const fields = h("span", { class: "line" });
  const names = h("datalist", { id: "fault-names" }, ...live.spec.parts.map((part) => h("option", { value: part.ref })), ...live.spec.nets.map((net) => h("option", { value: net })));
  const choose = () => {
    const [, , wants] = FAULTS.find(([verb]) => verb === what.value);
    fields.replaceChildren(...wants.map((name) => h("input", { placeholder: name, "aria-label": name, required: true, list: name === "Value" ? null : "fault-names", autocomplete: "off", spellcheck: "false" })));
  };
  what.addEventListener("change", choose);
  choose();
  const button = h("button", {}, "Break it");
  const form = h("form", { class: "line" }, what, fields, button);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    // a net keeps the slash of its name even if it was typed without
    const named = (text) => (live.spec.nets.includes(text) ? text : live.spec.nets.find((net) => plain(net) === text) ?? text);
    button.disabled = true;
    await act("fault", { fault: [what.value, ...[...fields.querySelectorAll("input")].map((input) => named(input.value.trim()))].join(" ") });
    button.disabled = false;
  });
  return {
    nodes: [form, names, broken.length
      ? h("ul", { class: "broken" }, ...broken.map((fault) => h("li", {}, fault, " ", h("button", { onclick: () => act("repair", { fault }) }, "Mend"))))
      : h("p", { class: "dim" }, "The board is as it was designed. After a change it is switched on again from the start.")],
  };
}

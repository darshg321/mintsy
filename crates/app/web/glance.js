// What the page says about the board in a few words, and what it finds by name. Nothing here touches the page.
import { hasNet, live, netNow, partOf, supplyAt, voltsOf } from "/live.js";

/** Nets of the top sheet start with a slash, which says nothing to a reader. */
export const plain = (net) => net.replace(/^\//, "");
export const words = (key) => key.replaceAll("_", " ");
export const count = (number, one, several = `${one}s`) => `${number} ${number === 1 ? one : several}`;

export function volts(value) {
  if (value === null || value === undefined) return "floating";
  const size = Math.abs(value);
  if (size < 0.0005) return "0.00 V"; // and never "-0.00"
  return size < 0.1 ? `${(value * 1000).toFixed(size < 0.01 ? 1 : 0)} mV` : `${value.toFixed(2)} V`;
}
export function amps(value) {
  const size = Math.abs(value);
  if (size < 1e-6) return "0 A"; // below what a bench meter shows
  const [factor, unit] = size >= 1 ? [1, "A"] : size >= 0.001 ? [1e3, "mA"] : [1e6, "µA"];
  return `${Number((value * factor).toPrecision(3))} ${unit}`;
}
export const power = (watts) => `${amps(watts).slice(0, -1)}W`;
export const isSupply = (net) => live.supplies.includes(net) || /^\/?(GND|AGND|DGND|PGND|VSS|0V)$/i.test(net);
/** "high", "low" or between, and nothing for a supply or where there is no logic. CMOS inputs change at 30 to 70 % of their supply. */
export function level(net) {
  const value = voltsOf(net);
  const supply = supplyAt(net);
  if (value === null || !Number.isFinite(supply) || isSupply(net)) return "";
  return value >= 0.7 * supply ? "high" : value <= 0.3 * supply ? "low" : "between low and high";
}

// ---- how it is ----
/** More than a note, and it is so now: `over_ns` is when it has ended. */
const matters = (finding) => finding.severity !== "info" && finding.over_ns === null;
/** Findings that count: no small notes, and no consequences of others. */
export const problems = () => live.findings.filter((finding) => matters(finding) && finding.cause === null);
export const problemsAt = (name) => live.findings.filter((finding) => matters(finding) && (finding.parts.includes(name) || finding.nets.includes(name)));

/** Nothing on the board gets a voltage. */
export const isOff = () => live.supplies.length > 0 && !live.supplies.some((net) => Math.abs(voltsOf(net) ?? 0) > 0.5);
export const isDead = (ref) => live.parts[ref]?.powered === false || live.status[ref]?.state === "no power";
let isSlow = false;
/** One line that says how the board is, with a sign for it: {sign, text}. */
export function verdict() {
  const wrong = problems().length;
  const dead = isOff();
  if (live.ratio > 0) isSlow = live.ratio < (isSlow ? 0.95 : 0.85); // no flicker between the two
  const how = live.trouble ? "Stopped" : !live.running ? "Paused" : dead ? "Has no power" : isSlow ? "Runs slower than real" : "Runs";
  return { sign: wrong || live.trouble ? "wrong" : live.running && !dead ? "good" : "still", text: `${how}, ${wrong ? count(wrong, "problem") : "nothing wrong"}` };
}

/** "USB-C cable to a computer" is a USB-C cable: what fits on a small sign. */
export function shortName(name, longest = 20) {
  const start = name.split(/,| to | with | for |\(/)[0].trim();
  return start.length <= longest ? start : `${start.slice(0, longest - 1).trim()}…`;
}
/** What a hand would call it: "SW2 RESET", by the signal it is on, or else by its value. */
export function handName(ref) {
  const part = partOf(ref);
  const signal = part?.pins.map((pin) => pin.net).find((net) => net && !isSupply(net) && !/^(Net|unconnected)-\(/.test(net));
  const says = signal ? plain(signal).split("/").pop() : /^[A-Z][a-z]+$/.test(part?.value ?? "") ? part.value : "";
  return says ? `${ref} ${says}` : ref;
}

/** What is under a probe: {ref, net, title, where, reads}. */
export function probed({ ref = null, pad = null, net = null }) {
  if (ref && !pad) return { ref, net: null, title: `${ref} ${partOf(ref)?.value ?? ""}`.trim(), where: "", reads: partOf(ref)?.model === "Unmodelled" ? "not in the library" : "" };
  const pin = pad ? partOf(ref)?.pins.find((pin) => pin.number === pad) : null;
  const own = pin ? pin.net : pad || !net ? null : netNow(net);
  const where = pad ? `${ref}.${pad}${pin && pin.name !== pin.number ? ` ${pin.name}` : ""}` : "";
  if (!own) return { ref, net: null, title: "Not connected", where, reads: "" };
  return { ref, net: hasNet(own) ? own : null, title: plain(own), where, reads: hasNet(own) ? [volts(voltsOf(own)), level(own)].filter(Boolean).join(", ") : "" };
}

// ---- a state as lines ----
const UNITS = {
  volts, amps, milliamps: (value) => amps(value / 1000), hz: hertz, ms: (value) => `${short(value)} ms`, ns: (value) => `${short(value / 1e6)} ms`,
  c: (value) => `${short(value)} °C`, pa: (value) => `${short(value)} Pa`, rpm: (value) => `${short(value)} rpm`, lux: (value) => `${short(value)} lx`, bytes: (value) => `${short(value)} bytes`, mah: (value) => `${short(value)} mAh`, mhz: (value) => `${short(value)} MHz`, mw: (value) => `${short(value)} mW`,
};
const ALONE = { volts: "voltage", amps: "current", milliamps: "current", hz: "frequency", rpm: "speed" };
/** A state as lines of name and value; long lists are left out. */
export function facts(key, value) {
  if (value === null || value === undefined || value === "") return [];
  if (Array.isArray(value)) {
    if (value.length > 16) return [];
    if (value.some((v) => v && typeof v === "object")) return value.flatMap((v, i) => facts(`${key} ${i + 1}`, v));
    return [[key, value.map(short).join("  ")]];
  }
  if (typeof value === "object") return Object.entries(value).flatMap(([k, v]) => facts(`${key} ${words(k)}`.trim(), v));
  // a unit at the end of a name belongs to the number
  const [name, unit] = typeof value === "number" ? [key.replace(/ ?[^ ]*$/, ""), key.split(" ").pop()] : [key, ""];
  if (unit in UNITS) return [[name || (ALONE[unit] ?? unit), UNITS[unit](value)]];
  const [first, ...rest] = key.split(" ");
  if (typeof value === "number" && (first === "volts" || first === "amps")) return [[`${ALONE[first]} ${rest.join(" ")}`, UNITS[first](value)]];
  return [[key, short(value)]];
}
function hertz(value) {
  const [factor, unit] = value >= 1e6 ? [1e-6, "MHz"] : value >= 1e3 ? [1e-3, "kHz"] : [1, "Hz"];
  return `${Number((value * factor).toFixed(3))} ${unit}`;
}
function short(value) {
  if (typeof value === "boolean") return value ? "yes" : "no";
  if (typeof value !== "number") return String(value);
  return Number.isInteger(value) ? (value || 0).toLocaleString("en") : String(Number(value.toPrecision(4))); // no "-0"
}

// ---- finding by name ----
/** Everything with a name, best match first: {kind, title, about, go}. `go` is a place, as `app.js` knows them. */
export function hits(text, commands, tools) {
  const wanted = text.trim().toLowerCase();
  const doors = tools.map((tool) => ({ kind: "open", title: tool.title, about: tool.about, go: { tool: tool.name } }));
  const orders = commands.map((command) => ({ kind: "command", title: command.name, about: command.about, go: { command: command.name } }));
  if (!wanted) return [...doors, ...orders];
  const all = [
    ...live.spec.parts.map((part) => ({ kind: part.external ? "plug" : "part", title: part.ref, about: part.value, go: { part: part.ref } })),
    ...live.spec.nets.map((net) => ({ kind: "net", title: plain(net), about: volts(voltsOf(net)), go: { net } })),
    ...doors,
    ...live.findings.map((finding) => ({ kind: "problem", title: finding.message, about: "", go: finding.parts[0] ? { part: finding.parts[0] } : { problems: true } })),
    ...Object.entries(live.settings).flatMap(([ref, own]) => own.map((setting) => ({ kind: "setting", title: setting.name, about: ref, go: { part: ref } }))),
    ...orders,
    ...live.spec.parts.flatMap((part) => part.pins.filter((pin) => pin.net).map((pin) => ({ kind: "pin", title: `${part.ref}.${pin.number}`, about: `${pin.name === pin.number ? "" : pin.name} ${plain(pin.net)}`.trim(), go: { part: part.ref, pad: pin.number } }))),
  ];
  const rank = ({ title, about, kind }) => {
    const name = title.toLowerCase();
    const starts = name.split(/[\s_/.()-]/).some((word) => word.startsWith(wanted));
    const at = name === wanted ? 0 : name.startsWith(wanted) ? 1 : starts ? 2 : name.includes(wanted) ? 3 : about.toLowerCase().includes(wanted) ? 4 : 9;
    return kind === "pin" && at > 0 && at < 9 ? at + 0.5 : at; // a chip has more pins than anybody wants to see first
  };
  return all.map((hit) => [rank(hit), hit]).filter(([at]) => at < 9).sort(([a], [b]) => a - b).map(([, hit]) => hit);
}

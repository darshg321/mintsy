// The board as it is now. Fed by the events of boardsim, read by everything on the page.
import { Lamps, Printed } from "/model.js";

export const live = {
  /** Name and number of the board as built; changes when it is built again. */
  board: null,
  name: "", spec: { name: null, parts: [], nets: [] }, supplies: [], lacks: {}, settings: {}, merged: {}, controls: [], plugs: [], next: [], drawing: null,
  ns: 0, running: false, ratio: 0, trouble: null,
  volts: [], parts: {}, status: {}, findings: [], ports: [], screens: {},
  lamps: {}, printed: [],
};
let lampClock = new Lamps();
let index = { nets: new Map(), parts: new Map(), pins: new Map() };

/** A board has been built: everything that stays the same until the next time. */
export function built(about) {
  Object.assign(live, about, { volts: [], parts: {}, status: {}, findings: [], ports: [], screens: {}, printed: [], lamps: {} });
  lampClock = new Lamps();
  index = { nets: new Map(live.spec.nets.map((net, i) => [net, i])), parts: new Map(live.spec.parts.map((part) => [part.ref, part])), pins: new Map() };
  for (const part of live.spec.parts) {
    for (const pin of part.pins) {
      if (!pin.net) continue;
      if (!index.pins.has(pin.net)) index.pins.set(pin.net, []);
      index.pins.get(pin.net).push({ part, pin });
    }
  }
}
/** What is new since the last time. */
export function changed({ volts = [], parts = {}, ports, ...rest }) {
  // what is empty may be left out
  if (rest.findings) rest.findings = rest.findings.map((finding) => ({ parts: [], nets: [], evidence: [], cause: null, over_ns: null, ...finding }));
  Object.assign(live, rest);
  for (const [net, value] of volts) live.volts[net] = value;
  Object.assign(live.parts, parts);
  if (ports) {
    live.ports = ports;
    ports.forEach((port, i) => {
      live.printed[i] ??= new Printed();
      if (port.text) live.printed[i].add(port.text);
    });
  }
  live.lamps = lampClock.look(live.ns, live.parts);
}

export const partOf = (ref) => index.parts.get(ref) ?? null;
export const hasNet = (net) => index.nets.has(net);
/** Every pin on a net, as {part, pin}. */
export const pinsOn = (net) => index.pins.get(net) ?? [];
export const voltsOf = (net) => live.volts[index.nets.get(net)] ?? null;
export const stateOf = (ref) => live.parts[ref]?.state ?? {};
export const isKnown = (ref) => partOf(ref)?.model !== "Unmodelled";
/** The net that the copper of a board file belongs to now: a fault can have joined it to another. */
export function netNow(name) {
  for (let turns = 0; name in live.merged && turns < 50; turns++) name = live.merged[name];
  return name ?? null;
}
/** The voltage that counts as high there: the lowest supply of the parts on it. */
export function supplyAt(net) {
  const found = pinsOn(net).flatMap(({ part }) => part.pins.filter((pin) => live.supplies.includes(pin.net)).map((pin) => voltsOf(pin.net)));
  return Math.min(...found.filter((volts) => volts > 0.5));
}

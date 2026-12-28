// What the page works out from the board's data. Nothing here touches the page, so it can be tested without a browser.

// ---- settings ----
/** Settings that say what is around a sensor. Sensors on one board share them, so each gets one control. */
const SURROUNDINGS = new Set(["temperature_c", "humidity_rh", "pressure_pa", "altitude_m", "light_lux", "light_color", "ir_uw_cm2", "heading", "field_ut", "accel_g", "gyro_dps", "voc_ppb", "nox_ppb"]);
const SUPPLIES = new Set(["Battery", "LiPo", "UsbHost"]);

/**
 * Controls by title. A control is a setting with the parts that get it: {parts, key, name, kind, min, max, step, unit}.
 * `skip` holds models that have controls of their own.
 */
export function controlGroups(spec, settings, skip = new Set()) {
  const groups = { Surroundings: [], Supplies: [], Buttons: [] };
  for (const part of spec.parts) {
    if (skip.has(part.model)) continue;
    for (const setting of settings[part.ref] ?? []) {
      const own = `${part.ref} ${part.value ?? ""}`.trim();
      if (SURROUNDINGS.has(setting.key)) {
        const known = groups.Surroundings.find((control) => control.key === setting.key);
        if (known) join(known, part.ref, setting);
        else groups.Surroundings.push({ ...setting, parts: [part.ref] });
      } else if (SUPPLIES.has(part.model)) {
        groups.Supplies.push({ ...setting, parts: [part.ref], name: setting.kind === "switch" ? `${own}: ${setting.name.toLowerCase()}` : setting.name });
      } else if (setting.key === "closed") {
        groups.Buttons.push({ ...setting, parts: [part.ref], name: own });
      } else {
        (groups[own] ??= []).push({ ...setting, parts: [part.ref] });
      }
    }
  }
  return Object.entries(groups).filter(([, controls]) => controls.length).map(([title, controls]) => ({ title, controls }));
}

/** One control for two parts: a range that both take, and the plainer name. */
function join(control, ref, setting) {
  control.parts.push(ref);
  if (setting.name.length < control.name.length) control.name = setting.name;
  if (setting.min === undefined || setting.min >= control.max || setting.max <= control.min) return;
  control.min = Math.max(control.min, setting.min);
  control.max = Math.min(control.max, setting.max);
  control.step = Math.max(control.step, setting.step);
}

/** Digits after the point that a step needs. */
export const digits = (step) => Math.max(0, Math.min(6, Math.ceil(-Math.log10(step) - 1e-9)));

const POSITIONS = 1000;
/** Sliders have 1000 positions. Over a range much wider than that the steps grow with the value, as eyes and ears hear it. */
export function sliderScale({ min, max, step }) {
  const round = (value) => Number((Math.round(value / step) * step).toFixed(digits(step)));
  const clamp = (value) => Math.max(min, Math.min(max, value));
  if (min === 0 && max / step > 5 * POSITIONS) {
    const span = Math.log1p(max / step);
    return {
      toPosition: (value) => Math.round((Math.log1p(clamp(value) / step) / span) * POSITIONS),
      fromPosition: (position) => clamp(round(Math.expm1((position / POSITIONS) * span) * step)),
    };
  }
  return {
    toPosition: (value) => Math.round(((clamp(value) - min) / (max - min)) * POSITIONS),
    fromPosition: (position) => clamp(round(min + (position / POSITIONS) * (max - min))),
  };
}

export const toHex = (color) => `#${color.map((share) => Math.round(Math.max(0, Math.min(1, share)) * 255).toString(16).padStart(2, "0")).join("")}`;
export const fromHex = (hex) => [1, 3, 5].map((at) => Number((parseInt(hex.slice(at, at + 2), 16) / 255).toFixed(3)));

// ---- LEDs ----
const COLOURS = { red: [255, 45, 35], green: [40, 220, 70], blue: [60, 110, 255], white: [255, 255, 245], yellow: [255, 215, 40], amber: [255, 170, 30], orange: [255, 140, 30] };

/** Every LED in the state of a part: a plain one is the state itself, a multicolour one lists several. */
function lampsIn(state) {
  if (!state || typeof state !== "object") return [];
  if ("lit" in state && "color" in state) return [state];
  return Object.values(state).flatMap(lampsIn);
}

/** Brightness of the LEDs. Firmware dims them by switching, so it is the share of the time they were lit. */
export class Lamps {
  constructor() {
    this.seen = new Map();
  }
  /** `{ref: [{color, share}]}` at board time `ns`, averaged since the last call. */
  look(ns, parts) {
    const found = {};
    for (const [ref, part] of Object.entries(parts)) {
      const lamps = lampsIn(part?.state);
      if (!lamps.length) continue;
      found[ref] = lamps.map((lamp, index) => {
        const key = `${ref} ${index}`;
        const total = (lamp.lit_ns ?? 0) + (lamp.lit_since === null || lamp.lit_since === undefined ? 0 : Math.max(0, ns - lamp.lit_since));
        const before = this.seen.get(key);
        this.seen.set(key, { ns, total });
        const passed = before && ns > before.ns && total >= before.total;
        const share = passed ? (total - before.total) / (ns - before.ns) : Number(lamp.lit);
        return { color: lamp.color || "red", share: Math.min(1, share) };
      });
    }
    return found;
  }
}

/** The light of several LEDs in one package: how bright, 0 to 1, and in which colour. */
export function mix(lamps) {
  const brightest = Math.max(0, ...lamps.map((lamp) => lamp.share));
  if (!brightest) return { light: 0, colour: "transparent" };
  const sum = [0, 1, 2].map((i) => lamps.reduce((total, lamp) => total + (COLOURS[lamp.color] ?? COLOURS.red)[i] * lamp.share, 0));
  const top = Math.max(...sum);
  return { light: brightest, colour: `rgb(${sum.map((value) => Math.round((value / top) * 255)).join(" ")})` };
}

// ---- serial ports ----
const KEPT = 100_000;

/** The text of a serial port, put together from pieces whose characters stand for bytes. */
export class Printed {
  constructor() {
    this.text = "";
    this.decoder = new TextDecoder();
  }
  add(piece) {
    const text = this.decoder.decode(Uint8Array.from(piece, (c) => c.charCodeAt(0)), { stream: true });
    // colours and cursor movements for a terminal, then what no font shows
    const plain = text.replace(/\x1b\[[0-9;?]*[A-Za-z]/g, "").replace(/\r/g, "").replace(/[^\n\t\x20-\x7e\u00a0-\uffff]/g, "·");
    this.text = (this.text + plain).slice(-KEPT);
  }
}

// ---- nets worth recording ----
const PASSIVE = new Set(["Resistor", "Capacitor", "Ferrite", "Diode", "Led", "DiodeArray", "Crystal", "Switch", "Connector", "TestPoint", "UsbConnector", "Battery", "LiPo"]);

/** Parts with signals, and those signals. Buses first: a bus is what more than two parts share, or what is named like one. */
export function signalChips(spec, rails) {
  const supply = new Set([...rails, "GND"]);
  const ends = new Map();
  for (const part of spec.parts) for (const pin of part.pins) if (pin.net) ends.set(pin.net, (ends.get(pin.net) ?? 0) + 1);
  const signal = (net) => net && !supply.has(net) && ends.get(net) > 1 && !/^\/?(GND|VBUS|\+.*)$/.test(net);
  const order = ["CS", "CSB", "SS", "SCLK", "SCK", "CLK", "SCL", "SDA", "SDI", "DI", "SDIN", "MOSI", "SDO", "DO", "SDOUT", "MISO"];
  const place = (pin) => (order.indexOf(pin.name) + order.length + 1) % (order.length + 1);
  return spec.parts.filter((part) => !PASSIVE.has(part.model))
    .map((part) => ({ part, nets: [...new Set([...part.pins].sort((a, b) => place(a) - place(b)).map((pin) => pin.net).filter(signal))] }))
    .filter(({ nets }) => nets.length)
    // chips with few signals are one device on a bus; the processor has them all and comes last
    .sort((a, b) => a.nets.length - b.nets.length)
    .map(({ part, nets }) => ({ ref: part.ref, label: `${part.ref} ${part.value}`, nets: nets.slice(0, 24) }));
}

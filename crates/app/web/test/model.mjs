// What the page works out, without a page: node model.mjs PATH_OF_MODEL_JS
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const code = await readFile(process.argv[2], "utf8");
const model = await import(`data:text/javascript;base64,${Buffer.from(code).toString("base64")}`);

// ---- controls ----
const number = (key, name, min, max, step, unit) => ({ key, name, kind: "number", min, max, step, unit });
const spec = {
  parts: [
    { ref: "U11", value: "SHT41", model: "SHT4x", pins: [] },
    { ref: "U17", value: "SGP40", model: "SGP4x", pins: [] },
    { ref: "TH1", value: "10K", model: "Thermistor", pins: [] },
    { ref: "BAT1", value: "Cell", model: "LiPo", pins: [] },
    { ref: "SW1", value: "Boot", model: "Switch", pins: [] },
    { ref: "SW2", value: "Reset", model: "Switch", pins: [] },
    { ref: "RV1", value: "10k", model: "Potentiometer", pins: [] },
    { ref: "RV2", value: "10k", model: "Potentiometer", pins: [] },
    { ref: "U2", value: "Gyro", model: "ICM42688P", pins: [] },
  ],
};
const pressed = { key: "closed", name: "Pressed", kind: "switch" };
const settings = {
  U11: [number("temperature_c", "Air temperature", -40, 125, 0.1, "°C"), number("humidity_rh", "Humidity", 0, 100, 0.5, "%")],
  U17: [number("temperature_c", "Air temperature", -40, 125, 0.1, "°C")],
  TH1: [number("temperature_c", "Temperature", -20, 70, 1, "°C")],
  BAT1: [{ key: "connected", name: "Connected", kind: "switch" }, number("level", "Charge", 0, 100, 1, "%")],
  SW1: [pressed], SW2: [pressed],
  RV1: [number("position", "Position", 0, 1, 0.01, "")], RV2: [number("position", "Position", 0, 1, 0.01, "")],
  U2: [number("temperature_c", "Temperature", -40, 85, 0.1, "°C")],
};
const groups = Object.fromEntries(model.controlGroups(spec, settings, new Set(["ICM42688P"])).map((group) => [group.title, group.controls]));
assert.deepEqual(Object.keys(groups), ["Surroundings", "Supplies", "Buttons", "RV1 10k", "RV2 10k"]);
const [warmth, humidity] = groups.Surroundings;
assert.deepEqual([warmth.parts, warmth.name, warmth.min, warmth.max, warmth.step], [["U11", "U17", "TH1"], "Temperature", -20, 70, 1], "one place, one temperature that all of them take");
assert.deepEqual(humidity.parts, ["U11"]);
assert.deepEqual(groups.Buttons.map((button) => button.name), ["SW1 Boot", "SW2 Reset"], "two buttons stay two buttons");
assert.equal(groups.Supplies[0].name, "BAT1 Cell: connected");
assert.deepEqual(model.controlGroups({ parts: [] }, {}), []);

// ---- sliders ----
assert.deepEqual([1, 0.5, 0.1, 0.05, 1e-5, 10].map(model.digits), [0, 1, 1, 2, 5, 0]);
for (const range of [{ min: -40, max: 125, step: 0.1 }, { min: 0, max: 100000, step: 1 }, { min: 0, max: 1, step: 0.01 }, { min: 30000, max: 110000, step: 10 }]) {
  const { toPosition, fromPosition } = model.sliderScale(range);
  assert.deepEqual([fromPosition(0), fromPosition(1000), toPosition(range.min), toPosition(range.max)], [range.min, range.max, 0, 1000]);
  let last = -Infinity;
  for (let position = 0; position <= 1000; position += 1) {
    const value = fromPosition(position);
    assert.ok(value >= last && value >= range.min && value <= range.max, `${position}: ${value} after ${last}`);
    assert.ok(Math.abs(value / range.step - Math.round(value / range.step)) < 1e-6, `${value} is no step`);
    last = value;
  }
}
const light = model.sliderScale({ min: 0, max: 100000, step: 1 });
assert.ok(light.fromPosition(500) > 200 && light.fromPosition(500) < 500, "a room is in the middle between dark and sun");
assert.deepEqual(model.fromHex(model.toHex([1, 0, 0.2])), [1, 0, 0.2]);

// ---- LEDs ----
const lamps = new model.Lamps();
const led = (state) => ({ D1: { state }, R1: { state: { ohms: 5 } }, U1: { state: null } });
assert.deepEqual(lamps.look(1000, led({ lit: true, color: "green", lit_ns: 0, lit_since: 400 })), { D1: [{ color: "green", share: 1 }] });
// went out at 1500 and on again at 1900: lit for 600 of the 1000 ns since the last look
assert.equal(lamps.look(2000, led({ lit: true, color: "green", lit_ns: 1100, lit_since: 1900 })).D1[0].share, 0.6);
assert.equal(lamps.look(3000, led({ lit: false, color: "green", lit_ns: 1200, lit_since: null })).D1[0].share, 0);
const three = { diodes: { R: { lit: true, color: "red" }, G: { lit: false, color: "green" }, B: { lit: true, color: "blue" }, clamp: { conducting: true } } };
const [red, , blue] = new model.Lamps().look(0, { D4: { state: three } }).D4;
assert.deepEqual([red.share, blue.share], [1, 1]);
assert.equal(model.mix([{ color: "red", share: 0 }]).light, 0);
assert.equal(model.mix([{ color: "red", share: 0.25 }]).light, 0.25);
assert.match(model.mix([{ color: "red", share: 1 }, { color: "blue", share: 1 }]).colour, /^rgb\(\d+ \d+ \d+\)$/);

// ---- serial text ----
const printed = new model.Printed();
const bytes = (text) => [...new TextEncoder().encode(text)].map((byte) => String.fromCharCode(byte)).join("");
const line = bytes("31.5°C\r\n");
printed.add(line.slice(0, 5)); // in the middle of the degree sign
printed.add(line.slice(5));
printed.add(bytes("\x1b[32mI (30) boot\x1b[0m\x01"));
assert.equal(printed.text, "31.5°C\nI (30) boot·");
for (let i = 0; i < 3000; i += 1) printed.add("x".repeat(100));
assert.equal(printed.text.length, 100000);

// ---- nets to record ----
const pins = (list) => list.map(([name, net], index) => ({ number: String(index + 1), name, net }));
const bus = {
  parts: [
    { ref: "U1", value: "CPU", model: "ESP32S3", pins: pins([["3V3", "+3V3"], ["GPIO8", "/SDA"], ["GPIO9", "/SCL"], ["GPIO1", "/LED"], ["GPIO2", "/ALONE"], ["GPIO3", "/IRQ"]]) },
    { ref: "U2", value: "Sensor", model: "SHT4x", pins: pins([["SDA", "/SDA"], ["SCL", "/SCL"], ["VDD", "+3V3"], ["GND", "GND"]]) },
    { ref: "R1", value: "1k", model: "Resistor", pins: pins([["1", "/LED"], ["2", "/IRQ"]]) },
  ],
};
assert.deepEqual(model.signalChips(bus, ["+3V3"]), [
  { ref: "U2", label: "U2 Sensor", nets: ["/SCL", "/SDA"] },
  { ref: "U1", label: "U1 CPU", nets: ["/SDA", "/SCL", "/LED", "/IRQ"] },
]);
console.log("the model works");

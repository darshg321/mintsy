// Controls for the settings that parts offer: a button, a slider, three numbers, a colour or a line of text each.
import { act, h } from "/dom.js";
import { live } from "/live.js";
import { digits, fromHex, sliderScale, toHex } from "/model.js";

export function makeControls(groups) {
  const refreshers = [];

  // One request at a time per control; the newest value wins.
  function sender(send) {
    let busy = false;
    let next;
    return async function push(value) {
      next = { value };
      if (busy) return;
      busy = true;
      while (next) {
        const { value: now } = next;
        next = undefined;
        await send(now);
      }
      busy = false;
    };
  }
  // Shows what the board says, except for a control in use: the user's hand wins for a second.
  function sync(node, show) {
    let used = -Infinity;
    for (const kind of ["pointerdown", "input", "keydown"]) node.addEventListener(kind, () => (used = performance.now()));
    refreshers.push(() => { if (performance.now() - used > 1000) show(); });
  }

  function slider({ label, unit, change, now, step, scale }) {
    const output = h("output", {});
    const show = (number) => (output.textContent = `${Number(number).toFixed(digits(step))} ${unit}`.trim());
    const input = h("input", { type: "range", min: 0, max: 1000, step: 1, "aria-label": label });
    input.addEventListener("input", () => {
      show(scale.fromPosition(Number(input.value)));
      change(scale.fromPosition(Number(input.value)));
    });
    sync(input, () => {
      if (typeof now() !== "number") return;
      input.value = scale.toPosition(now());
      show(now());
    });
    return h("label", { class: "slider" }, h("span", {}, label), input, output);
  }

  function check({ label, change, now }) {
    const input = h("input", { type: "checkbox" });
    input.addEventListener("change", () => change(input.checked));
    sync(input, () => {
      const value = now();
      // a phone on the antenna is described by what it sees
      if (value !== undefined) input.checked = typeof value === "object" ? value !== null : Boolean(value);
    });
    return h("label", { class: "check" }, input, label);
  }

  function vector({ label, min, max, step, unit, change, now }) {
    const inputs = ["x", "y", "z"].map((axis) => h("input", { type: "number", min, max, step, "aria-label": `${label} ${axis}` }));
    const row = h("div", {}, ...inputs);
    row.addEventListener("change", () => {
      const values = inputs.map((input) => Number(input.value));
      if (values.every(Number.isFinite)) change(values);
    });
    sync(row, () => now()?.forEach?.((value, i) => (inputs[i].value = Number(value.toFixed(digits(step))))));
    return h("div", { class: "vector", role: "group", "aria-label": label }, h("span", {}, `${label}, ${unit}`), row);
  }

  function colour({ label, change, now }) {
    const input = h("input", { type: "color" });
    input.addEventListener("input", () => change(fromHex(input.value)));
    sync(input, () => { if (Array.isArray(now())) input.value = toHex(now()); });
    return h("label", { class: "check" }, input, label);
  }

  function typed({ label, change }) {
    const input = h("input", { "aria-label": label, placeholder: label, autocomplete: "off", spellcheck: "false" });
    const form = h("form", { class: "typed" }, input, h("button", {}, "Send"));
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      change(input.value);
      input.value = "";
    });
    return form;
  }

  function control({ parts, key, name: label, kind, min, max, step, unit }) {
    const change = sender(async (value) => { for (const part of parts) await act("set", { part, key, value }); });
    const now = () => live.parts[parts[0]]?.state?.[key];
    if (kind === "switch") return check({ label, change, now });
    if (kind === "number") return slider({ label, unit, change, now, step, scale: sliderScale({ min, max, step }) });
    if (kind === "vector") return vector({ label, min, max, step, unit, change, now });
    if (kind === "color") return colour({ label, change, now });
    return typed({ label, change });
  }

  const group = ({ title, controls }) => h("div", { class: "control" }, title ? h("h3", {}, title) : null, ...controls.map(control));
  return { node: h("div", { class: "controls" }, ...groups.map(group)), update: () => refreshers.forEach((refresh) => refresh()) };
}

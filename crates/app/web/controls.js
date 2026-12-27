// Everything a pilot or a bench would do to the board: sticks, tilt, supplies, buttons.
const CENTER = 1500;

export function setupControls({ act, spec, partState, h }) {
  const list = document.getElementById("control-list");
  let shown = "";
  let refreshers = [];
  let attitude = [0, 0, 0];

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
  const setter = (part, key) => sender((value) => act({ do: "set", part, key, value }));

  // Shows what the board says, except for a control in use: the user's hand wins for a second.
  function sync(node, show) {
    let used = -Infinity;
    for (const kind of ["pointerdown", "pointermove", "input", "keydown"]) {
      node.addEventListener(kind, (event) => { if (kind !== "pointermove" || event.buttons) used = performance.now(); });
    }
    refreshers.push(() => { if (performance.now() - used > 1000) show(); });
  }

  function group(title, ...children) {
    return h("div", { class: "control" }, h("h3", {}, title), ...children);
  }

  /** A pad to drag a dot on. Values run from -1 to 1, up and right positive. */
  function stick({ label, x, y, home, change, now }) {
    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute("viewBox", "-1.15 -1.15 2.3 2.3");
    svg.innerHTML = '<path class="axis" vector-effect="non-scaling-stroke" d="M-1.15 0H1.15M0-1.15V1.15"/><circle r=".13"/>';
    svg.setAttribute("tabindex", "0");
    svg.setAttribute("role", "group");
    svg.setAttribute("aria-label", `${label}. Drag, or use the arrow keys.`);
    const dot = svg.querySelector("circle");
    const at = { x, y };
    const place = () => {
      dot.setAttribute("cx", at.x);
      dot.setAttribute("cy", -at.y);
    };
    const move = (nx, ny) => {
      at.x = Math.max(-1, Math.min(1, nx));
      at.y = Math.max(-1, Math.min(1, ny));
      place();
      change(at.x, at.y);
    };
    const follow = (event) => {
      const matrix = svg.getScreenCTM();
      move((event.clientX - matrix.e) / matrix.a, -(event.clientY - matrix.f) / matrix.d);
    };
    svg.addEventListener("pointerdown", (event) => {
      svg.setPointerCapture(event.pointerId);
      follow(event);
    });
    svg.addEventListener("pointermove", (event) => {
      if (svg.hasPointerCapture(event.pointerId)) follow(event);
    });
    const release = () => move(home.x ?? at.x, home.y ?? at.y);
    svg.addEventListener("pointerup", release);
    svg.addEventListener("pointercancel", release);
    svg.addEventListener("dblclick", () => move(home.x ?? x, home.y ?? y));
    svg.addEventListener("keydown", (event) => {
      const step = { ArrowLeft: [-0.05, 0], ArrowRight: [0.05, 0], ArrowUp: [0, 0.05], ArrowDown: [0, -0.05] }[event.key];
      if (!step) return;
      event.preventDefault();
      move(at.x + step[0], at.y + step[1]);
    });
    place();
    if (now) {
      sync(svg, () => {
        const value = now();
        if (value) [at.x, at.y] = value;
        place();
      });
    }
    return h("div", { class: "stick" }, svg, h("p", {}, label));
  }

  function slider({ label, min, max, step, value, unit, change, digits = 0, now }) {
    const output = h("output", {}, `${Number(value).toFixed(digits)} ${unit}`);
    const input = h("input", { type: "range", min, max, step, value, "aria-label": label });
    input.addEventListener("input", () => {
      output.textContent = `${Number(input.value).toFixed(digits)} ${unit}`;
      change(Number(input.value));
    });
    if (now) {
      sync(input, () => {
        if (typeof now() !== "number") return;
        input.value = now();
        output.textContent = `${now().toFixed(digits)} ${unit}`;
      });
    }
    return h("label", { class: "slider" }, h("span", {}, label), input, output);
  }

  function check({ label, checked, change, now }) {
    const input = h("input", { type: "checkbox", checked });
    input.addEventListener("change", () => change(input.checked));
    sync(input, () => { input.checked = now() ?? input.checked; });
    return h("label", { class: "check" }, input, label);
  }

  function segments({ label, options, value, change, now }) {
    const buttons = options.map(([text, option]) =>
      h("button", { type: "button", "aria-pressed": String(option === value), onclick: (event) => {
        for (const button of event.currentTarget.parentElement.children) button.setAttribute("aria-pressed", String(button === event.currentTarget));
        change(option);
      } }, text));
    const row = h("div", {}, ...buttons);
    sync(row, () => {
      const at = options.findIndex(([, option]) => option === now());
      if (at >= 0) buttons.forEach((button, i) => button.setAttribute("aria-pressed", String(i === at)));
    });
    return h("div", { class: "segments", role: "group", "aria-label": label }, h("span", {}, label), row);
  }

  // ---- the controls this board has ----
  function receiver(part) {
    // Channels in the order a Betaflight receiver expects: roll, pitch, throttle, yaw, switches.
    const channels = Array(16).fill(CENTER);
    channels[2] = 1000;
    channels.fill(1000, 4, 8);
    const send = setter(part.ref, "channels");
    const put = (index, value) => {
      channels[index] = Math.round(CENTER + value * 500);
      send([...channels]);
    };
    const known = () => partState(part.ref).channels;
    const unit = (index) => (known()[index] - CENTER) / 500;
    const linked = check({ label: "Radio link", checked: true, change: setter(part.ref, "link"), now: () => partState(part.ref).link });
    // Another page may have moved a switch: start from what the receiver sends.
    sync(list, () => { if (known()) channels.splice(0, known().length, ...known()); });
    const positions = [["low", 1000], ["mid", 1500], ["high", 2000]];
    const aux = [0, 1, 2, 3].map((i) => segments({
      label: `AUX${i + 1}`, options: positions, value: 1000,
      change: (value) => { channels[4 + i] = value; send([...channels]); },
      now: () => known()?.[4 + i],
    }));
    return [
      group("Sticks", h("div", { class: "pads" },
        stick({ label: "Yaw, throttle", x: 0, y: -1, home: { x: 0 }, now: () => known() && [unit(3), unit(2)], change: (x, y) => { channels[3] = Math.round(CENTER + x * 500); put(2, y); } }),
        stick({ label: "Roll, pitch", x: 0, y: 0, home: { x: 0, y: 0 }, now: () => known() && [unit(0), unit(1)], change: (x, y) => { channels[0] = Math.round(CENTER + x * 500); put(1, y); } }))),
      group("Switches", ...aux, linked),
    ];
  }

  function motion() {
    const steer = sender((value) => act({ do: "steer", ...value }));
    const rates = [0, 0, 0];
    const rate = (label, index) => slider({
      label, min: -720, max: 720, step: 5, value: 0, unit: "°/s",
      change: (value) => {
        rates[index] = Math.abs(value) < 15 ? 0 : value;
        steer({ rates: [...rates] });
      },
    });
    return [
      group("Tilt", h("div", { class: "pads" }, stick({
        label: "Lean, up to 60°", x: 0, y: 0, home: {},
        now: () => [attitude[0] / 60, -attitude[1] / 60].map((v) => Math.max(-1, Math.min(1, v))),
        change: (x, y) => steer({ tilt: [x * 60, -y * 60] }),
      }))),
      group("Turn", rate("Roll", 0), rate("Pitch", 1), rate("Yaw", 2)),
    ];
  }

  function supplies(parts) {
    const rows = [];
    for (const part of parts) {
      if (part.model === "Battery") {
        const volts = Number(part.params.volts ?? 7.4);
        rows.push(slider({ label: "Battery", min: 0, max: Math.max(9, Math.ceil(volts * 1.25)), step: 0.1, value: volts, unit: "V", digits: 1, change: setter(part.ref, "volts"), now: () => partState(part.ref).volts }));
      }
      if (part.model === "UsbHost") rows.push(check({ label: "USB plugged in", checked: true, change: setter(part.ref, "connected"), now: () => partState(part.ref).connected }));
      if (part.model === "Switch") {
        const boot = part.pins.some((p) => /BOOT/i.test(p.net ?? ""));
        rows.push(check({ label: boot ? `Hold BOOT (${part.ref}), then power cycle` : `Press ${part.ref} ${part.value}`, checked: false, change: setter(part.ref, "closed"), now: () => partState(part.ref).closed }));
      }
    }
    return rows.length ? [group("Supplies and buttons", ...rows)] : [];
  }

  return {
    // Rebuilt only when the board has other parts, so that a restart keeps the sticks where they are.
    refresh() {
      const parts = spec().parts;
      const key = parts.filter((p) => ["CrsfReceiver", "ICM42688P", "Battery", "UsbHost", "Switch"].includes(p.model)).map((p) => p.ref).join();
      if (key === shown) return;
      shown = key;
      refreshers = [];
      const radio = parts.find((p) => p.model === "CrsfReceiver");
      const chip = parts.some((p) => p.model === "ICM42688P");
      list.replaceChildren(...(radio ? receiver(radio) : []), ...(chip ? motion() : []), ...supplies(parts));
    },
    update(state) {
      attitude = state.attitude;
      refreshers.forEach((refresh) => refresh());
    },
  };
}

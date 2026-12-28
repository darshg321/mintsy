// The recorder: takes nets for a moment and draws their levels with decoded bytes, or their voltages.
import { call, h } from "/dom.js";
import { plain, volts } from "/glance.js";
import { netLink, page } from "/inspect.js";
import { live } from "/live.js";
const ROW = 34;
const AXIS = 22;
const LENGTHS = [[0.0001, "100 µs"], [0.001, "1 ms"], [0.005, "5 ms"], [0.02, "20 ms"], [0.1, "100 ms"], [1, "1 s"], [5, "5 s"]];
const LONGEST = 0.1; // seconds that edges are recorded for: a fast bus has millions of them
const SAMPLES = 1000;
let last = { board: null, nets: [], capture: null, volts: false }; // still there when somebody comes back

/** `chips`: parts with their signals; `wanted`: nets to add. */
export function signalsTool({ chips, wanted }) {
  if (last.board !== live.spec.name) last = { board: live.spec.name, nets: page.kept().nets ?? [], capture: null, volts: false };
  const canvas = h("canvas", { tabindex: "0", "aria-label": "Recorded signals. Arrow keys move, plus and minus zoom." });
  const names = h("div", { class: "names" });
  const chip = h("select", { "aria-label": "Take the nets of a part" }, h("option", { value: "" }, "Nets of a part"), ...chips.map((c) => h("option", { value: c.ref }, c.label)));
  const add = h("input", { list: "net-names", placeholder: "Add a net", "aria-label": "Add a net", autocomplete: "off", spellcheck: "false" });
  const kind = h("select", { "aria-label": "What to record" }, h("option", { value: "levels" }, "Levels and bytes"), h("option", { value: "volts", selected: last.volts }, "Voltages"));
  const length = h("select", { "aria-label": "For how long" }, ...LENGTHS.map(([seconds, name]) => h("option", { value: seconds, selected: seconds === 0.005 }, name)));
  const button = h("button", { class: "primary" }, "Record");
  const all = h("button", { hidden: true }, "Show all");
  const clock = h("output", {});
  const trouble = h("p", { class: "error", role: "alert", hidden: true });
  const known = () => live.spec.nets;
  let nets = [];
  let capture = null;
  let view = { from: 0, to: 1 };
  let cursor = null;

  function setNets(next) {
    nets = [...new Set(next)].filter((net) => known().includes(net));
    last = { ...last, nets, capture };
    page.remember({ nets });
    names.replaceChildren(...(nets.length ? [h("div", { class: "axis" })] : []), ...nets.map((net) =>
      h("div", {}, h("button", { class: "plain", "aria-label": `Leave out ${plain(net)}`, onclick: () => setNets(nets.filter((n) => n !== net)) }, "×"), netLink(net))));
    draw();
  }

  function fail(message) {
    trouble.textContent = message ?? "";
    trouble.hidden = !message;
  }

  /** Both kinds as rows of points: [nanoseconds, level] or [nanoseconds, volts]. */
  async function take(seconds) {
    if (last.volts) {
      const result = await call("scope", { nets, seconds, samples: SAMPLES, full: true });
      const rows = result.nets.map(({ net, lowest, highest, volts: samples }) => ({ net, lowest, highest, samples }));
      return { length: result.step_nanoseconds * result.samples, step: result.step_nanoseconds, rows };
    }
    const result = await call("capture", { nets, seconds, full: true });
    const symbol = { low: 0, high: 1, floating: 2 };
    return { length: result.nanoseconds, rows: result.nets.map((row) => ({ net: row.net, first: symbol[row.starts], edges: row.edge_list, notes: row.byte_list })) };
  }
  async function record() {
    if (!nets.length) return fail("Choose a part or a net first.");
    const seconds = Number(length.value) || 0.005;
    if (!last.volts && seconds > LONGEST) return fail(`Levels are recorded for ${LONGEST * 1000} ms at most. Voltages can take longer.`);
    fail(null);
    button.disabled = true;
    button.textContent = "Recording";
    try {
      capture = await take(seconds);
      last = { ...last, nets, capture };
      view = { from: 0, to: capture.length };
      all.hidden = false;
      const moved = ({ edges, notes, lowest, highest }) => (edges ? edges.length + notes.length > 0 : highest - lowest > 0.01);
      if (!capture.rows.some(moved)) fail("Nothing moved on these nets while recording.");
    } catch (error) {
      fail(error.message);
    }
    button.disabled = false;
    button.textContent = "Record";
    draw();
  }

  // ---- drawing ----
  function draw() {
    const width = canvas.clientWidth;
    const height = nets.length ? AXIS + nets.length * ROW : 0;
    canvas.style.height = `${height}px`;
    if (!width || !height) return;
    const ratio = window.devicePixelRatio || 1;
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(height * ratio);
    const pen = canvas.getContext("2d");
    pen.scale(ratio, ratio);
    const style = getComputedStyle(document.documentElement);
    const colour = (name) => style.getPropertyValue(name).trim();
    const colours = { ink: colour("--ink"), dim: colour("--dim"), line: colour("--line"), accent: colour("--accent"), field: colour("--field") };
    drawAxis(pen, width, height, colours);
    nets.forEach((net, index) => {
      const top = AXIS + index * ROW;
      pen.strokeStyle = colours.line;
      pen.lineWidth = 1;
      pen.beginPath();
      pen.moveTo(0, top + ROW - 0.5);
      pen.lineTo(width, top + ROW - 0.5);
      pen.stroke();
      const row = capture?.rows.find((r) => r.net === net);
      if (row) (row.samples ? drawVolts : drawRow)(pen, row, top, width, colours);
    });
    if (cursor !== null && capture) {
      pen.strokeStyle = colours.dim;
      pen.beginPath();
      pen.moveTo(cursor + 0.5, 0);
      pen.lineTo(cursor + 0.5, height);
      pen.stroke();
      clock.textContent = time(view.from + ((view.to - view.from) * cursor) / width, view.to - view.from);
    } else {
      clock.textContent = "";
    }
  }

  function drawAxis(pen, width, height, colours) {
    if (!capture) return;
    const span = view.to - view.from;
    const step = niceStep((span / width) * 110);
    pen.fillStyle = colours.dim;
    pen.strokeStyle = colours.line;
    pen.lineWidth = 1;
    pen.font = "12px system-ui, sans-serif";
    pen.textBaseline = "middle";
    for (let at = Math.ceil(view.from / step) * step; at <= view.to; at += step) {
      const x = Math.round(((at - view.from) / span) * width) + 0.5;
      pen.beginPath();
      pen.moveTo(x, AXIS - 5);
      pen.lineTo(x, height);
      pen.stroke();
      if (x < width - 50) pen.fillText(time(at, step), x + 4, AXIS / 2);
    }
  }

  function drawRow(pen, row, top, width, colours) {
    const span = view.to - view.from;
    const x = (at) => ((at - view.from) / span) * width;
    const levels = [top + ROW - 8, top + 8, top + ROW / 2];
    let index = firstAfter(row.edges, view.from);
    let level = index ? row.edges[index - 1][1] : row.first;
    // Bytes first, the waveform on top.
    pen.font = "12px ui-monospace, Menlo, Consolas, monospace";
    pen.textBaseline = "middle";
    pen.textAlign = "center";
    const wide = row.notes.some(([a, b]) => ((b - a) / span) * width > 16);
    let lastBar = -10;
    for (const [from, to, text] of row.notes) {
      if (to < view.from || from > view.to) continue;
      const [left, right] = [x(from), x(to)];
      if (!wide && left - lastBar < 1) continue;
      lastBar = left;
      pen.fillStyle = colours.accent;
      pen.globalAlpha = 0.14;
      pen.fillRect(left, top + 5, Math.max(1, right - left - 1), ROW - 10);
      pen.globalAlpha = 1;
    }
    // Several edges on one pixel become one bar, so long recordings stay fast.
    pen.strokeStyle = colours.ink;
    pen.lineWidth = 1;
    pen.globalAlpha = wide ? 0.4 : 1;
    pen.beginPath();
    pen.moveTo(0, levels[level]);
    for (; index < row.edges.length && row.edges[index][0] <= view.to; index++) {
      const at = Math.round(x(row.edges[index][0])) + 0.5;
      pen.lineTo(at, levels[level]);
      level = row.edges[index][1];
      pen.lineTo(at, levels[level]);
      const next = firstAfter(row.edges, view.from + ((at + 0.5) / width) * span, index);
      if (next > index + 1) {
        pen.moveTo(at, levels[0]);
        pen.lineTo(at, levels[1]);
        index = next - 1;
        level = row.edges[index][1];
        pen.moveTo(at, levels[level]);
      }
    }
    pen.lineTo(width, levels[level]);
    pen.stroke();
    pen.globalAlpha = 1;
    pen.fillStyle = colours.ink;
    pen.strokeStyle = colours.field;
    pen.lineWidth = 4;
    pen.lineJoin = "round";
    for (const [from, to, text] of row.notes) {
      const [left, right] = [Math.max(0, x(from)), Math.min(width, x(to))];
      if (right - left <= pen.measureText(text).width + 4) continue;
      pen.strokeText(text, (left + right) / 2, top + ROW / 2); // keeps the waveform off the digits
      pen.fillText(text, (left + right) / 2, top + ROW / 2);
    }
    pen.textAlign = "start";
  }

  /** A curve between the lowest and the highest voltage, which are written next to it. */
  function drawVolts(pen, { samples, lowest, highest }, top, width, colours) {
    if (lowest === null) return;
    const [low, high] = highest - lowest > 0.05 ? [lowest, highest] : [lowest - 0.05, highest + 0.05];
    const y = (value) => top + ROW - 6 - ((value - low) / (high - low)) * (ROW - 12);
    const x = (index) => ((index * capture.step - view.from) / (view.to - view.from)) * width;
    pen.strokeStyle = colours.accent;
    pen.lineWidth = 1.5;
    pen.beginPath();
    let drawing = false; // a floating net has no voltage: a gap
    for (let i = Math.max(0, Math.floor(view.from / capture.step) - 1); i < samples.length && x(i - 1) <= width; i++) {
      if (samples[i] === null) drawing = false;
      else {
        drawing ? pen.lineTo(x(i), y(samples[i])) : pen.moveTo(x(i), y(samples[i]));
        drawing = true;
      }
    }
    pen.stroke();
    pen.font = "11px system-ui, sans-serif";
    pen.textBaseline = "middle";
    pen.fillStyle = colours.dim;
    const at = cursor === null ? null : samples[Math.round((view.from + ((view.to - view.from) * cursor) / width) / capture.step)];
    const text = at !== null && at !== undefined ? volts(at) : highest - lowest > 0.05 ? `${volts(lowest)} to ${volts(highest)}` : volts(highest);
    pen.strokeStyle = colours.field;
    pen.lineWidth = 4;
    pen.lineJoin = "round";
    pen.textAlign = "end";
    pen.strokeText(text, width - 6, top + ROW / 2);
    pen.fillText(text, width - 6, top + ROW / 2);
    pen.textAlign = "start";
  }

  // Index of the first edge later than `at`.
  function firstAfter(edges, at, low = 0) {
    let high = edges.length;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (edges[middle][0] <= at) low = middle + 1;
      else high = middle;
    }
    return low;
  }

  function niceStep(rough) {
    const power = 10 ** Math.floor(Math.log10(Math.max(1, rough)));
    return [1, 2, 5, 10].map((m) => m * power).find((s) => s >= rough) ?? power * 10;
  }

  function time(ns, step) {
    const [unit, name] = step >= 1e5 ? [1e6, "ms"] : step >= 100 ? [1e3, "µs"] : [1, "ns"];
    const digits = Math.max(0, Math.min(3, Math.ceil(-Math.log10(step / unit) - 1e-9)));
    return `${(ns / unit).toFixed(digits)} ${name}`;
  }

  // ---- looking around ----
  function look(from, to) {
    if (!capture) return;
    const span = Math.min(capture.length, Math.max(20, to - from));
    from = Math.min(capture.length - span, Math.max(0, from));
    view = { from, to: from + span };
    draw();
  }
  function zoom(factor, x) {
    const at = view.from + ((view.to - view.from) * x) / canvas.clientWidth;
    look(at - (at - view.from) / factor, at + (view.to - at) / factor);
  }
  canvas.addEventListener("wheel", (event) => {
    if (!capture) return;
    event.preventDefault();
    if (Math.abs(event.deltaX) > Math.abs(event.deltaY)) {
      const step = ((view.to - view.from) * event.deltaX) / canvas.clientWidth;
      look(view.from + step, view.to + step);
    } else {
      zoom(Math.exp(-event.deltaY * (event.ctrlKey ? 0.01 : 0.002)), event.offsetX);
    }
  }, { passive: false });
  const fingers = new Map();
  canvas.addEventListener("pointerdown", (event) => {
    fingers.set(event.pointerId, event.offsetX);
    canvas.setPointerCapture(event.pointerId);
  });
  canvas.addEventListener("pointermove", (event) => {
    cursor = event.offsetX;
    const last = fingers.get(event.pointerId);
    if (last !== undefined && capture) {
      const other = [...fingers].find(([id]) => id !== event.pointerId)?.[1];
      if (other !== undefined) {
        zoom(Math.max(4, Math.abs(event.offsetX - other)) / Math.max(4, Math.abs(last - other)), other);
      } else {
        const step = ((last - event.offsetX) / canvas.clientWidth) * (view.to - view.from);
        look(view.from + step, view.to + step);
      }
      fingers.set(event.pointerId, event.offsetX);
    }
    draw();
  });
  for (const kind of ["pointerup", "pointercancel"]) canvas.addEventListener(kind, (event) => fingers.delete(event.pointerId));
  canvas.addEventListener("pointerleave", () => { cursor = null; draw(); });
  canvas.addEventListener("keydown", (event) => {
    const span = view.to - view.from;
    const middle = canvas.clientWidth / 2;
    const moves = {
      ArrowLeft: () => look(view.from - span / 5, view.to - span / 5),
      ArrowRight: () => look(view.from + span / 5, view.to + span / 5),
      "+": () => zoom(1.5, middle),
      "=": () => zoom(1.5, middle),
      "-": () => zoom(1 / 1.5, middle),
    };
    if (moves[event.key]) {
      event.preventDefault();
      moves[event.key]();
    }
  });

  button.addEventListener("click", record);
  all.addEventListener("click", () => look(0, capture?.length ?? 1));
  kind.addEventListener("change", () => {
    last.volts = kind.value === "volts";
    capture = null;
    all.hidden = true;
    draw();
  });
  add.addEventListener("change", () => {
    const net = known().find((name) => name === add.value || plain(name) === add.value);
    if (net) setNets([...nets, net]);
    else if (add.value) fail(`There is no net ${add.value}.`);
    add.value = "";
  });
  chip.addEventListener("change", () => setNets(chips.find((c) => c.ref === chip.value)?.nets ?? nets));
  const place = h("div", { class: "signals" }, names, canvas);
  const watcher = new ResizeObserver(draw);
  watcher.observe(place);
  const theme = matchMedia("(prefers-color-scheme: dark)");
  theme.addEventListener("change", draw);

  capture = last.capture;
  if (capture) {
    view = { from: 0, to: capture.length };
    all.hidden = false;
  }
  setNets(wanted.length ? [...last.nets, ...wanted] : last.nets.length ? last.nets : (chips.find((c) => c.nets.length > 1) ?? chips[0])?.nets.slice(0, 8) ?? []);
  const list = h("datalist", { id: "net-names" }, ...known().map((net) => h("option", { value: plain(net) })));
  return {
    nodes: [h("div", { class: "line" }, button, kind, length, add, chip, all, clock), trouble, place, list],
    close() {
      watcher.disconnect();
      theme.removeEventListener("change", draw);
    },
  };
}

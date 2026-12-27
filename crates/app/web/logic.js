// The logic view: records nets for a moment and draws edges and decoded bytes.
const ROW = 34;
const AXIS = 22;

export function setupLogic({ netNames, chips, selectNet }) {
  const $ = (id) => document.getElementById(id);
  const canvas = $("logic-canvas");
  let nets = [];
  let capture = null;
  let view = { from: 0, to: 1 };
  let cursor = null;

  function setNets(next) {
    nets = [...new Set(next)];
    $("logic-names").replaceChildren(...nets.map(nameRow));
    if (nets.length) $("logic-names").prepend(Object.assign(document.createElement("div"), { className: "axis" }));
    draw();
  }

  function nameRow(net) {
    const row = document.createElement("div");
    const drop = Object.assign(document.createElement("button"), { className: "drop", textContent: "×", title: `Remove ${net}` });
    drop.setAttribute("aria-label", `Remove ${net}`);
    drop.addEventListener("click", () => setNets(nets.filter((n) => n !== net)));
    const name = Object.assign(document.createElement("button"), { className: "link", textContent: net.replace(/^\//, ""), title: net });
    name.addEventListener("click", () => selectNet(net));
    row.append(drop, name);
    return row;
  }

  function fail(message) {
    $("logic-error").textContent = message ?? "";
    $("logic-error").hidden = !message;
  }

  async function record() {
    if (!nets.length) return fail("Choose a part or a net first.");
    fail(null);
    const button = $("logic-record");
    button.disabled = true;
    button.textContent = "Recording";
    try {
      const query = new URLSearchParams([["ms", $("logic-length").value], ...nets.map((n) => ["net", n])]);
      const response = await fetch(`/capture.json?${query}`);
      if (!response.ok) throw new Error(await response.text());
      capture = await response.json();
      view = { from: 0, to: capture.length };
      $("logic-fit").hidden = false;
      if (capture.rows.every((r) => !r.edges.length && !r.notes.length)) fail("Nothing moved on these nets while recording.");
    } catch (error) {
      fail(error.message);
    } finally {
      button.disabled = false;
      button.textContent = "Record";
      draw();
    }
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
      if (row) drawRow(pen, row, top, width, colours);
    });
    if (cursor !== null && capture) {
      pen.strokeStyle = colours.dim;
      pen.beginPath();
      pen.moveTo(cursor + 0.5, 0);
      pen.lineTo(cursor + 0.5, height);
      pen.stroke();
      $("logic-time").textContent = time(view.from + ((view.to - view.from) * cursor) / width, view.to - view.from);
    } else {
      $("logic-time").textContent = "";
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

  $("logic-record").addEventListener("click", record);
  $("logic-fit").addEventListener("click", () => look(0, capture?.length ?? 1));
  $("logic-net").addEventListener("change", (event) => {
    if (netNames().includes(event.target.value)) {
      setNets([...nets, event.target.value]);
      event.target.value = "";
    }
  });
  $("logic-chip").addEventListener("change", (event) => {
    const chip = chips().find((c) => c.ref === event.target.value);
    if (chip) setNets(chip.nets);
  });
  new ResizeObserver(draw).observe(canvas.parentElement);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", draw);

  return {
    // The netlist changed: keep the nets that still exist.
    refresh() {
      const select = $("logic-chip");
      const options = chips().map((c) => new Option(c.label, c.ref));
      select.replaceChildren(new Option("Nets of a part", ""), ...options);
      setNets(nets.filter((n) => netNames().includes(n)));
      if (!nets.length && chips().length) {
        select.value = chips()[0].ref;
        setNets(chips()[0].nets);
      }
    },
  };
}

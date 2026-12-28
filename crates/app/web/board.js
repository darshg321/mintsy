// The board drawing: pads by voltage, lit LEDs, chips without power, and the current selection.
const SVG = "http://www.w3.org/2000/svg";
const MARGIN = 0.8;
const CLOSEST = 4; // smallest visible width in millimetres
const LABEL_FROM = 2.4; // parts at least this long are labelled at every zoom level

export function element(kind, attributes = {}, parent = null) {
  const node = document.createElementNS(SVG, kind);
  for (const [key, value] of Object.entries(attributes)) node.setAttribute(key, value);
  parent?.append(node);
  return node;
}

export function bucket(volts) {
  if (volts === null || volts === undefined) return "v-float";
  if (volts <= 0.8) return "v-low";
  if (volts < 2) return "v-mid";
  return volts <= 3.6 ? "v-high" : "v-rail";
}

export class BoardView {
  constructor(svg, pick) {
    this.svg = svg;
    this.pick = pick;
    this.pads = []; // {node, ref, number, net, shown}
    this.parts = new Map(); // ref -> {group, footprint, light}
    this.back = false;
    this.listen();
  }

  load(geometry) {
    this.geometry = geometry;
    this.svg.replaceChildren();
    const defs = element("defs", {}, this.svg);
    const hatch = element("pattern", { id: "hatch", width: 0.5, height: 0.5, patternUnits: "userSpaceOnUse", patternTransform: "rotate(45)" }, defs);
    element("rect", { width: 0.5, height: 0.5, fill: "transparent" }, hatch);
    element("path", { d: "M0 0V.5", stroke: "var(--bad)", "stroke-width": 0.16, "stroke-opacity": 0.75 }, hatch);

    this.root = element("g", {}, this.svg);
    element("path", { class: "outline", d: geometry.outline }, this.root);
    const layer = (name) => (this[name] = element("g", { class: name }, this.root));
    ["copper", "links", "silk", "footprints", "holes", "lights", "rings", "labels"].forEach(layer);
    for (const footprint of geometry.footprints) this.addFootprint(footprint);
    this.fit();
    this.showSide(false);
  }

  addFootprint(footprint) {
    const group = element("g", {}, this.footprints);
    const body = element("path", { class: "body", d: footprint.body, "data-part": footprint.ref }, group);
    element("title", {}, body).textContent = `${footprint.ref} ${footprint.value}`;
    for (const pad of footprint.pads) {
      const node = element("path", { class: "pad v-float", d: pad.d, "data-part": footprint.ref, "data-pad": pad.number }, group);
      const title = element("title", {}, node);
      let hole = null;
      if (pad.drill) hole = element("circle", { class: "hole", cx: pad.x, cy: pad.y, r: pad.drill / 2 }, this.holes);
      this.pads.push({ node, title, hole, ref: footprint.ref, pad, net: null, shown: "v-float" });
    }
    const size = Math.max(0.28, Math.min(1.1, footprint.size[1] * 0.42, (footprint.size[0] * 1.3) / footprint.ref.length));
    const label = element("text", { "font-size": size, "stroke-width": size * 0.22 }, this.labels);
    label.textContent = footprint.ref;
    this.parts.set(footprint.ref, { group, body, footprint, label, light: null });
  }

  // Copper and silkscreen drawings arrive later, KiCad needs a moment for them.
  addArt(name, markup) {
    const [side, kind] = name.split("-");
    const target = kind === "copper" ? this.copper : this.silk;
    const group = element("g", { "data-side": side }, target);
    group.innerHTML = markup;
    group.style.display = (side === "back") === this.back ? "" : "none";
  }

  // The netlist decides what a pad is connected to; faults change it.
  setSpec(spec) {
    const index = new Map(spec.nets.map((name, i) => [name, i]));
    const pins = new Map();
    for (const part of spec.parts) {
      for (const pin of part.pins) pins.set(`${part.ref}.${pin.number}`, pin);
    }
    for (const entry of this.pads) {
      const pin = pins.get(`${entry.ref}.${entry.pad.number}`);
      entry.net = pin?.net === undefined || pin?.net === null ? null : index.get(pin.net) ?? null;
      const name = pin?.name && pin.name !== entry.pad.number ? ` ${pin.name}` : "";
      entry.title.textContent = `${entry.ref}.${entry.pad.number}${name}  ${pin?.net ?? "not connected"}`;
    }
    this.lights.replaceChildren();
    for (const part of spec.parts) {
      const shown = this.parts.get(part.ref);
      if (!shown) continue;
      shown.light = null;
      if (part.model === "Led" || part.model === "DiodeArray") {
        const { x, y } = shown.footprint;
        shown.light = element("g", { class: "light", opacity: 0, fill: "transparent" }, this.lights);
        element("circle", { cx: x, cy: y, r: 0.8, "fill-opacity": 0.35 }, shown.light);
        element("circle", { cx: x, cy: y, r: 0.33 }, shown.light);
      }
    }
  }

  /** `glow(ref)` is how bright and in which colour a part shines. */
  update(volts, parts, glow) {
    for (const entry of this.pads) {
      const next = bucket(entry.net === null ? null : volts[entry.net]);
      if (next !== entry.shown) {
        entry.node.classList.replace(entry.shown, next);
        entry.shown = next;
      }
    }
    for (const [ref, shown] of this.parts) {
      shown.group.classList.toggle("dead", parts[ref]?.powered === false);
      if (!shown.light) continue;
      const { light, colour } = glow(ref);
      shown.light.setAttribute("opacity", light);
      shown.light.setAttribute("fill", colour);
    }
  }

  // refs: parts, nets: names, pads: "U2.13"
  highlight({ parts = [], nets = [], pads = [] }) {
    if (!this.geometry) return;
    this.drawCopper(nets);
    this.rings.replaceChildren();
    for (const entry of this.pads) {
      const live = entry.net !== null && nets.includes(this.netNames[entry.net]);
      if (live || pads.includes(`${entry.ref}.${entry.pad.number}`)) this.ringPad(entry);
    }
    for (const ref of parts) {
      const body = this.parts.get(ref)?.footprint.body;
      if (body) element("path", { class: "ring", d: body }, this.rings);
    }
  }

  // Turns the board over when none of these parts is on the side in view.
  reveal(refs) {
    const sides = refs.map((ref) => this.parts.get(ref)?.footprint.back).filter((back) => back !== undefined);
    if (sides.length && !sides.includes(this.back)) this.showSide(!this.back);
  }

  ringPad(entry) {
    if (entry.node.style.display !== "none") element("path", { class: "ring", d: entry.pad.d, "stroke-width": 0.1 }, this.rings);
  }

  // The routed copper is only fetched when somebody looks at a net.
  async drawCopper(nets) {
    const wanted = (this.wanted = {});
    this.links.replaceChildren();
    for (const net of nets) {
      const response = await fetch(`/copper.json?${new URLSearchParams({ net })}`).catch(() => null);
      const pieces = response?.ok ? await response.json() : [];
      if (this.wanted !== wanted) return; // something else was selected meanwhile
      for (const piece of pieces) {
        const near = this.back ? piece.back : piece.front;
        element("path", { class: `wire${piece.filled ? " area" : ""}${near ? "" : " far"}`, d: piece.d, "stroke-width": piece.width }, this.links);
      }
    }
  }

  showSide(back) {
    this.back = back;
    this.onSide?.(back);
    const { width } = this.geometry;
    this.root.setAttribute("transform", back ? `translate(${width} 0) scale(-1 1)` : "");
    for (const art of this.root.querySelectorAll("[data-side]")) {
      art.style.display = (art.dataset.side === "back") === back ? "" : "none";
    }
    for (const entry of this.pads) {
      const visible = back ? entry.pad.back : entry.pad.front;
      entry.node.style.display = visible ? "" : "none";
    }
    for (const { body, footprint, label } of this.parts.values()) {
      const visible = footprint.back === back;
      body.style.display = visible ? "" : "none";
      label.style.display = visible ? "" : "none";
      label.classList.toggle("small", footprint.size[0] < LABEL_FROM);
      // Written the right way round on the mirrored side too.
      label.setAttribute("transform", `translate(${footprint.x} ${footprint.y})${back ? " scale(-1 1)" : ""}`);
    }
    this.lights.style.display = back ? "none" : "";
  }

  // ---- looking around ----
  fit() {
    const { width, height } = this.geometry;
    this.home = { x: -MARGIN, y: -MARGIN, w: width + 2 * MARGIN, h: height + 2 * MARGIN };
    this.look({ ...this.home });
  }

  look(view) {
    const { home } = this;
    view.w = Math.min(home.w, Math.max(CLOSEST, view.w));
    view.h = (view.w * home.h) / home.w;
    view.x = Math.min(home.x + home.w - view.w, Math.max(home.x, view.x));
    view.y = Math.min(home.y + home.h - view.h, Math.max(home.y, view.y));
    this.view = view;
    this.svg.setAttribute("viewBox", `${view.x} ${view.y} ${view.w} ${view.h}`);
    const zoom = home.w / view.w;
    this.svg.classList.toggle("close", zoom > 2.2);
    // One finger scrolls the page until the board is zoomed in.
    this.svg.classList.toggle("zoomed", zoom > 1.05);
  }

  point(event) {
    const matrix = this.svg.getScreenCTM();
    return { x: (event.clientX - matrix.e) / matrix.a, y: (event.clientY - matrix.f) / matrix.d };
  }

  zoom(factor, at) {
    const w = Math.min(this.home.w, Math.max(CLOSEST, this.view.w / factor));
    const share = w / this.view.w;
    this.look({ x: at.x - (at.x - this.view.x) * share, y: at.y - (at.y - this.view.y) * share, w });
  }

  listen() {
    const { svg } = this;
    const fingers = new Map();
    let moved = 0;
    svg.addEventListener("wheel", (event) => {
      event.preventDefault();
      this.zoom(Math.exp(-event.deltaY * (event.ctrlKey ? 0.01 : 0.0018)), this.point(event));
    }, { passive: false });
    svg.addEventListener("pointerdown", (event) => {
      if (fingers.size === 0) moved = 0;
      fingers.set(event.pointerId, event);
    });
    svg.addEventListener("pointermove", (event) => {
      const last = fingers.get(event.pointerId);
      if (!last) return;
      const others = [...fingers.values()].filter((f) => f.pointerId !== event.pointerId);
      if (others.length === 1) {
        const other = others[0];
        const gap = (e) => Math.hypot(e.clientX - other.clientX, e.clientY - other.clientY);
        this.zoom(gap(event) / Math.max(1, gap(last)), this.point(other));
      } else if (this.svg.classList.contains("zoomed")) {
        const step = this.svg.getScreenCTM().a;
        this.look({ ...this.view, x: this.view.x - (event.clientX - last.clientX) / step, y: this.view.y - (event.clientY - last.clientY) / step });
      }
      moved += Math.hypot(event.clientX - last.clientX, event.clientY - last.clientY);
      if (moved > 5 && !svg.hasPointerCapture(event.pointerId)) {
        svg.setPointerCapture(event.pointerId);
        svg.classList.add("drag");
      }
      fingers.set(event.pointerId, event);
    });
    const lift = (event) => {
      fingers.delete(event.pointerId);
      if (!fingers.size) svg.classList.remove("drag");
    };
    svg.addEventListener("pointerup", lift);
    svg.addEventListener("pointercancel", lift);
    svg.addEventListener("click", (event) => {
      if (moved > 5) return;
      const { part, pad } = event.target.dataset ?? {};
      this.pick(part ?? null, pad ?? null);
    });
  }
}

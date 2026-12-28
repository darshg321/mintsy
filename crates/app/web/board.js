// The picture of the board: its parts, pads and copper, what is marked on them, and looking around in it.
import { s } from "/dom.js";
import { isDead, isOff } from "/glance.js";
import { hasNet, live, netNow, partOf } from "/live.js";
import { arrange, extent } from "/plan.js";

const CLOSEST = 0.004; // millimetres per pixel: a pad of 0.2 mm fills the hand
const LETTER = 6.4; // width of a letter on the board, in pixels

export class Board {
  /** `pick` and `point` get what is under a click or the mouse: {ref, pad, net}. */
  constructor(svg, { pick, point }) {
    Object.assign(this, { svg, pick, point, back: false, view: null, home: null, signs: [], place: () => {} });
    this.listen();
  }

  load(drawing) {
    this.drawing = drawing;
    this.box = extent(drawing);
    this.parts = new Map(); // ref -> {part, body, pads: [nodes], label, badge}
    this.nets = new Map(); // net -> nodes of its copper and pads
    this.fixed = []; // {node, x, y}: keeps its size on the screen
    this.sized = []; // called with the millimetres per pixel
    this.lights = new Map();
    this.root = s("g", {});
    this.over = s("g", { class: "over" });
    this.svg.replaceChildren(
      s("defs", {}, s("pattern", { id: "hatch", width: 0.7, height: 0.7, patternUnits: "userSpaceOnUse", patternTransform: "rotate(45)" }, s("path", { class: "hatch", d: "M0 0V.7" }))),
      this.root, this.over);
    this.far = s("g", { class: "far" });
    this.front = this.side(drawing.front ?? {}, false);
    this.rear = this.side(drawing.back ?? {}, true);
    this.glow = s("g", { class: "glow" });
    this.root.append(s("path", { class: "outline", d: drawing.outline, "fill-rule": "evenodd" }), this.front, this.rear, this.far, s("path", { class: "holes", d: drawing.holes ?? "" }), this.glow);
    this.labels = this.layer("labels");
    this.hands = this.layer("hands");
    this.badges = this.layer("badges");
    for (const { part } of this.parts.values()) this.label(part);
    this.own = { fixed: this.fixed.length, sized: this.sized.length };
    this.signs = [];
    this.turn(false);
  }
  /** Forgets everything but the drawing: the board has been built again. */
  reset() {
    this.fixed.length = this.own.fixed;
    this.sized.length = this.own.sized;
    this.lights.clear();
    for (const layer of [this.glow, this.hands, this.badges]) layer.replaceChildren();
    for (const own of this.parts.values()) {
      own.body?.classList.remove("wrong", "dead");
      Object.assign(own, { badge: null, wrong: false, dead: false });
    }
    Object.assign(this, { signs: [], place: () => {}, chosen: [] });
  }
  layer(name) {
    const node = s("g", { class: name });
    this.over.append(node);
    return node;
  }

  /** One side of the board as it is drawn, from the bottom up. */
  side(side, back) {
    const copper = s("g", { class: "copper" });
    for (const { net, zones, tracks = [] } of side.copper ?? []) copper.append(...this.copper(net, zones, tracks));
    const parts = s("g", { class: "parts" });
    for (const part of this.drawing.parts) {
      const pads = part.pads.filter((pad) => (back ? pad.back : pad.front));
      if (part.back !== back && !pads.length) continue;
      const own = this.parts.get(part.ref) ?? { part, body: null, pads: [] };
      this.parts.set(part.ref, own);
      if (part.back === back) {
        own.body = s("path", { class: "body", d: part.body, "data-part": part.ref });
        parts.append(own.body);
      }
      for (const pad of pads) {
        const node = s("path", { class: "pad", d: pad.d, "data-part": part.ref, "data-pad": pad.number });
        own.pads.push({ node, number: pad.number, net: pad.net });
        parts.append(node);
      }
    }
    const silk = s("g", { class: "silk" }, s("path", { class: "area", d: side.silk_areas ?? "" }),
      ...(side.silk ?? []).map(([width, d]) => s("path", { d, "stroke-width": width })),
      ...this.drawing.parts.flatMap((part) => part.marks ?? []).filter((mark) => mark.back === back).map(({ width, d }) => s("path", { d, "stroke-width": width })));
    return s("g", {}, copper, parts, silk);
  }
  copper(net, zones, tracks) {
    const own = { "data-net": net ?? "" };
    return [zones ? s("path", { class: "zone", d: zones, ...own }) : null, ...tracks.map(([width, d]) => s("path", { class: "track", d, "stroke-width": width, ...own }))].filter(Boolean);
  }

  label(part) {
    const [left, top, right, bottom] = part.bounds;
    const node = s("text", { class: "label" }, part.ref);
    this.labels.append(node);
    this.stay(node, (left + right) / 2, (top + bottom) / 2);
    this.sized.push((mm) => node.classList.toggle("fits", part.back === this.back && (right - left) / mm > part.ref.length * LETTER + 4 && (bottom - top) / mm > 13));
  }
  /** Keeps a node of the upper layer at a place of the board, in the same size on the screen. */
  stay(node, x, y) {
    this.fixed.push({ node, x, y });
    if (this.view) this.settle({ node, x, y });
  }
  settle({ node, x, y }) {
    node.setAttribute("transform", `translate(${this.seen(x).toFixed(3)} ${y.toFixed(3)}) scale(${this.view.mm.toFixed(5)})`);
  }
  /** From left to right as seen: the other side of the board is mirrored. */
  seen(x) {
    return this.back ? this.drawing.width - x : x;
  }
  middle(ref) {
    const bounds = this.parts.get(ref)?.part.bounds;
    return bounds ? { x: (bounds[0] + bounds[2]) / 2, y: (bounds[1] + bounds[3]) / 2, w: bounds[2] - bounds[0], h: bounds[3] - bounds[1] } : null;
  }

  /** The netlist has changed: which pads are on which net, and which parts are simulated. */
  connect(unknown) {
    this.nets.clear();
    const join = (net, node) => (this.nets.get(net) ?? this.nets.set(net, []).get(net)).push(node);
    for (const [ref, { body, pads }] of this.parts) {
      const pins = new Map(partOf(ref)?.pins.map((pin) => [pin.number, pin.net]));
      body?.classList.toggle("unknown", unknown.has(ref));
      body?.classList.toggle("gone", !unknown.has(ref) && !partOf(ref)); // not fitted, or only a hole
      for (const { node, number } of pads) if (pins.get(number)) join(pins.get(number), node);
    }
    for (const node of [...this.front.querySelectorAll("[data-net]"), ...this.rear.querySelectorAll("[data-net]")]) {
      const net = netNow(node.dataset.net);
      if (hasNet(net)) join(net, node);
    }
  }

  /** What changes while the board runs: supplies, LEDs, problems. */
  update(wrong, lampOf) {
    const off = isOff();
    for (const [ref, own] of this.parts) {
      const dead = off || isDead(ref);
      if (own.dead !== dead) own.body?.classList.toggle("dead", (own.dead = dead));
      if (own.wrong !== wrong.has(ref)) this.warn(ref, own, wrong.has(ref));
      if (live.lamps[ref]) this.shine(ref, lampOf(ref));
    }
  }
  warn(ref, own, on) {
    own.wrong = on;
    own.body?.classList.toggle("wrong", on);
    if (!on || own.badge) {
      own.badge?.classList.toggle("off", !on);
      return;
    }
    own.badge = s("g", { class: "badge", "data-part": ref }, s("circle", { r: 7, "data-part": ref }), s("text", { "data-part": ref }, "!"));
    this.badges.append(own.badge);
    const [left, top, right] = own.part.bounds;
    this.stay(own.badge, this.back ? left : right, top);
    this.sized.push(() => own.badge.classList.toggle("other", own.part.back !== this.back));
    own.badge.classList.toggle("other", own.part.back !== this.back);
  }
  shine(ref, { light, colour }) {
    let lamp = this.lights.get(ref);
    if (!lamp) {
      const { x, y, w, h } = this.middle(ref);
      const circles = [[2.6, 0.16], [1.5, 0.34], [0.8, 1]].map(([size, opacity]) => ({ size, node: s("circle", { cx: x, cy: y, "fill-opacity": opacity }) }));
      lamp = { node: s("g", { class: "lamp" }, ...circles.map(({ node }) => node)), back: this.parts.get(ref).part.back };
      lamp.resize = (mm) => {
        const r = Math.max(4 * mm, Math.min(w, h) * 0.32);
        circles.forEach(({ size, node }) => node.setAttribute("r", (size * r).toFixed(3)));
        lamp.node.classList.toggle("other", lamp.back !== this.back);
      };
      this.sized.push(lamp.resize);
      lamp.resize(this.view.mm);
      this.glow.append(lamp.node);
      this.lights.set(ref, lamp);
    }
    // the eye sees a tenth of the light as a third of the brightness
    const seen = Math.sqrt(light).toFixed(2);
    if (lamp.seen === seen && lamp.colour === colour) return;
    Object.assign(lamp, { seen, colour });
    lamp.node.setAttribute("opacity", seen);
    lamp.node.setAttribute("fill", colour);
  }

  /** Marks parts, nets and pads ("U2.13"). Copper on the other side shines through. */
  select({ parts = [], nets = [], pads = [] }) {
    for (const node of this.chosen ?? []) node.classList.remove("on");
    this.chosen = [
      ...parts.map((ref) => this.parts.get(ref)?.body),
      ...nets.flatMap((net) => this.nets.get(net) ?? []),
      ...pads.flatMap((name) => { const [ref, number] = [name.slice(0, name.indexOf(".")), name.slice(name.indexOf(".") + 1)]; return (this.parts.get(ref)?.pads ?? []).filter((pad) => pad.number === number).map((pad) => pad.node); }),
    ].filter(Boolean);
    for (const node of this.chosen) node.classList.add("on");
    this.svg.classList.toggle("picked", nets.length > 0);
    const other = (this.back ? this.drawing.front : this.drawing.back)?.copper ?? [];
    this.far.replaceChildren(...(nets.length ? other.filter(({ net }) => net && nets.includes(netNow(net))).flatMap(({ net, tracks = [] }) => this.copper(net, "", tracks)) : []));
    this.selection = { parts, nets, pads };
  }

  /** Shows the front or the back. */
  turn(back) {
    this.back = back;
    this.svg.classList.toggle("turned", back);
    this.root.setAttribute("transform", back ? `translate(${this.drawing.width} 0) scale(-1 1)` : "");
    this.front.classList.toggle("other", back);
    this.rear.classList.toggle("other", !back);
    if (this.selection) this.select(this.selection);
    this.fit();
    this.onTurn?.(back);
  }
  /** Turns the board over if this part is on the other side. */
  reveal(ref) {
    const part = this.parts.get(ref)?.part;
    if (part && part.back !== this.back) this.turn(!this.back);
  }

  // ---- looking around ----
  /** Room in pixels. */
  get room() {
    const { width, height } = this.svg.getBoundingClientRect();
    return { width: width || 800, height: height || 600 };
  }
  fit() {
    const { width, height } = this.room;
    // in a low window the board is worth more than the signs around it
    const tight = height < 320;
    this.svg.classList.toggle("tight", tight);
    const signs = tight ? [] : this.signs.map((sign) => ({ ...sign, x: this.seen(sign.x) }));
    const box = { ...this.box, left: Math.min(this.seen(this.box.left), this.seen(this.box.right)), right: Math.max(this.seen(this.box.left), this.seen(this.box.right)) };
    const { signs: places, ...home } = arrange(box, signs, width, height);
    this.home = home;
    this.settled = null; // there can be new things, or the other side
    this.look({ ...home });
    if (!tight) this.place(places);
  }
  look(view) {
    const { width, height } = this.room;
    const mm = Math.min(this.home.mm, Math.max(CLOSEST, view.mm));
    // the middle of the window stays on the board
    const within = (at, size, whole) => (mm >= this.home.mm ? null : Math.max(-size / 2, Math.min(whole - size / 2, at)));
    this.view = { mm, x: within(view.x, width * mm, this.drawing.width) ?? this.home.x, y: within(view.y, height * mm, this.drawing.height) ?? this.home.y };
    this.svg.setAttribute("viewBox", `${this.view.x.toFixed(3)} ${this.view.y.toFixed(3)} ${(width * mm).toFixed(3)} ${(height * mm).toFixed(3)}`);
    if (this.settled !== mm) {
      // moving sideways changes none of this
      this.fixed.forEach((item) => this.settle(item));
      this.sized.forEach((resize) => resize(mm));
      this.settled = mm;
    }
    this.onLook?.(mm < this.home.mm * 0.98);
  }
  zoom(factor, at) {
    const mm = Math.min(this.home.mm, Math.max(CLOSEST, this.view.mm / factor));
    const share = mm / this.view.mm;
    this.look({ mm, x: at.x - (at.x - this.view.x) * share, y: at.y - (at.y - this.view.y) * share });
  }
  /** Moves the view by pixels. */
  move(x, y) {
    this.look({ ...this.view, x: this.view.x + x * this.view.mm, y: this.view.y + y * this.view.mm });
  }
  at(event) {
    const { left, top } = this.svg.getBoundingClientRect();
    return { x: this.view.x + (event.clientX - left) * this.view.mm, y: this.view.y + (event.clientY - top) * this.view.mm };
  }

  listen() {
    const { svg } = this;
    const fingers = new Map();
    let moved = 0;
    const under = (event) => {
      const { part = null, pad = null, net = null } = event.target.dataset ?? {};
      return part || net ? { ref: part, pad, net } : null;
    };
    svg.addEventListener("wheel", (event) => {
      event.preventDefault();
      this.zoom(Math.exp(-event.deltaY * (event.ctrlKey ? 0.01 : 0.0018)), this.at(event));
    }, { passive: false });
    svg.addEventListener("pointerdown", (event) => {
      if (fingers.size === 0) moved = 0;
      fingers.set(event.pointerId, event);
      this.point(null);
    });
    svg.addEventListener("pointermove", (event) => {
      const last = fingers.get(event.pointerId);
      if (!last) {
        if (event.pointerType !== "touch") this.point(under(event), event);
        return;
      }
      const other = [...fingers.values()].find((finger) => finger.pointerId !== event.pointerId);
      const [x, y] = [event.clientX - last.clientX, event.clientY - last.clientY];
      if (other) {
        const gap = (e) => Math.hypot(e.clientX - other.clientX, e.clientY - other.clientY);
        this.zoom(gap(event) / Math.max(1, gap(last)), this.at(other));
      } else {
        this.move(-x, -y);
      }
      moved += Math.hypot(x, y);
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
    svg.addEventListener("pointerleave", (event) => {
      lift(event);
      this.point(null);
    });
    svg.addEventListener("click", (event) => { if (moved <= 5) this.pick(under(event)); });
    svg.addEventListener("keydown", (event) => {
      if (event.target !== svg) return;
      const { width, height } = this.room;
      const step = { ArrowLeft: [-40, 0], ArrowRight: [40, 0], ArrowUp: [0, -40], ArrowDown: [0, 40] }[event.key];
      const factor = { "+": 1.4, "=": 1.4, "-": 1 / 1.4 }[event.key];
      if (step) this.move(...step);
      else if (factor) this.zoom(factor, { x: this.view.x + (width / 2) * this.view.mm, y: this.view.y + (height / 2) * this.view.mm });
      else if (event.key === "0") this.fit();
      else return;
      event.preventDefault();
    });
    // only the size of the window is news here, so the first call changes nothing
    globalThis.ResizeObserver && new ResizeObserver(() => { if (this.drawing) this.view.mm < this.home.mm ? this.look(this.view) : this.fit(); }).observe(svg);
  }
}

// What a hand can do on the board: buttons, switches, knobs and plugs, drawn where they are, and screens to look at.
import { inTurn, s } from "/dom.js";
import { handName, shortName } from "/glance.js";
import { live, stateOf } from "/live.js";
import { outward } from "/plan.js";

const FINGER = 20; // pixels around the middle of a button that a finger may miss it by
const now = { react: 0 }; // answers at once: no time passes on the board because of a hand on the page
const redraw = []; // brings what is drawn in line with the board
const down = new Map(); // button -> fingers and keys on it
const asked = new Map(); // button -> what it was last told, until the board shows it

// ---- what a hand does ----
export const isHeld = (ref) => asked.get(ref) ?? stateOf(ref).closed === true;
export const isIn = (plug) => live.parts[plug]?.plugged !== false;
export function hold(ref, on) {
  asked.set(ref, on);
  return inTurn(ref, on ? "hold" : "release", { part: ref, ...now }).then((done) => {
    if (!done) asked.delete(ref);
    update();
  });
}
export const move = (ref, position) => inTurn(ref, "switch", { part: ref, ...(position === undefined ? {} : { position }), ...now });
export const connect = (plug, into) => inTurn(plug, into ? "plug" : "unplug", { part: plug, ...now });

/** A finger, a mouse button or a key goes down on a button. One that is held already lets go when it comes up. */
function press(ref, finger) {
  const fingers = down.get(ref) ?? down.set(ref, new Set()).get(ref);
  fingers.add(finger);
  if (fingers.size === 1 && !isHeld(ref)) hold(ref, true);
  update();
}
function lift(ref, finger) {
  const fingers = down.get(ref);
  if (!fingers?.delete(finger) || fingers.size) return;
  hold(ref, false);
  update();
}
/** Nobody can hold a button through a window that is gone. */
export function letGo(send = hold) {
  for (const [ref, fingers] of down) {
    if (fingers.size) send(ref, false);
    fingers.clear();
  }
}

/** Makes a node of the drawing something to press: mouse, finger, or space and enter. */
export function pressable(node, ref) {
  node.addEventListener("pointerdown", (event) => {
    if (event.button) return;
    event.stopPropagation();
    event.preventDefault(); // no menu and no marked text after a long press
    node.setPointerCapture(event.pointerId);
    node.focus?.({ preventScroll: true });
    press(ref, event.pointerId);
  });
  for (const kind of ["pointerup", "pointercancel", "lostpointercapture"]) node.addEventListener(kind, (event) => lift(ref, event.pointerId));
  node.addEventListener("contextmenu", (event) => event.preventDefault());
  node.addEventListener("click", (event) => event.stopPropagation()); // the board below was not meant
  node.addEventListener("keydown", (event) => {
    if (event.key !== " " && event.key !== "Enter") return;
    event.preventDefault();
    if (!event.repeat) press(ref, "key");
  });
  node.addEventListener("keyup", (event) => { if (event.key === " " || event.key === "Enter") lift(ref, "key"); });
  node.addEventListener("blur", () => lift(ref, "key"));
}
/** Something to click, which must neither move the board nor choose the part below. */
function clickable(node, does) {
  node.addEventListener("pointerdown", (event) => event.stopPropagation());
  node.addEventListener("click", (event) => {
    event.stopPropagation();
    does(event);
  });
  node.addEventListener("keydown", (event) => {
    if (event.key !== " " && event.key !== "Enter") return;
    event.preventDefault();
    event.stopPropagation();
    does(event);
  });
  return node;
}

// ---- how it is drawn ----
/** Draws everything that can be touched. `open(ref)` shows a part beside the board. */
export function drawHands(board, open) {
  redraw.length = 0;
  down.clear();
  board.hands.replaceChildren();
  const middles = live.controls.map(({ part }) => board.middle(part)).filter(Boolean);
  for (const control of live.controls) {
    const middle = board.middle(control.part);
    if (!middle) continue;
    const others = middles.filter((other) => other !== middle).map((other) => Math.hypot(other.x - middle.x, other.y - middle.y));
    const place = { ...middle, near: Math.min(...others, 1000) / 2, back: board.parts.get(control.part).part.back, away: awayFrom(middle, middles) };
    if (control.is === "dial") continue; // a knob without ends is turned in the panel of its part
    const draw = { button: drawButton, knob: drawKnob }[control.is] ?? drawSwitch;
    draw(board, control, place);
  }
  const screens = Object.keys(live.screens).filter((ref) => board.parts.has(ref));
  drawSigns(board, open, screens.filter((ref) => !hasRoom(board, ref)));
  screens.filter((ref) => hasRoom(board, ref)).forEach((ref) => drawScreen(board, ref));
  board.fit(); // puts everything in its place
  update();
}
export function update() {
  for (const [ref, on] of asked) if ((stateOf(ref).closed === true) === on) asked.delete(ref);
  redraw.forEach((show) => show());
}

/** The direction in which there is most room between other things to touch: down if nothing speaks against it. */
function awayFrom(middle, all) {
  const others = all.filter((other) => other !== middle);
  const nearest = Math.min(...others.map((other) => Math.hypot(other.x - middle.x, other.y - middle.y)));
  const free = ([x, y]) => Math.min(...others.map((other) => Math.hypot(other.x - middle.x - x * nearest, other.y - middle.y - y * nearest)));
  return [[0, 1], [0, -1], [1, 0], [-1, 0]].reduce((best, way) => (free(way) > free(best) + 0.01 ? way : best));
}
/** A group in the size of the part, on its side of the board, that keeps a sign with its name under it. */
function hand(board, ref, { x, y, back }, attributes, ...shapes) {
  const node = s("g", { class: "hand", tabindex: 0, "data-part": ref, ...attributes }, s("title", {}, handName(ref)), ...shapes);
  board.hands.append(node);
  board.sized.push(() => {
    node.setAttribute("transform", `translate(${board.seen(x).toFixed(3)} ${y.toFixed(3)})`);
    node.classList.toggle("other", back !== board.back);
  });
  return node;
}
/** Easier to hit than what is drawn, but never into the next one. */
function target(board, size, near) {
  const node = s("circle", { class: "target" });
  board.sized.push((mm) => node.setAttribute("r", Math.max(size, Math.min(near, FINGER * mm)).toFixed(3)));
  return node;
}

function drawButton(board, { part }, place) {
  const size = Math.min(place.w, place.h) * 0.3;
  const cap = s("g", { class: "cap", role: "button", tabindex: 0, "aria-label": `Button ${handName(part)}` }, target(board, size * 1.3, place.near), s("circle", { class: "rim", r: size * 1.3 }), s("circle", { class: "key", r: size }));
  // a sign beside the button holds it down
  const text = s("text", { y: 4 }, "Hold");
  const sign = s("g", { class: "hold", role: "button", tabindex: 0, "aria-label": `Keep ${handName(part)} down` }, s("rect", { x: -32, y: -12, width: 64, height: 24, rx: 4 }), text);
  const node = hand(board, part, place, { class: "hand button", tabindex: false }, cap, sign);
  board.sized.push((mm) => {
    const edge = Math.max(size * 1.3, Math.min(place.near, FINGER * mm));
    const [x, y] = [board.back ? -place.away[0] : place.away[0], place.away[1]];
    sign.setAttribute("transform", `translate(${(x * (edge + 33 * mm)).toFixed(3)} ${(y * (edge + 13 * mm)).toFixed(3)}) scale(${mm.toFixed(5)})`);
  });
  pressable(cap, part);
  clickable(sign, () => hold(part, !isHeld(part)));
  redraw.push(() => {
    const finger = down.get(part)?.size > 0;
    const held = isHeld(part);
    node.classList.toggle("down", held || finger);
    node.classList.toggle("held", held && !finger);
    cap.setAttribute("aria-pressed", String(held || finger));
    text.textContent = held && !finger ? "Let go" : "Hold";
  });
}

/** A slot with a knob that stands at one of its positions. */
function drawSwitch(board, { part, positions }, place) {
  const flat = place.w >= place.h;
  const length = Math.max(place.w, place.h) * 0.62;
  const thick = Math.min(Math.min(place.w, place.h) * 0.5, length * 0.5);
  const knob = s("rect", { class: "key", x: -thick * 0.4, y: -thick * 0.4, width: thick * 0.8, height: thick * 0.8, rx: thick * 0.16 });
  const slot = s("rect", { class: "rim", x: -length / 2, y: -thick / 2, width: length, height: thick, rx: thick * 0.25 });
  const node = hand(board, part, place, { class: "hand switch", role: positions.length > 2 ? "slider" : "switch" }, target(board, length / 2, place.near), s("g", { transform: flat ? "" : "rotate(90)" }, slot, knob));
  const names = positions.map(String);
  const isAt = () => (names[0] === "open" ? Number(stateOf(part).closed === true) : Math.max(0, names.indexOf(String(stateOf(part).position))));
  const go = (index) => move(part, positions[Math.max(0, Math.min(positions.length - 1, index))]);
  clickable(node, (event) => {
    if (positions.length === 2 || event.key) return go((isAt() + 1) % positions.length);
    // the position that was clicked
    const point = board.at(event);
    const along = flat ? point.x - board.seen(place.x) : point.y - place.y;
    go(Math.round((along / length + 0.5) * positions.length - 0.5));
  });
  node.addEventListener("keydown", (event) => {
    const step = { ArrowLeft: -1, ArrowDown: -1, ArrowRight: 1, ArrowUp: 1 }[event.key];
    if (!step) return;
    event.preventDefault();
    go(isAt() + step);
  });
  redraw.push(() => {
    const at = isAt();
    const free = length - thick;
    knob.setAttribute("transform", `translate(${(-free / 2 + (free * at) / Math.max(1, positions.length - 1)).toFixed(3)} 0)`);
    node.classList.toggle("down", at > 0);
    node.setAttribute("aria-label", `Switch ${handName(part)}, ${names[at]}`);
    if (positions.length > 2) node.setAttribute("aria-valuenow", at);
    else node.setAttribute("aria-checked", String(at > 0));
  });
}

/** A knob that turns: dragged up and down, or with the arrow keys. */
function drawKnob(board, { part }, place) {
  const size = Math.min(place.w, place.h) * 0.36;
  const hand_ = s("path", { class: "mark", d: `M0 0V${-size}` });
  const node = hand(board, part, place, { class: "hand knob", role: "slider", "aria-valuemin": 0, "aria-valuemax": 100 }, target(board, size * 1.2, place.near), s("circle", { class: "rim", r: size * 1.2 }), s("circle", { class: "key", r: size }), hand_);
  let grip = null;
  const turned = () => Number(stateOf(part).position ?? 0);
  const go = (to) => move(part, Math.round(Math.max(0, Math.min(1, to)) * 100) / 100);
  node.addEventListener("pointerdown", (event) => {
    event.stopPropagation();
    node.setPointerCapture(event.pointerId);
    grip = { y: event.clientY, from: turned(), sent: turned() };
  });
  node.addEventListener("pointermove", (event) => {
    if (!grip) return;
    const to = Math.round(Math.max(0, Math.min(1, grip.from + (grip.y - event.clientY) / 150)) * 50) / 50;
    if (to !== grip.sent) go((grip.sent = to));
  });
  for (const kind of ["pointerup", "pointercancel"]) node.addEventListener(kind, () => (grip = null));
  node.addEventListener("click", (event) => event.stopPropagation());
  node.addEventListener("keydown", (event) => {
    const step = { ArrowLeft: -0.05, ArrowDown: -0.05, ArrowRight: 0.05, ArrowUp: 0.05 }[event.key];
    if (!step) return;
    event.preventDefault();
    go(turned() + step);
  });
  redraw.push(() => {
    const at = grip?.sent ?? turned();
    hand_.setAttribute("transform", `rotate(${Math.round(-135 + 270 * at)})`);
    node.setAttribute("aria-valuenow", Math.round(at * 100));
    node.setAttribute("aria-label", `Knob ${handName(part)}, ${Math.round(at * 100)} %`);
  });
}

// ---- plugs around the board ----
const PICTURE = { width: 136, height: 102 };

/**
 * Everything that is or can be plugged in stands beside the board, with a line to its connector while it is in. Screens whose
 * footprint has no room for a picture stand there too.
 */
function drawSigns(board, open, screens) {
  const cables = s("g", { class: "cables" });
  board.hands.append(cables);
  // where there is little room its reference has to do
  const narrow = board.room.width < 640;
  const wanted = [
    ...live.plugs.map(({ plug, is, at }) => ({ ref: plug, is: is || plug, name: narrow ? plug : shortName(is || plug), at, isPlug: true })),
    ...screens.map((ref) => ({ ref, is: `Screen ${ref}`, name: ref, at: [ref], isPlug: false })),
  ];
  const signs = wanted.map(({ ref, is, name, at, isPlug }) => {
    const hasPicture = ref in live.screens;
    const width = Math.max(name.length * 7.2 + 44, hasPicture ? PICTURE.width : 0);
    const height = 30 + (hasPicture ? PICTURE.height : 0);
    const connector = at.map((ref) => board.middle(ref)).find(Boolean) ?? { x: board.drawing.width / 2, y: board.drawing.height, w: 0, h: 0 };
    const box = s("rect", { class: "box", x: -width / 2, y: height / 2 - 30, width, height: 30, rx: 4 });
    const pull = clickable(s("g", { class: "pull", role: "button", tabindex: 0 }, s("title", {}, ""), box, s("text", { x: -width / 2 + 10, y: height / 2 - 10.5 }, name)), () => (isPlug ? connect(ref, !isIn(ref)) : open(ref)));
    const more = clickable(s("g", { class: "more", role: "button", tabindex: 0, "aria-label": `About ${is}` }, s("rect", { class: "target", x: width / 2 - 26, y: height / 2 - 30, width: 26, height: 30 }), s("path", { d: `M${width / 2 - 15} ${height / 2 - 20}l5 5-5 5` })), () => open(ref));
    const inner = s("g", {}, pull, more);
    const node = s("g", { class: "plug", "data-part": ref }, inner);
    if (hasPicture) {
      const frame = clickable(s("g", { class: "picture" }, s("rect", { x: -width / 2, y: -height / 2, width, height: PICTURE.height })), () => open(ref));
      inner.append(frame);
      watch(ref, frame, { x: -width / 2, y: -height / 2, width, height: PICTURE.height });
    }
    const cable = s("path", {});
    cables.append(cable);
    board.hands.append(node);
    return { node, inner, pull, cable, connector, width, height, ref, is, isPlug, item: { node, x: 0, y: 0 } };
  });
  for (const { item } of signs) board.fixed.push(item);
  board.signs = signs.map(({ connector, width, height }) => ({ x: connector.x, y: connector.y, w: width, h: height }));

  board.place = (places) => {
    places.forEach(({ side, out, x, y }, i) => {
      const { inner, item } = signs[i];
      const [right, below] = outward[side];
      Object.assign(item, { x: board.seen(x), y });
      signs[i].stand = { x, y, right, below, out };
      inner.setAttribute("transform", `translate(${right * out} ${below * out})`);
      board.settle(item);
    });
    lines(board.view.mm);
  };
  function lines(mm) {
    for (const { stand, cable, connector, width, height } of signs) {
      if (!stand) continue;
      const { x, y, right, below, out } = stand;
      const far = (out - (right ? width : height) / 2) * mm;
      // from the edge of the connector on that side
      const [cx, cy, bend] = [board.seen(connector.x) + (right * connector.w) / 2, connector.y + (below * connector.h) / 2, 18 * mm];
      const [ex, ey] = [x + right * far, y + below * far];
      cable.setAttribute("d", `M${cx.toFixed(3)} ${cy.toFixed(3)}C${(cx + right * bend).toFixed(3)} ${(cy + below * bend).toFixed(3)} ${(ex - right * bend).toFixed(3)} ${(ey - below * bend).toFixed(3)} ${ex.toFixed(3)} ${ey.toFixed(3)}`);
    }
  }
  board.sized.push(lines);
  redraw.push(() => {
    for (const { node, cable, ref, pull, is, isPlug } of signs) {
      const there = isIn(ref);
      node.classList.toggle("out", !there);
      cable.classList.toggle("off", !there);
      if (isPlug) pull.setAttribute("aria-pressed", String(there));
      const says = !isPlug ? is : there ? `${is} is plugged in. Click to pull it out.` : `${is} is not plugged in. Click to plug it in.`;
      if (pull.getAttribute("aria-label") !== says) {
        pull.setAttribute("aria-label", says);
        pull.children[0].textContent = says;
      }
    }
  });
}

// ---- screens ----
/** Shows the picture of a screen in a group, a new one when it has changed and the last one has arrived. */
function watch(ref, node, box) {
  let [version, busy, shown, since] = [0, false, null, 0];
  redraw.push(() => {
    const [width, , newest] = live.screens[ref] ?? [];
    if (!width || busy || newest === version || document.hidden || performance.now() - since < 150) return;
    [version, busy, since] = [newest, true, performance.now()];
    const image = s("image", { ...box, href: `/screen.png?${new URLSearchParams({ part: ref, version })}`, preserveAspectRatio: "xMidYMid" });
    image.addEventListener("load", () => {
      shown?.remove();
      [shown, busy] = [image, false];
    });
    image.addEventListener("error", () => {
      image.remove();
      busy = false;
    });
    node.append(image);
  });
}
/** Whether a picture on the part itself would be more than a strip. */
function hasRoom(board, ref) {
  const { w, h } = board.middle(ref);
  const [width, height] = live.screens[ref][0] ? live.screens[ref] : [16, 10];
  const scale = Math.min(w / width, h / height);
  return Math.min(w, h) > 5 && width * height * scale * scale > 0.35 * w * h;
}
function drawScreen(board, ref) {
  const { x, y, w, h } = board.middle(ref);
  const size = { x: -w / 2, y: -h / 2, width: w, height: h };
  const back = board.parts.get(ref).part.back;
  const node = s("g", { class: "screen", "data-part": ref }, s("rect", { ...size, "data-part": ref }));
  board.hands.prepend(node); // below buttons
  board.sized.push(() => {
    node.setAttribute("transform", `translate(${board.seen(x).toFixed(3)} ${y.toFixed(3)})`);
    node.classList.toggle("other", back !== board.back);
  });
  watch(ref, node, size);
}

/** The cables to a computer: what the plug button in the bar moves. */
export function mainPlugs() {
  const usb = live.plugs.filter(({ model }) => model === "UsbHost");
  if (usb.length) return usb;
  // a board without USB is switched on by what feeds it
  return live.plugs.filter(({ model }) => /Battery|LiPo|Supply/.test(model)).slice(0, 1);
}

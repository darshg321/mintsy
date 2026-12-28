// Where things go in the picture of the board. Lengths in millimetres unless said otherwise. Nothing here touches the page.

/** A board that is only a schematic so far: its parts side by side, as boxes with their pins. Same form as a real drawing. */
export function sketch(spec) {
  const PIN = 1;
  const boxes = spec.parts.filter((part) => !part.external && part.pins.length).map((part) => {
    const side = Math.ceil(part.pins.length / 2);
    const [w, h] = part.pins.length <= 2 ? [2.4, 1.4] : [Math.max(4, Math.min(12, side * 0.5)), side * PIN + 0.6];
    return { part, w, h, side };
  }).sort((a, b) => b.h - a.h);
  const GAP = 1.2;
  const area = boxes.reduce((sum, { w, h }) => sum + (w + GAP) * (h + GAP), 0);
  const wide = Math.max(12, Math.sqrt(area * 1.7), ...boxes.map(({ w }) => w + 2 * GAP));
  let [x, y, row, right] = [GAP, GAP, 0, 0];
  const parts = boxes.map(({ part, w, h, side }) => {
    if (x + w + GAP > wide) [x, y, row] = [GAP, y + row + GAP, 0];
    const [left, top] = [x, y];
    x += w + GAP;
    row = Math.max(row, h);
    right = Math.max(right, x);
    const pads = part.pins.map((pin, i) => {
      const onLeft = i < side;
      const [px, py] = [onLeft ? left : left + w - 0.7, part.pins.length <= 2 ? top + h / 2 : top + 0.8 + (onLeft ? i : part.pins.length - 1 - i) * PIN];
      return { number: pin.number, x: px + 0.35, y: py, d: `M${px} ${py - 0.3}h.7v.6h-.7z`, front: true, back: false };
    });
    return { ref: part.ref, value: part.value, back: false, x: left + w / 2, y: top + h / 2, body: `M${left} ${top}h${w}v${h}h${-w}z`, bounds: [left, top, left + w, top + h], pads };
  });
  const [width, height] = [Math.max(right, 4), y + row + GAP];
  return { width, height, outline: `M0 0H${width}V${height}H0z`, front: {}, back: {}, parts, isSketch: true };
}

/**
 * Puts signs along an edge near the places they belong to, without covering each other. `items` have `want` (their middle) and
 * `size`, all in pixels. Returns {middle, row} for each; rows count away from the board.
 */
export function settle(items, length, gap = 8) {
  const rows = [];
  for (const item of [...items].sort((a, b) => a.want - b.want)) {
    let row = rows.find((row) => row.used + item.size + gap <= length);
    if (!row) rows.push((row = { used: 0, items: [] }));
    row.items.push(item);
    row.used += item.size + gap;
  }
  const placed = new Map();
  rows.forEach(({ items }, row) => {
    let from = 0;
    const starts = items.map(({ want, size }) => {
      const start = Math.max(from, want - size / 2);
      from = start + size + gap;
      return start;
    });
    let to = length;
    for (let i = items.length - 1; i >= 0; i--) {
      starts[i] = Math.max(0, Math.min(starts[i], to - items[i].size));
      to = starts[i] - gap;
      placed.set(items[i], { middle: starts[i] + items[i].size / 2, row });
    }
  });
  return items.map((item) => placed.get(item));
}

const AWAY = 14; // pixels between the board and its signs
/**
 * The scale at which the board and the signs around it fill a window of `width` x `height` pixels, and the places of the signs.
 * `signs`: {x, y (of the connector), w, h (pixels)}. Returns {mm (per pixel), x, y (of the window's corner), signs: [{x, y, side, out}]}:
 * the point of the edge a sign stands at, the side, and how many pixels away from the edge its middle is.
 */
export function arrange(board, signs, width, height) {
  // on a narrow screen there is no room beside the board
  const narrow = width < 640;
  const side = ({ x, y }) => {
    const ways = [["top", y], ["bottom", board.height - y], ...(narrow ? [] : [["left", x], ["right", board.width - x]])];
    return ways.reduce((best, way) => (way[1] < best[1] ? way : best))[0];
  };
  const groups = { top: [], bottom: [], left: [], right: [] };
  signs.forEach((sign, i) => groups[side(sign)].push({ i, sign }));
  const flat = (name) => name === "top" || name === "bottom";
  // the depth of the signs decides the scale, and the scale where along the edge they want to be: once each is enough
  const depth = {};
  const lay = (name, scale) => {
    const items = groups[name].map(({ sign }) => ({ want: (flat(name) ? sign.x - board.width / 2 : sign.y - board.height / 2) * scale + (flat(name) ? width : height) / 2, size: flat(name) ? sign.w : sign.h }));
    return settle(items, flat(name) ? width - 16 : height);
  };
  for (const name of Object.keys(groups)) {
    const deep = [];
    lay(name, 1).forEach(({ row }, k) => { const { sign } = groups[name][k]; deep[row] = Math.max(deep[row] ?? 0, flat(name) ? sign.h : sign.w); });
    depth[name] = deep;
  }
  const room = (name) => (depth[name].length ? AWAY + depth[name].reduce((sum, d) => sum + d + 8, 0) : 0) + 12;
  const free = { w: Math.max(80, width - room("left") - room("right")), h: Math.max(80, height - room("top") - room("bottom")) };
  const scale = Math.min(free.w / board.width, free.h / board.height);
  const mm = 1 / scale;
  const x = -(room("left") + (free.w - board.width * scale) / 2) * mm;
  const y = -(room("top") + (free.h - board.height * scale) / 2) * mm;
  const places = [];
  for (const [name, own] of Object.entries(groups)) {
    const items = own.map(({ sign }) => ({ want: (flat(name) ? sign.x - x : sign.y - y) * scale - (flat(name) ? 8 : 0), size: flat(name) ? sign.w : sign.h }));
    settle(items, flat(name) ? width - 16 : height).forEach(({ middle, row }, k) => {
      const before = depth[name].slice(0, row).reduce((sum, d) => sum + d + 8, 0);
      const { i, sign } = own[k];
      const out = AWAY + before + (flat(name) ? sign.h : sign.w) / 2;
      const along = (middle + (flat(name) ? 8 : 0)) * mm + (flat(name) ? x : y);
      places[i] = { side: name, out, x: flat(name) ? along : name === "left" ? 0 : board.width, y: flat(name) ? (name === "top" ? 0 : board.height) : along };
    });
  }
  return { mm, x, y, signs: places };
}
/** Pixels to the right and down for a way out of the board. */
export const outward = { top: [0, -1], bottom: [0, 1], left: [-1, 0], right: [1, 0] };

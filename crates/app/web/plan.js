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
/** The board with everything that stands out over its edge. */
export function extent(drawing) {
  const [left, top, right, bottom] = drawing.parts.reduce((sum, { bounds: b }) => [Math.min(sum[0], b[0]), Math.min(sum[1], b[1]), Math.max(sum[2], b[2]), Math.max(sum[3], b[3])], [0, 0, drawing.width, drawing.height]);
  return { left, top, right, bottom };
}
/**
 * The scale at which the board and the signs around it fill a window of `width` x `height` pixels, and the places of the signs.
 * `box`: {left, top, right, bottom}; `signs`: {x, y (of the connector), w, h (pixels)}. Returns {mm (per pixel), x, y (of the
 * window's corner), signs: [{x, y, side, out}]}: the point of the edge a sign stands at, the side, and how many pixels away from
 * the edge its middle is.
 */
export function arrange(box, signs, width, height) {
  // on a narrow screen there is no room beside the board
  const narrow = width < 640;
  const side = ({ x, y }) => {
    const ways = [["top", y - box.top], ["bottom", box.bottom - y], ...(narrow ? [] : [["left", x - box.left], ["right", box.right - x]])];
    return ways.reduce((best, way) => (way[1] < best[1] ? way : best))[0];
  };
  const groups = { top: [], bottom: [], left: [], right: [] };
  signs.forEach((sign, i) => groups[side(sign)].push({ i, sign }));
  const flat = (name) => name === "top" || name === "bottom";
  const [wide, tall] = [box.right - box.left, box.bottom - box.top];
  const depth = { top: [], bottom: [], left: [], right: [] }; // of each row, in pixels
  const until = (name, row) => depth[name].slice(0, row).reduce((sum, d) => sum + d + 8, 0);
  const room = (name) => (depth[name].length ? AWAY + until(name) : 0) + 12;
  // where along the window signs may stand: those at the sides leave the corners to those above and below
  const start = (name) => (flat(name) ? 8 : room("top"));
  const length = (name) => (flat(name) ? width - 16 : height - room("top") - room("bottom"));
  /** Signs of one side along it, for a window whose corner is at (x, y). */
  const lay = (name, scale, x, y) => settle(
    groups[name].map(({ sign }) => (flat(name) ? { want: (sign.x - x) * scale - start(name), size: sign.w } : { want: (sign.y - y) * scale - start(name), size: sign.h })), length(name));
  // how deep the signs stand decides the scale; for that it matters little where exactly along the edge they are
  for (const name of Object.keys(groups)) {
    lay(name, 1, box.left, box.top).forEach(({ row }, k) => {
      const { sign } = groups[name][k];
      depth[name][row] = Math.max(depth[name][row] ?? 0, flat(name) ? sign.h : sign.w);
    });
  }
  const free = { w: Math.max(80, width - room("left") - room("right")), h: Math.max(80, height - room("top") - room("bottom")) };
  const scale = Math.min(free.w / wide, free.h / tall);
  const mm = 1 / scale;
  const x = box.left - (room("left") + (free.w - wide * scale) / 2) * mm;
  const y = box.top - (room("top") + (free.h - tall * scale) / 2) * mm;
  const places = [];
  for (const name of Object.keys(groups)) {
    lay(name, scale, x, y).forEach(({ middle, row }, k) => {
      const { i, sign } = groups[name][k];
      const out = AWAY + until(name, row) + (flat(name) ? sign.h : sign.w) / 2;
      places[i] = { side: name, out, x: flat(name) ? x + (middle + start(name)) * mm : box[name], y: flat(name) ? box[name] : y + (middle + start(name)) * mm };
    });
  }
  return { mm, x, y, signs: places };
}
/** Pixels to the right and down for a way out of the board. */
export const outward = { top: [0, -1], bottom: [0, 1], left: [-1, 0], right: [1, 0] };

// Writes the picture of the board as the page draws it, as an SVG file with its colours in place, to be looked at.
// node picture.mjs http://127.0.0.1:8420 OUT.svg [WIDTHxHEIGHT] [dark] [back] [net=NAME] [part=REF] [zoom=N@REF]
import { writeFile } from "node:fs/promises";
import { Node } from "./dom.mjs";
import { openPage } from "./page.mjs";

// ---- the style sheet, as far as the picture needs it: rules of classes, with colours from :root ----
export async function svgOf(svg, css, dark, width, height) {
  const sheet = css.replace(/\/\*.*?\*\//gs, "").replace(/@media \(max-width.*$/s, "");
  const colours = {};
  const roots = [...sheet.matchAll(/:root \{(.*?)\}/gs)].map(([, body]) => body);
  for (const body of dark ? roots : roots.slice(0, 1)) for (const [, name, value] of body.matchAll(/--([\w-]+): ([^;]+);/g)) colours[name] = value;
  const value = (text) => text.replace(/var\(--([\w-]+)\)/g, (_, name) => colours[name]);
  const rules = [];
  for (const [, selectors, body] of sheet.replace(/@media[^{]*\{(?:[^{}]*\{[^{}]*\})*[^{}]*\}/g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    for (const selector of selectors.split(",").map((text) => text.trim())) {
      if (/:hover|:focus/.test(selector)) continue;
      const steps = selector.split(/\s+/);
      rules.push({ steps, weight: (selector.match(/\./g) ?? []).length + 10 * (selector.match(/#/g) ?? []).length, body: Object.fromEntries(body.split(";").map((line) => line.split(":").map((part) => part.trim())).filter(([key, text]) => key && text)) });
    }
  }
  rules.sort((a, b) => a.weight - b.weight);
  const fits = (node, step) => [...step.matchAll(/([.#]?)([\w-]+)/g)].every(([, kind, name]) => (kind === "." ? node.classList.contains(name) : kind === "#" ? node.id === name : node.tagName === name));
  function applies(node, steps) {
    if (!fits(node, steps.at(-1))) return false;
    let at = steps.length - 2;
    for (let up = node.parentElement; up && at >= 0; up = up.parentElement) if (fits(up, steps[at])) at -= 1;
    return at < 0;
  }
  const SHOWN = new Set(["fill", "stroke", "stroke-width", "stroke-linecap", "stroke-linejoin", "stroke-dasharray", "opacity", "fill-opacity", "stroke-opacity", "display", "font", "text-anchor", "dominant-baseline", "transform"]);
  const pictures = new Map();
  for (const image of svg.querySelectorAll("image")) pictures.set(image, Buffer.from(await (await fetch(image.getAttribute("href"))).arrayBuffer()).toString("base64"));
  const escape = (text) => String(text).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/"/g, "&quot;");
  function write(node, mm) {
    if (!(node instanceof Node)) return escape(node);
    const style = {};
    for (const { steps, body } of rules) if (applies(node, steps)) for (const [key, text] of Object.entries(body)) if (SHOWN.has(key)) style[key] = value(text);
    if (style.display === "none" || style.opacity === "0") return "";
    delete style.display;
    if (style.font) {
      const [, weight, size] = style.font.match(/(\d00 )?([\d.]+)px/) ?? [];
      Object.assign(style, { "font-size": size, "font-weight": weight?.trim() ?? 400, "font-family": "DejaVu Sans" });
      delete style.font;
    }
    if (node.tagName === "text" && style["dominant-baseline"] === "central") style.dy = "0.35em";
    delete style["dominant-baseline"];
    if (rules.some(({ steps, body }) => body["vector-effect"] && applies(node, steps))) style["stroke-width"] = parseFloat(style["stroke-width"]) * mm;
    const own = Object.fromEntries([...node.attributes].filter(([key]) => !/^(class|style|data-|aria-|role|tabindex|id$)/.test(key) || node.tagName === "pattern"));
    if (style.transform) delete style.transform;
    if (pictures.has(node)) own["xlink:href"] = `data:image/png;base64,${pictures.get(node)}`;
    delete own.href;
    // `paint-order` is not known everywhere: the edge of a text first, then the text
    const twice = node.tagName === "text" && style.stroke ? write(node.childNodes[0], mm) : null;
    if (twice) {
      const text = (more) => `<text${Object.entries({ ...own, ...style, ...more }).map(([key, value]) => ` ${key}="${escape(value)}"`).join("")}>${twice}</text>`;
      return text({}) + text({ stroke: "none" });
    }
    const all = Object.entries({ ...own, ...style }).map(([key, text]) => ` ${key}="${escape(text)}"`).join("");
    return `<${node.tagName}${all}>${node.childNodes.map((child) => write(child, mm)).join("")}</${node.tagName}>`;
  }
  const [x, y, w, h] = svg.getAttribute("viewBox").split(" ").map(Number);
  const inside = svg.childNodes.map((child) => write(child, w / width)).join("\n");
  return `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="${width}" height="${height}" viewBox="${x} ${y} ${w} ${h}"><rect x="${x}" y="${y}" width="${w}" height="${h}" fill="${colours.page}"/>${inside}</svg>`;
}

if (process.argv[1]?.endsWith("picture.mjs")) await run();
async function run() {
  const [server, out, ...options] = process.argv.slice(2);
  const [width, height] = (options.find((word) => /^\d+x\d+$/.test(word)) ?? "1000x700").split("x").map(Number);
  const option = (name) => options.find((word) => word.startsWith(`${name}=`))?.slice(name.length + 1);
  const page = await openPage(server, { width, height });
  const { $, modules, until } = page;
  await until("the board", () => modules.live.live.ns > 0 && $("pcb").querySelector(".outline"));
  await new Promise((done) => setTimeout(done, 1500));
  if (options.includes("back")) $("turn").fire("click");
  if (option("net")) location.hash = `#net=${encodeURIComponent(option("net"))}`;
  if (option("part")) location.hash = `#part=${option("part")}`;
  await new Promise((done) => setTimeout(done, 300));
  if (option("zoom")) {
    const [times, ref] = option("zoom").split("@");
    $("pcb").fire("wheel", { deltaY: 0 });
    const board = modules.app.board;
    const { x, y } = board.middle(ref);
    board.zoom(Number(times), { x: board.seen(x), y });
    board.look({ ...board.view, x: board.seen(x) - (width / 2) * board.view.mm, y: y - (height / 2) * board.view.mm });
  }
  const css = await (await fetch("/style.css")).text();
  await writeFile(out, await svgOf($("pcb"), css, options.includes("dark"), width, height));
  await page.close();
  process.exit(0);
}

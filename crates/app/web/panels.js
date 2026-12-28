// Panels that a board may or may not need: serial ports, screens, LEDs.
import { mix } from "/model.js";

const SPEEDS = [9600, 57600, 115200, 230400, 460800, 921600, 1000000, 2000000, 3000000];
let chosen = null; // the port that was looked at last

export function serialPanel({ h, act }, ports, printed) {
  const choice = h("select", { id: "port", "aria-label": "Serial port" });
  const speed = h("select", { id: "baud", "aria-label": "Speed" }, ...SPEEDS.map((baud) => h("option", { value: baud }, `${baud} baud`)));
  const state = h("span", { class: "dim" });
  const output = h("pre", { id: "printed", tabindex: "0", "aria-label": "What the board printed" });
  const input = h("input", { id: "typed", placeholder: "Type a line for the board", "aria-label": "Type a line for the board", autocomplete: "off", spellcheck: "false" });
  const typing = h("form", { id: "typing", class: "typed" }, input, h("button", {}, "Send"));
  let names = "";

  choice.addEventListener("change", async () => {
    if (chosen !== null) await act("serial close", { port: String(chosen) });
    chosen = choice.value === "" ? null : Number(choice.value);
    if (chosen !== null) await act("serial open", { port: String(chosen), baud: Number(speed.value) || 115200 });
  });
  speed.addEventListener("change", () => act("serial open", { port: String(chosen), baud: Number(speed.value) }));
  typing.addEventListener("submit", (event) => {
    event.preventDefault();
    act("serial write", { port: String(chosen), text: input.value });
    input.value = "";
  });

  function update() {
    const now = ports();
    if (now.map((port) => port.name).join() !== names) {
      names = now.map((port) => port.name).join();
      // Opening a port can reset a board, so with several of them somebody has to choose.
      const open = now.findIndex((port) => port.baud);
      chosen = now.length === 1 ? 0 : open >= 0 ? open : null;
      const none = now.length > 1 ? [h("option", { value: "" }, "Choose a port")] : [];
      choice.replaceChildren(...none, ...now.map((port, index) => h("option", { value: index }, port.name)));
      choice.value = chosen ?? "";
    }
    const port = now[chosen];
    choice.hidden = now.length < 2;
    speed.hidden = !port || port.path.includes("ttyACM"); // a device that is a serial port itself has no speed
    if (port?.baud && document.activeElement !== speed) speed.value = port.baud;
    state.textContent = !port ? "" : port.taken ? "Another program has this port." : port.ready ? port.path : "The computer does not see this port.";
    typing.hidden = !port?.baud || port.taken;
    output.hidden = !port;
    const text = printed()[chosen]?.text ?? "";
    if (output.textContent !== text) {
      const atEnd = output.scrollTop + output.clientHeight >= output.scrollHeight - 8;
      output.textContent = text;
      if (atEnd) output.scrollTop = output.scrollHeight;
    }
  }
  return live([h("div", { class: "tools" }, choice, speed, state), output, typing], update);
}

export function screenPanel({ h, partLink, partOf }, screens) {
  const list = h("div", { id: "screen-list" });
  const shown = new Map(); // ref -> {image, caption, version, busy}
  function update() {
    for (const [ref, [width, height, version]] of Object.entries(screens())) {
      if (!shown.has(ref)) {
        const own = { image: h("img", { alt: `Picture on ${ref}` }), caption: h("figcaption", {}), version: null, busy: false };
        own.image.addEventListener("load", () => (own.busy = false));
        own.image.addEventListener("error", () => (own.busy = false));
        list.append(h("figure", { class: width && width <= 320 ? "small" : false }, own.image, own.caption));
        shown.set(ref, own);
      }
      const own = shown.get(ref);
      own.image.hidden = !width;
      if (own.busy || document.hidden || own.version === version) continue;
      own.version = version;
      own.caption.replaceChildren(partLink(ref), ` ${partOf(ref)?.value ?? ""}${width ? `, ${width} × ${height}` : ", no picture yet"}`);
      if (!width) continue;
      own.busy = true;
      own.image.src = `/screen.png?${new URLSearchParams({ part: ref, version })}`;
    }
  }
  return live([list], update);
}

/** LEDs with their brightness. */
export function lampList({ h, partLink }) {
  const node = h("ul", { id: "lamp-list" });
  const rows = new Map();
  function update(lamps) {
    for (const [ref, list] of Object.entries(lamps)) {
      if (!rows.has(ref)) {
        const row = { dot: h("span", { class: "lamp" }), share: h("span", { class: "dim" }) };
        node.append(h("li", {}, row.dot, partLink(ref), row.share));
        rows.set(ref, row);
      }
      const { light, colour } = mix(list);
      const { dot, share } = rows.get(ref);
      dot.setAttribute("style", `--light:${light.toFixed(2)};--colour:${colour}`);
      share.textContent = light > 0.995 ? "on" : light < 0.005 ? "off" : `${Math.round(light * 100)} %`;
    }
  }
  return { node, update };
}

/** Nodes of a panel that change while the board runs. The page calls `update` of the panel it shows. */
function live(nodes, update) {
  nodes.update = update;
  return nodes;
}

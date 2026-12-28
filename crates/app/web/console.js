// The serial ports of the board: what it prints, and a line to type.
import { act, h } from "/dom.js";
import { live } from "/live.js";
import { page } from "/inspect.js";

const SPEEDS = [9600, 57600, 115200, 230400, 460800, 921600, 1000000, 2000000, 3000000];

export function consoleTool() {
  let chosen = null; // index of the port
  let names = null;
  let length = -1;
  const choice = h("select", { "aria-label": "Serial port" });
  const speed = h("select", { "aria-label": "Speed" }, ...SPEEDS.map((baud) => h("option", { value: baud }, `${baud} baud`)));
  const state = h("span", { class: "dim" });
  const output = h("pre", { class: "printed", tabindex: "0", "aria-label": "What the board printed" });
  const input = h("input", { placeholder: "Type a line for the board", "aria-label": "Type a line for the board", autocomplete: "off", autocapitalize: "off", spellcheck: "false" });
  const typing = h("form", { class: "line" }, input, h("button", {}, "Send"));

  const open = () => act("serial open", { port: String(chosen), baud: Number(speed.value) || 115200 });
  choice.addEventListener("change", async () => {
    if (chosen !== null) await act("serial close", { port: String(chosen) });
    chosen = choice.value === "" ? null : Number(choice.value);
    length = -1;
    page.remember({ port: live.ports[chosen]?.name ?? null });
    if (chosen !== null) await open();
  });
  speed.addEventListener("change", open);
  typing.addEventListener("submit", (event) => {
    event.preventDefault();
    act("serial write", { port: String(chosen), text: input.value });
    input.value = "";
  });

  function update() {
    const ports = live.ports;
    if (ports.map((port) => port.name).join("\n") !== names) {
      names = ports.map((port) => port.name).join("\n");
      // Opening a port can reset a board, so with several of them somebody has to choose.
      const open = ports.findIndex((port) => port.baud);
      const last = ports.findIndex((port) => port.name === page.kept().port && port.baud);
      chosen = ports.length === 1 ? 0 : last >= 0 ? last : open >= 0 ? open : null;
      choice.replaceChildren(...(ports.length > 1 ? [h("option", { value: "" }, "Choose a port")] : []), ...ports.map((port, index) => h("option", { value: index }, port.name)));
      choice.value = chosen ?? "";
    }
    const port = ports[chosen];
    choice.hidden = ports.length < 2;
    speed.hidden = !port || port.path.includes("ttyACM"); // a device that is a serial port itself has no speed
    if (port?.baud && document.activeElement !== speed) speed.value = port.baud;
    state.textContent = !port ? "" : port.trouble ? port.trouble : port.taken ? "Another program has this port." : port.ready ? port.path : "The computer does not see this port.";
    typing.hidden = !port?.baud || port.taken;
    output.hidden = !port;
    const text = live.printed[chosen];
    if (!text || text.count === length) return;
    length = text.count;
    const atEnd = output.scrollTop + output.clientHeight >= output.scrollHeight - 8;
    output.textContent = text.text || "Nothing printed so far.";
    if (atEnd) output.scrollTop = output.scrollHeight;
  }
  return { nodes: [h("div", { class: "line" }, choice, speed, state), output, typing], update };
}

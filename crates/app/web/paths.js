// A field for a file on the computer that runs boardsim, which completes what is typed.
import { h } from "/dom.js";

let numbers = 0;
/** `boards`: only offers what can be loaded as a board. */
export function pathField({ label, value = "", placeholder = "", boards = false }) {
  const list = h("datalist", { id: `paths-${++numbers}` });
  const input = h("input", { class: "path", "aria-label": label, value, placeholder, list: list.id, required: true, autocomplete: "off", autocapitalize: "off", spellcheck: "false" });
  let asked = null;
  input.addEventListener("input", async () => {
    const folder = input.value.slice(0, input.value.lastIndexOf("/") + 1);
    if (!folder || folder === asked) return;
    asked = folder;
    const response = await fetch(`/files.json?${new URLSearchParams({ in: folder, ...(boards ? { boards: "1" } : {}) })}`).catch(() => null);
    const found = response?.ok ? await response.json() : [];
    if (asked === folder) list.replaceChildren(...found.map((path) => h("option", { value: path })));
  });
  return { node: h("span", { class: "grow" }, input, list), input, value: () => input.value.trim() };
}

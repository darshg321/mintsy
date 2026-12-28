// The search field. Whatever has a name is found here: parts, nets, pins, problems, settings, tools and every command.
import { $, h } from "/dom.js";
import { hits } from "/glance.js";

const MOST = 60;

export function setupFind({ commands, tools, go }) {
  const field = $("find");
  const list = $("hits");
  let found = [];
  let at = 0;

  function draw() {
    const open = document.activeElement === field && found.length > 0;
    list.hidden = !open;
    field.setAttribute("aria-expanded", String(open));
    list.replaceChildren(...found.map((hit, index) =>
      h("li", { id: `hit-${index}`, role: "option", "aria-selected": String(index === at), onpointerdown: (event) => event.preventDefault(), onclick: () => choose(hit) },
        h("strong", {}, hit.title), h("span", { class: "dim" }, hit.about), h("small", { class: "dim" }, hit.kind))));
    if (open) field.setAttribute("aria-activedescendant", `hit-${at}`);
    else field.removeAttribute("aria-activedescendant");
  }
  function search() {
    found = hits(field.value, commands, tools()).slice(0, MOST);
    at = 0;
    draw();
    if (!field.value && !list.hidden) list.scrollTop = 0;
  }
  function choose(hit) {
    if (!hit) return;
    field.value = "";
    field.blur();
    found = [];
    draw();
    go(hit.go);
  }
  field.addEventListener("input", search);
  field.addEventListener("focus", search);
  field.addEventListener("blur", draw);
  field.addEventListener("keydown", (event) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (step && found.length) {
      event.preventDefault();
      at = (at + step + found.length) % found.length;
      draw();
      list.children[at]?.scrollIntoView({ block: "nearest" });
    } else if (event.key === "Enter") {
      event.preventDefault();
      choose(found[at]);
    } else if (event.key === "Escape") {
      event.stopPropagation();
      field.value = "";
      field.blur();
    }
  });
  addEventListener("keydown", (event) => {
    if (event.key !== "/" || event.ctrlKey || event.metaKey || /^(input|select|textarea)$/i.test(document.activeElement?.tagName ?? "")) return;
    event.preventDefault();
    field.focus();
  });
}

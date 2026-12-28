// Without a board: where to get one from.
import { $, call, get, h } from "/dom.js";
import { live } from "/live.js";
import { pathField } from "/paths.js";

const USEFUL = /\.(kicad_(pro|sch|pcb)|toml|net|bin|hex|elf|uf2)$/i;

/** `alone`: there is no board to go back to. */
export async function startView(show, alone = false) {
  for (const id of ["board", "foot"]) $(id).hidden = show;
  $("tool").hidden = show || !$("tool").childElementCount;
  $("start").hidden = !show;
  if (!show) return;
  const trouble = h("p", { class: "error", role: "alert", hidden: true });
  const field = pathField({ label: "KiCad project", placeholder: "Folder or file of a KiCad project", boards: true });
  const button = h("button", { class: "primary" }, "Load");
  const form = h("form", { class: "line" }, field.node, button);
  const recent = h("ul", { class: "recent" });
  const busy = (text) => {
    button.disabled = !!text;
    button.textContent = text || "Load";
  };
  const fail = (message) => {
    trouble.textContent = message;
    trouble.hidden = !message;
  };
  /** When it has worked, the board comes with the next event. */
  async function load(board, more = {}) {
    fail("");
    ask.hidden = true;
    busy("Loading");
    try {
      await call("load", { board, ...more });
    } catch (error) {
      if (/^no project yet/.test(error.message)) askFor(board);
      else fail(error.message);
    }
    busy("");
  }
  /** Where everything about a board is kept is for the user to say, before anything is written. */
  const ask = h("form", { class: "line", id: "project", hidden: true });
  function askFor(board) {
    const folder = pathField({ label: "Folder for this board", placeholder: "New or empty; in another one a new folder is made" });
    const known = async () => {
      const { folder: exact, is_new: isNew } = await call("project plan", { board, folder: folder.value() });
      if (!isNew || confirm(`Everything about this board will be kept in ${exact}`)) await load(board, { project: folder.value() });
    };
    ask.onsubmit = (event) => {
      event.preventDefault();
      known().catch((error) => fail(error.message));
    };
    ask.replaceChildren(folder.node, h("button", { class: "primary" }, "Keep it there"),
      h("button", { type: "button", onclick: () => load(board, { temporary: true }) }, "Only look, keep nothing"));
    ask.hidden = false;
    folder.input.focus();
  }
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    load(field.value());
  });
  async function drop(event) {
    event.preventDefault();
    place.classList.remove("over");
    fail("");
    busy("Copying");
    try {
      const files = await dropped(event.dataTransfer);
      if (!files.length) throw new Error("There is no KiCad file in that.");
      const name = `${Date.now()}`;
      let folder = "";
      for (const { path, file } of files) {
        const response = await fetch(`/drop?${new URLSearchParams({ name, path })}`, { method: "POST", body: file });
        if (!response.ok) throw new Error(await response.text());
        folder = (await response.json()).folder;
      }
      await load(folder);
    } catch (error) {
      fail(error.message);
      busy("");
    }
  }
  const hint = h("p", { class: "dim" }, "KiCad 7 or later, nothing else is needed.");
  const place = h("div", { class: "drop", ondragover: (event) => { event.preventDefault(); place.classList.add("over"); }, ondragleave: () => place.classList.remove("over"), ondrop: drop },
    h("h2", {}, "Load a board"), form, ask, hint, trouble);
  $("start").replaceChildren(place, recent, alone ? "" : h("button", { onclick: () => startView(false) }, `Back to ${live.name}`));
  field.input.focus();
  const { boards = [], running = [], can_drop: canDrop } = await get("/start.json").catch(() => ({}));
  if (canDrop) hint.textContent = `Or drop its folder here. ${hint.textContent}`;
  const others = running.filter((other) => alone || other.name !== live.name);
  recent.replaceChildren(
    ...others.map((other) => h("li", {}, h("button", { class: "link", onclick: () => (other.here ? call("use", { name: other.name }) : (location.href = other.page)) }, other.name), h("span", { class: "dim" }, "running"))),
    ...boards.map(({ name, path }) => h("li", {}, h("button", { class: "link", onclick: () => load(path) }, name), h("span", { class: "dim" }, path))));
}
/** The files of a board out of what was dropped, folders included: [{path, file}]. */
async function dropped(data) {
  const found = [];
  async function walk(entry, before) {
    const path = `${before}${entry.name}`;
    if (entry.isFile) {
      if (USEFUL.test(entry.name)) found.push({ path, file: await new Promise((done, failed) => entry.file(done, failed)) });
    } else if (!entry.name.startsWith(".") && !/-backups$/.test(entry.name)) {
      const reader = entry.createReader();
      // it gives them in portions, an empty one at the end
      for (let some; (some = await new Promise((done, failed) => reader.readEntries(done, failed))).length; ) {
        for (const inner of some) await walk(inner, `${path}/`);
      }
    }
  }
  const entries = [...data.items].map((item) => item.webkitGetAsEntry?.()).filter(Boolean);
  for (const entry of entries) await walk(entry, "");
  return found;
}

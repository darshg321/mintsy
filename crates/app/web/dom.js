// What every part of the page needs: elements, and commands to boardsim.
const SVG = "http://www.w3.org/2000/svg";

export const $ = (id) => document.getElementById(id);

function fill(node, attributes, children) {
  for (const [key, value] of Object.entries(attributes)) {
    if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else if (value !== false && value !== null && value !== undefined) node.setAttribute(key, value === true ? "" : value);
  }
  node.append(...children.flat(3).filter((child) => child !== null && child !== undefined && child !== false));
  return node;
}
/** An element: h("td", {class: "number"}, "3.3 V", child) */
export const h = (tag, attributes = {}, ...children) => fill(document.createElement(tag), attributes, children);
/** The same for drawings. */
export const s = (tag, attributes = {}, ...children) => fill(document.createElementNS(SVG, tag), attributes, children);

/** Data for the page. Throws what boardsim says instead. */
export async function get(path) {
  const response = await fetch(path);
  if (!response.ok) throw new Error(await response.text());
  return response.json();
}
/** Carries out a command. Resolves to its result, or throws what it says. */
export async function call(command, given = {}) {
  let response;
  try {
    response = await fetch(`/api/${command.replaceAll(" ", "_")}`, { method: "POST", body: JSON.stringify(given) });
  } catch {
    throw new Error("boardsim is not answering");
  }
  if (!response.ok) throw new Error(await response.text());
  return response.json();
}

/** Trouble goes to the line on top. */
export function notice(text) {
  $("notice-text").textContent = text ?? "";
  $("notice").hidden = !text;
}
/** A command given by a button. `null` when it did not work. */
export async function act(command, given) {
  try {
    const result = await call(command, given);
    notice(null);
    return result;
  } catch (error) {
    notice(error.message);
    return null;
  }
}

const turns = new Map();
/** Commands about one part keep their order: a finger may be up again before the answer to its going down has come. */
export function inTurn(part, command, given) {
  const next = (turns.get(part) ?? Promise.resolve()).then(() => act(command, given));
  turns.set(part, next);
  return next;
}

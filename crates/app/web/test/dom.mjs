// As much of a browser's document as the page uses, for tests without a browser.
class ClassList {
  constructor(node) { this.node = node; }
  get names() { return new Set((this.node.getAttribute("class") ?? "").split(/\s+/).filter(Boolean)); }
  write(names) { this.node.setAttribute("class", [...names].join(" ")); }
  contains(name) { return this.names.has(name); }
  add(name) { this.write(this.names.add(name)); }
  remove(name) { const names = this.names; names.delete(name); this.write(names); }
  toggle(name, on = !this.contains(name)) { on ? this.add(name) : this.remove(name); return on; }
  replace(old, name) { this.remove(old); this.add(name); }
}

export class Node extends EventTarget {
  constructor(tag) {
    super();
    Object.assign(this, { tagName: tag, attributes: new Map(), childNodes: [], parentElement: null, clientWidth: 800, clientHeight: 100, scrollTop: 0, scrollHeight: 100, checked: false });
    this.classList = new ClassList(this);
    this.style = { setProperty() {}, getPropertyValue: () => "" };
    this.dataset = new Proxy({}, { get: (_, key) => this.getAttribute(`data-${String(key).replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`)}`) ?? undefined });
  }
  get id() { return this.getAttribute("id"); }
  getAttribute(name) { return this.attributes.get(name) ?? null; }
  setAttribute(name, value) { this.attributes.set(name, String(value)); }
  removeAttribute(name) { this.attributes.delete(name); }
  get children() { return this.childNodes.filter((node) => node instanceof Node); }
  get childElementCount() { return this.children.length; }
  get firstChild() { return this.childNodes[0] ?? null; }
  adopt(items) {
    return items.map((item) => {
      if (!(item instanceof Node)) return String(item);
      item.remove();
      item.parentElement = this;
      return item;
    });
  }
  append(...items) { this.childNodes.push(...this.adopt(items)); }
  prepend(...items) { this.childNodes.unshift(...this.adopt(items)); }
  replaceChildren(...items) {
    this.children.forEach((child) => (child.parentElement = null));
    this.childNodes = [];
    this.append(...items);
  }
  remove() {
    if (this.parentElement) this.parentElement.childNodes = this.parentElement.childNodes.filter((node) => node !== this);
    this.parentElement = null;
  }
  get textContent() { return this.childNodes.map((node) => (node instanceof Node ? node.textContent : node)).join(""); }
  set textContent(text) { this.replaceChildren(...(text === "" ? [] : [String(text)])); }
  set innerHTML(markup) { this.replaceChildren(...parse(markup)); }
  get className() { return this.getAttribute("class") ?? ""; }
  set className(value) { this.setAttribute("class", value); }
  get value() { return this.own ?? this.getAttribute("value") ?? (this.tagName === "select" ? this.children[0]?.value : "") ?? ""; }
  set value(value) { this.own = String(value); }
  all() { return this.children.flatMap((child) => [child, ...child.all()]); }
  contains(other) { return other === this || this.all().includes(other); }
  matches(selector) {
    if (selector.startsWith("#")) return this.id === selector.slice(1);
    if (selector.startsWith(".")) return this.classList.contains(selector.slice(1));
    if (selector.startsWith("[")) return this.attributes.has(selector.slice(1, -1).split("=")[0]);
    return this.tagName === selector;
  }
  querySelector(selector) { return this.all().find((node) => node.matches(selector)) ?? null; }
  querySelectorAll(selector) { return this.all().filter((node) => node.matches(selector)); }
  getScreenCTM() { return { a: 1, d: 1, e: 0, f: 0 }; }
  getBoundingClientRect() { return { left: 0, top: 0, width: this.clientWidth, height: this.clientHeight }; }
  getContext() { return new Proxy({}, { get: (own, key) => own[key] ?? (key === "measureText" ? () => ({ width: 10 }) : () => {}), set: (own, key, value) => { own[key] = value; return true; } }); }
  reset() { this.all().filter((node) => node.tagName === "input").forEach((input) => (input.value = "")); }
  fire(kind) { this.dispatchEvent(new Event(kind, { cancelable: true })); }
  focus() { globalThis.document.activeElement = this; } blur() { globalThis.document.activeElement = globalThis.document.body; } setPointerCapture() {} hasPointerCapture() { return false; } scrollIntoView() {}
}
for (const name of ["hidden", "disabled", "open"]) {
  Object.defineProperty(Node.prototype, name, { get() { return this.attributes.has(name); }, set(on) { on ? this.setAttribute(name, "") : this.removeAttribute(name); } });
}
for (const name of ["href", "src", "placeholder", "title", "type", "width", "height", "required"]) {
  Object.defineProperty(Node.prototype, name, {
    get() { return this.getAttribute(name) ?? ""; },
    set(value) {
      this.setAttribute(name, value);
      if (name === "src") setTimeout(() => this.fire("load")); // pictures arrive later
    },
  });
}

const EMPTY = new Set(["meta", "link", "input", "img", "br", "circle", "path"]);
export function parse(markup) {
  const root = new Node("root");
  let at = root;
  for (const [, close, tag, attributes, self, text] of markup.matchAll(/<(\/?)([a-z][a-z0-9]*)((?:\s+[a-zA-Z-]+(?:=(?:"[^"]*"|'[^']*'))?)*)\s*(\/?)>|([^<]+)/gi)) {
    if (text !== undefined) at.append(...(text.trim() ? [text] : []));
    else if (close) at = at.parentElement ?? root;
    else {
      const node = new Node(tag.toLowerCase());
      for (const [, name, value] of attributes.matchAll(/([a-zA-Z-]+)(?:=["']([^"']*)["'])?/g)) node.setAttribute(name, value ?? "");
      at.append(node);
      if (!self && !EMPTY.has(node.tagName)) at = node;
    }
  }
  return root.children;
}

/** A page's document and what else its scripts expect of a window. */
export function open(html) {
  const document = new Node("document");
  document.append(...parse(html.replace(/<!doctype html>/i, "")));
  document.getElementById = (id) => document.all().find((node) => node.id === id) ?? null;
  document.createElement = (tag) => new Node(tag);
  document.createElementNS = (_, tag) => new Node(tag);
  document.documentElement = document.children[0];
  document.body = document.querySelector("body");
  document.activeElement = document.body;
  document.hidden = false;
  document.title = "";
  Object.assign(globalThis, {
    document, window: globalThis, devicePixelRatio: 1, addEventListener() {},
    getComputedStyle: () => ({ getPropertyValue: () => "#000" }),
    matchMedia: () => ({ matches: false, addEventListener() {} }),
    requestAnimationFrame: (action) => setTimeout(action, 1),
    createImageBitmap: async () => ({ width: 720, height: 576 }),
    Option: function (text, value) { const node = new Node("option"); node.textContent = text; node.setAttribute("value", value); return node; },
    IntersectionObserver: class { constructor(tell) { this.tell = tell; } observe() { this.tell([{ isIntersecting: true }]); } },
    ResizeObserver: class { observe() {} },
  });
  return document;
}

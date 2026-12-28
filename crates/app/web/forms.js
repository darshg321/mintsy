// A form for any command, made from the table of commands. Everything that has no panel of its own is reached this way.

/** What was typed, as the kind of value that the argument wants. An empty field is left out. */
export function read(arg, field) {
  if (arg.kind === "flag") return field.checked || undefined;
  const text = field.value.trim();
  if (!text) return undefined;
  if (arg.kind === "number" || arg.kind === "whole") return Number(text);
  if (arg.kind === "texts") return text.split(/\s*[\n,]\s*/).filter(Boolean);
  if (arg.kind === "table") return text.startsWith("{") ? JSON.parse(text) : Object.fromEntries(text.split(/\s*\n\s*|\s+/).map((line) => {
    const [key, ...rest] = line.split("=");
    const value = rest.join("=");
    return [key, value.includes(",") ? value.split(",") : value];
  }));
  if (arg.kind === "any") {
    try {
      return JSON.parse(text);
    } catch {
      return text;
    }
  }
  return text;
}

export function makeForm({ h, call }, command, names) {
  const list = (id, values) => h("datalist", { id }, ...values.map((value) => h("option", { value })));
  const suggest = { net: "form-nets", nets: "form-nets", at: "form-nets", against: "form-nets", part: "form-parts", processor: "form-parts" };
  const field = (arg) => {
    const own = { "aria-label": arg.name, required: arg.needed };
    if (arg.kind === "flag") return h("input", { type: "checkbox", "aria-label": arg.name });
    if (arg.choices) return h("select", own, ...arg.choices.map((choice) => h("option", { value: choice }, choice)));
    if (arg.kind === "table") return h("textarea", { ...own, rows: 3, placeholder: "NAME=VALUE, one per line" });
    return h("input", { ...own, list: suggest[arg.name], autocomplete: "off", spellcheck: "false", placeholder: arg.kind === "texts" ? "several with commas" : "" });
  };
  const fields = command.args.map((arg) => ({ arg, field: field(arg) }));
  const result = h("pre", { id: "result", hidden: true });
  const picture = h("img", { id: "picture", alt: "Result", hidden: true });
  const button = h("button", { class: "primary" }, fields.length ? "Do it" : "Again");
  const form = h("form", { id: "command-form" }, ...fields.map(({ arg, field }) =>
    h("label", {}, h("span", {}, arg.name, arg.needed ? "" : h("span", { class: "dim" }, " optional")), field, h("small", { class: "dim" }, arg.about))), button);
  async function submit(event) {
    event?.preventDefault();
    button.disabled = true;
    result.hidden = false;
    result.textContent = "…";
    picture.hidden = true;
    try {
      const given = Object.fromEntries(fields.map(({ arg, field }) => [arg.name, read(arg, field)]).filter(([, value]) => value !== undefined));
      const answer = await call(command.name, given);
      if (answer.png_base64) {
        picture.src = `data:image/png;base64,${answer.png_base64}`;
        picture.hidden = false;
        delete answer.png_base64;
      }
      result.textContent = JSON.stringify(answer, null, 2);
    } catch (error) {
      result.textContent = error.message;
    }
    button.disabled = false;
  }
  form.addEventListener("submit", submit);
  // a question without arguments is asked at once; what changes the board waits for a click
  if (!fields.some(({ arg }) => arg.needed) && /^(What|List|How|Everything|Serial ports|USB)/.test(command.about)) submit();
  return [h("header", {}, h("h2", {}, command.name)), h("p", { class: "dim" }, command.about), form, picture, result, list("form-parts", names.parts), list("form-nets", names.nets)];
}

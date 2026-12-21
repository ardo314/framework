import type { Field, ValueType, World } from "@framework/world-sdk";
import { formatComponent, formatValue, parseComponent, parseValue, TEXT_LIMIT } from "./values.js";

type Input = HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement;
type FieldControl = { field: Field; input: Input; string: boolean; choice: boolean };
const specialNumber = (value: unknown): value is number => typeof value === "number" && (Object.is(value, -0) || !Number.isFinite(value));

/** Edit the same lossless draft used by the existing revision-checked save. */
export class FieldEditor {
  #world: World | undefined;
  #type: string | undefined;
  #controls: FieldControl[] = [];
  #invalid = new Map<string, string>();
  #enabled = false;
  #object: Record<string, unknown> | undefined;
  constructor(private root: HTMLElement, private status: HTMLElement, private json: HTMLTextAreaElement, private changed: () => void) {}

  get invalid(): boolean { return this.#invalid.size > 0; }
  bind(world?: World, type?: string): void {
    this.#world = world; this.#type = type; this.#controls = []; this.root.replaceChildren(); this.#invalid.clear();
    if (world && type) for (const field of world.schemas.component(type)) this.#add(world, field);
    this.sync();
  }
  #add(world: World, field: Field): void {
    let shape: ValueType = field.value, choices: string[] | undefined;
    for (let depth = 0; shape.kind === "named" && depth < 32; depth++) {
      const definition = world.schemas.definition(shape.value);
      if (definition.kind === "alias") shape = definition.value;
      else { if (definition.kind === "enum") choices = definition.cases; break; }
    }
    const string = shape.kind === "primitive" && ["u64", "s64", "string", "entity-ref", "blob"].includes(shape.value)
      || shape.kind === "list" && shape.value.kind === "primitive" && shape.value.value === "u8";
    if (shape.kind === "primitive" && shape.value === "bool") choices = ["false", "true"];
    const label = document.createElement("label"), name = document.createElement("span");
    name.textContent = field.name; label.append(name);
    let input: Input;
    if (choices) {
      const select = document.createElement("select");
      select.append(new Option("Choose a value", ""));
      for (const choice of choices) select.append(new Option(choice, JSON.stringify(shape.kind === "primitive" && shape.value === "bool" ? choice === "true" : choice)));
      input = select;
    } else if (shape.kind === "primitive" && shape.value === "string") {
      const text = document.createElement("textarea"); text.rows = 2; text.maxLength = TEXT_LIMIT; input = text;
    } else if (shape.kind === "primitive" || string) {
      const text = document.createElement("input"); text.type = "text"; text.maxLength = TEXT_LIMIT; input = text;
    } else {
      const text = document.createElement("textarea"); text.rows = 3; text.maxLength = TEXT_LIMIT; text.spellcheck = false; input = text;
    }
    input.dataset.field = field.name; label.append(input);
    const hint = document.createElement("small"); hint.textContent = shape.kind === "primitive" ? shape.value : shape.kind === "named" ? shape.value : shape.kind + (string ? " · hex" : " · JSON"); label.append(hint);
    const control = { field, input, string, choice: !!choices }; this.#controls.push(control); this.root.append(label);
    input.oninput = () => this.#edit(control);
  }
  #edit(control: FieldControl): void {
    if (!this.#enabled || !this.#world || !this.#object) return;
    const { field, input, string, choice } = control;
    try {
      const text = string && !choice ? JSON.stringify(input.value) : input.value;
      const typed = parseValue(this.#world, field.value, text);
      const next = { ...this.#object, [field.name]: JSON.parse(formatValue(this.#world, field.value, typed)) };
      const json = JSON.stringify(next, (_key, value: unknown) => {
        if (specialNumber(value)) throw new Error('Use quoted special float values in the component JSON, such as "-0" or "Infinity".');
        return value;
      }, 2);
      if (json.length > TEXT_LIMIT) throw new Error("Component exceeds the editor text limit.");
      this.#object = next; this.json.value = json; this.#invalid.delete(field.name);
    } catch (error) { this.#invalid.set(field.name, error instanceof Error ? error.message : String(error)); }
    this.#update(); this.changed();
  }
  sync(): void {
    this.#invalid.clear(); this.#object = undefined;
    try {
      let special = false;
      let value: unknown = JSON.parse(this.json.value, (_key, value: unknown) => { if (specialNumber(value)) special = true; return value; });
      // Canonicalize valid raw drafts containing bare special numbers before a
      // subsequent field edit serializes them. Ordinary JSON uses the fast path.
      if (special && this.#world && this.#type) {
        try { value = JSON.parse(formatComponent(this.#world, this.#type, parseComponent(this.#world, this.#type, this.json.value))); }
        catch { /* An incomplete draft can still be corrected in the JSON editor. */ }
      }
      if (value !== null && typeof value === "object" && !Array.isArray(value)) this.#object = value as Record<string, unknown>;
    } catch { /* The raw JSON editor retains invalid text until corrected. */ }
    for (const { field, input, string, choice } of this.#controls) {
      const value = this.#object?.[field.name];
      input.value = value === undefined ? "" : string && !choice && typeof value === "string" ? value : JSON.stringify(value, (_key, value: unknown) => specialNumber(value) ? Object.is(value, -0) ? "-0" : String(value) : value, choice ? 0 : 2);
    }
    this.#update();
  }
  enable(enabled: boolean): void { this.#enabled = enabled; this.#update(); }
  #update(): void {
    for (const { field, input } of this.#controls) {
      input.disabled = !this.#enabled || !this.#object;
      input.setAttribute("aria-invalid", String(this.#invalid.has(field.name)));
    }
    this.status.textContent = [...this.#invalid].map(([name, error]) => `${name}: ${error}`).join(" · ");
    if (!this.status.textContent && this.#controls.length && !this.#object) this.status.textContent = "Correct the component JSON to edit individual fields.";
  }
}

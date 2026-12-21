/** Live discovery may suggest an initial ID, but must never take over an editor. */
export class EntityDraft {
  #input: HTMLInputElement;
  #owned = false;
  constructor(input: HTMLInputElement) {
    this.#input = input;
    const own = (): void => { this.#owned = true; };
    input.addEventListener("focus", own); input.addEventListener("input", own);
  }
  reset(): void {
    this.#input.value = "";
    this.#owned = document.activeElement === this.#input;
  }
  select(id: bigint | undefined): void { this.#input.value = id === undefined ? "" : id.toString(); this.#owned = true; }
  suggest(id: bigint | undefined): boolean {
    if (this.#owned || this.#input.value || id === undefined) return false;
    this.#input.value = id.toString(); return true;
  }
}

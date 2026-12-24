// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

import { KEYS } from "./panel-actions";

const menu = readFileSync(new URL("../src-tauri/src/menu.rs", import.meta.url), "utf8");

/** An accelerator of Tauri as a keycap draws it, such as `CmdOrCtrl+Alt+C` as `⌥⌘C`. */
function keycap(accelerator: string): string {
  const parts = accelerator.split("+");
  const symbol = (modifier: string, drawn: string): string => (parts.includes(modifier) ? drawn : "");
  return `${symbol("Alt", "⌥")}${symbol("Shift", "⇧")}⌘${parts.at(-1) ?? ""}`;
}

describe("the keycaps of the Actions panel", () => {
  it("are the key equivalents of the native menu", () => {
    const table = menu.slice(menu.indexOf("fn accelerator("), menu.indexOf("fn of(event"));
    const keys = Object.fromEntries(
      [...table.matchAll(/Self::(\w+) => Some\("([^"]+)"\)/g)].map(([, name = "", accelerator = ""]) => [
        name.replaceAll(/(?<=[a-z])[A-Z]/g, "-$&").toLowerCase(),
        keycap(accelerator),
      ]),
    );
    // The panel is what ⌘K opens, so it has no entry for itself.
    delete keys.actions;

    expect(keys).toEqual(KEYS);
  });
});

// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

/** How much `selector` gives way when its line is too short, from the `flex` shorthand of its first rule. */
function shrink(selector: string): number {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const body = new RegExp(`(?:^|\\})\\s*${escaped}\\s*\\{([^}]*)\\}`, "m").exec(css)?.[1] ?? "";
  return Number(/flex:\s*\d+\s+(\d+)\s+auto\s*;/.exec(body)?.[1] ?? Number.NaN);
}

// jsdom lays nothing out: a long command squeezed the Worktree of its line to 0 px in WebKit.
describe("a line of Needs you too short for its command", () => {
  it("has the command give way long before the Worktree does", () => {
    expect(shrink(".needs-line .item-where")).toBe(1);
    // At 100 times as much, WebKit still took 1 px from the Worktree, which drew an ellipsis.
    expect(shrink(".needs-line .item-main")).toBeGreaterThanOrEqual(10_000);
  });
});

// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

/** Every declaration of the rules that have exactly this selector, in the order of the stylesheet. */
function rule(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const found = [...css.matchAll(new RegExp(`(?:^|\\n)${escaped}\\s*\\{([^}]*)\\}`, "g"))];
  expect(found, `a rule for ${selector}`).not.toHaveLength(0);
  return found.map((match) => match[1] ?? "").join("");
}

describe("the top of the sidebar", () => {
  it("is a strip tall enough to clear the traffic lights, which the first entry starts below", () => {
    const height = /height:\s*(\d+)px/.exec(rule(".drag-strip"));

    // The native traffic lights end near 32px from the top of the window.
    expect(Number(height?.[1])).toBeGreaterThanOrEqual(40);
  });

  // An entry that takes the keyboard focus is scrolled to the edge of the box that scrolls. A strip laid over that box
  // hid it, so the strip stands above the box, which alone scrolls. `Sidebar.test.tsx` holds what is in which.
  it("stands above the box that scrolls, and never over it", () => {
    expect(rule(".sidebar")).toMatch(/overflow:\s*hidden\s*;/);
    expect(rule(".sidebar-scroll")).toMatch(/overflow:\s*auto\s*;/);
    expect(rule(".sidebar-scroll")).toMatch(/min-height:\s*0\s*;/);
    expect(rule(".drag-strip")).toMatch(/flex:\s*none\s*;/);
    expect(rule(".drag-strip")).not.toMatch(/position:/);
  });

  it("leaves no padding above the strip, so that it starts at the top edge of the window", () => {
    expect(rule(".sidebar")).toMatch(/padding:\s*0 8px 8px/);
  });
});

// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");

/** Every rule of the stylesheet, as its selectors and its declarations. */
const rules = [...css.matchAll(/([^{}@]+)\{([^{}]*)\}/g)].map((match) => ({
  selectors: (match[1] ?? "").split(",").map((selector) => selector.trim()),
  body: match[2] ?? "",
}));

/** The declarations of every rule that lists `selector`, in order. */
function declarations(selector: string): string {
  return rules
    .filter((rule) => rule.selectors.includes(selector))
    .map((rule) => rule.body)
    .join("\n");
}

/** The selectors of the rules whose declarations match `pattern`. */
function selectorsDeclaring(pattern: RegExp): string[] {
  return rules.filter((rule) => pattern.test(rule.body)).flatMap((rule) => rule.selectors);
}

// jsdom loads no stylesheet, so the look of the focus and of a selection is read from the CSS text.
describe("the focus ring", () => {
  it("is drawn in lime around anything the keyboard focuses, edged so that it holds 3:1", () => {
    const ring = declarations(":focus-visible");
    expect(ring).toMatch(/outline:\s*2px solid var\(--focus\);/);
    expect(ring).toMatch(/outline-offset:\s*1px;/);
    expect(ring).toMatch(/box-shadow:\s*0 0 0 1px var\(--focus-edge\);/);
  });

  it("is drawn for nothing else than the keyboard focus", () => {
    expect(selectorsDeclaring(/var\(--focus(-edge)?\)/)).toEqual([":focus-visible"]);
  });

  it("is replaced by no other ring and removed from nothing", () => {
    expect(selectorsDeclaring(/outline/)).toEqual([":focus-visible"]);
  });
});

describe("a selected row or entry", () => {
  it.each([
    [
      ".item:has(> .item-select)",
      '.item[data-selected="true"]',
      "--selected",
      /top:\s*6px;\s*bottom:\s*6px;/,
    ],
    [".row", '.row[aria-current="true"]', "--side-selected", /height:\s*16px;/],
  ])("of %s takes a tint and a bar on its left, in the marker", (base, picked, tint, extent) => {
    expect(declarations(picked)).toMatch(new RegExp(`background:\\s*var\\(${tint}\\);`));
    // The bar is placed in the row, which has to hold it.
    expect(declarations(base)).toMatch(/position:\s*relative;/);
    const bar = declarations(`${picked}::before`);
    expect(bar).toMatch(/content:\s*"";/);
    expect(bar).toMatch(/position:\s*absolute;/);
    expect(bar).toMatch(/left:\s*0;/);
    expect(bar).toMatch(/width:\s*3px;/);
    expect(bar).toMatch(/background:\s*var\(--marker\);/);
    expect(bar).toMatch(extent);
    expect(bar).not.toMatch(/display:\s*none|visibility|opacity/);
  });

  it("keeps a row where it is when it is picked, its room for the bar being there before", () => {
    expect(declarations(".item:has(> .item-select)")).toMatch(/padding:\s*6px 8px;/);
    expect(declarations(".item:has(> .item-select)")).toMatch(/margin:\s*0 -8px;/);
    for (const selector of ['.item[data-selected="true"]', '.row[aria-current="true"]']) {
      expect(declarations(selector), selector).not.toMatch(/padding|margin|border/);
    }
  });
});

describe("the lime of the brand", () => {
  it("fills a button, the keycap of one or the track of a switch, never a larger area", () => {
    expect(selectorsDeclaring(/background[^;]*:\s*var\(--(brand-lime|focus|switch-on)/)).toEqual([
      ".button.action-bar-run kbd",
      ".actions-panel kbd.actions-enter",
      ".switch:checked",
      ".button.brand",
    ]);
  });

  it("colours no text, so none is ever read in lime on a light background", () => {
    expect(selectorsDeclaring(/(?:^|[;\s])color:\s*var\(--(brand-lime|focus|switch-on)/)).toEqual([]);
  });
});

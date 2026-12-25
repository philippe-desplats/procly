// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

/** Every declaration of the rules whose selector ends on the class `name`, in the order of the stylesheet. */
function declarations(sheet: string, name: string): [property: string, value: string][] {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const target = new RegExp(`${escaped}(?![\\w-])[^\\s>+~]*$`);
  return [...sheet.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}@]+)\{([^{}]*)\}/g)]
    .filter((found) => (found[1] ?? "").split(",").some((member) => target.test(member.trim())))
    .flatMap((found) => (found[2] ?? "").split(";"))
    .flatMap((line): [string, string][] => {
      const colon = line.indexOf(":");
      return colon < 0 ? [] : [[line.slice(0, colon).trim(), line.slice(colon + 1).trim()]];
    });
}

/** The stacking levels declared for the class `name`, the one that holds last. */
function levels(sheet: string, name: string): number[] {
  return declarations(sheet, name)
    .filter(([property]) => property === "z-index")
    .map(([, value]) => Number(value));
}

/**
 * The declarations that would lay the drag strip and the box of the entries over one another: a box pulled up or taken
 * out of the column, or a strip that gives back the room under it.
 */
function overlapping(sheet: string): string[] {
  const zero = (value: string | undefined): boolean => value === "0" || value === "0px";
  const leavesTheColumn = (property: string, value: string): boolean =>
    property === "translate" ||
    property === "transform" ||
    (property === "position" && value !== "relative" && value !== "static");
  const box = declarations(sheet, ".sidebar-scroll").filter(([property, value]) =>
    /^(top|margin-top|(margin|inset)(-block)?(-start)?)$/.test(property)
      ? !zero(value.split(/\s+/)[0])
      : leavesTheColumn(property, value),
  );
  const strip = declarations(sheet, ".drag-strip").filter(([property, value]) => {
    const values = value.split(/\s+/);
    switch (property) {
      case "margin":
        return !zero(values[2] ?? values[0]);
      case "margin-block":
        return !zero(values[1] ?? values[0]);
      case "margin-bottom":
      case "margin-block-end":
        return !zero(value);
      default:
        return leavesTheColumn(property, value);
    }
  });
  return [...box, ...strip].map(([property, value]) => `${property}: ${value}`);
}

describe("the top of the sidebar", () => {
  it("is a strip tall enough to clear the traffic lights, which the first entry starts below", () => {
    const height = declarations(css, ".drag-strip").find(([property]) => property === "height")?.[1];

    // The native traffic lights end near 32px from the top of the window.
    expect(Number.parseInt(height ?? "", 10)).toBeGreaterThanOrEqual(40);
  });

  // An entry that takes the keyboard focus is scrolled to the edge of the box that scrolls. A strip laid over that box
  // hid it, so the box stands under the strip and alone scrolls. `Sidebar.test.tsx` holds what is in which.
  it("stays at the top of the sidebar when the list of Worktrees scrolls, since only the box under it does", () => {
    const only = (name: string, property: string): string | undefined =>
      declarations(css, name)
        .filter(([declared]) => declared === property)
        .at(-1)?.[1];

    expect(only(".sidebar", "overflow")).toBe("hidden");
    expect(only(".sidebar-scroll", "overflow")).toBe("auto");
    expect(only(".sidebar-scroll", "min-height")).toBe("0");
    expect(only(".drag-strip", "flex")).toBe("none");
  });

  // A row is positioned, to hold the bar of its selection, and comes after the strip: without a level of its own the
  // strip would be painted under any row that reached it, which then takes the clicks and the drag of the window.
  it("stacks above the rows under it", () => {
    expect(levels(css, ".drag-strip").at(-1)).toBeGreaterThanOrEqual(1);
    expect(levels(css, ".row")).toEqual([]);
    expect(levels(css, ".sidebar-scroll")).toEqual([]);
  });

  it("is never covered by the box of the entries", () => {
    expect(overlapping(css)).toEqual([]);
  });

  // 1 case for each way to write what the test above refuses.
  it.each([
    ".sidebar-scroll { margin-top: -52px }",
    ".sidebar-scroll { margin: -52px -8px 0 }",
    ".sidebar-scroll { margin-block: -52px 0 }",
    ".sidebar-scroll { margin-block-start: -52px }",
    ".sidebar > .sidebar-scroll { margin-top: -52px }",
    "@media (min-width: 1px) { .sidebar-scroll { margin-top: -52px } }",
    ".sidebar-scroll { position: relative; top: -52px }",
    ".sidebar-scroll { inset: -52px 0 0 }",
    ".sidebar-scroll { inset-block-start: -52px }",
    ".sidebar-scroll { position: absolute }",
    ".sidebar-scroll { translate: 0 -52px }",
    ".sidebar-scroll { transform: translateY(-52px) }",
    ".drag-strip { margin-bottom: -52px }",
    ".drag-strip { margin: 0 -8px -52px }",
    ".drag-strip { margin-block: 0 -52px }",
    ".drag-strip { margin-block-end: -52px }",
    ".drag-strip { position: absolute }",
    ".drag-strip { transform: translateY(52px) }",
  ])("would be, with %s", (rule) => {
    expect(overlapping(`${css}\n${rule}\n`)).not.toEqual([]);
  });

  it("leaves no padding above the strip, so that it starts at the top edge of the window", () => {
    const padding = declarations(css, ".sidebar").filter(([property]) => property.startsWith("padding"));

    expect(padding).toEqual([["padding", "0 8px 8px"]]);
  });
});

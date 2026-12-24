// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

/** The declarations of the first rule whose selector, or one of the selectors of its list, is exactly `selector`. */
function declarations(selector: string): string {
  for (const [, selectors = "", body = ""] of css.matchAll(/([^{}]+)\{([^}]*)\}/g)) {
    // A comment sits in front of the first selector of a rule.
    const list = selectors.replace(/\/\*[\s\S]*?\*\//g, "").split(",");
    if (list.some((one) => one.trim() === selector)) {
      return body;
    }
  }
  return "";
}

/** The value of `property` among `body`, `undefined` when it is not declared. */
function value(body: string, property: string): string | undefined {
  return new RegExp(`(?:^|[\\s;])${property}:\\s*([^;]+);`).exec(body)?.[1]?.trim();
}

const px = (text: string | undefined): number => {
  const found = /^(\d+(?:\.\d+)?)px$/.exec(text ?? "");
  return found?.[1] === undefined ? Number.NaN : Number(found[1]);
};

/**
 * What the window really draws, measured in WebKit, its engine. jsdom lays nothing out, so these stand in for the width
 * of the content the stylesheet has to make room for.
 */
const MEASURED = {
  openInEditor: 133,
  openInTerminal: 149.1,
  release: 79.7,
  updatedAt: 110.8,
  refresh: 68.5,
  /** A path of some 45 characters in the small monospace face, with its icon. */
  path: 340,
  /** "Main worktree" in the small size, the widest thing that sits beside the name of a folder. */
  legend: 80,
  /** "Overview" in the title size. */
  overview: 75,
  /**
   * What a scrollbar takes from the column where the system always shows it. The screen of a Worktree loses 2, one for
   * its pane and one for the page.
   */
  scrollbar: 17,
};

/**
 * The name of a folder in the title size, a little wider than `acme-web`, which the 164 px title column of the
 * previous layout cut at 1280 px together with its legend.
 */
const NAME = 90;

/** The widths the center column takes beside the sidebar: at 1280 px, at the 1100 px of a new window, and at 960 px. */
const COLUMN = { at1280: 1044, at1100: 864, narrowest: 724 };

interface Item {
  name: string;
  /** The width it asks for, which is what decides whether it fits on the line. */
  size: number;
  /** The least it can be squeezed to without something leaving the column or being cut. */
  least: number;
}

/** The width the controls ask for: when the answer was read, and Refresh. */
const CONTROLS = MEASURED.updatedAt + 8 + MEASURED.refresh;

/**
 * How the filter and the controls stand on a title line, as one group: it asks for its basis, never under its field at
 * its narrowest beside the controls.
 */
function filterAndControls(): Item {
  const group = declarations(".title-bar .title-end");
  const basis = px((value(group, "flex") ?? "").split(/\s+/)[2]);
  const field = px(value(declarations(".title-end .filter-field"), "min-width"));
  const least = field + px(value(group, "gap")) + CONTROLS;
  return { name: "filter and controls", size: Math.max(basis, least), least };
}

/** Puts the items on lines in turn, one that does not fit starting the next one. A `null` gap means no wrapping. */
function broken(items: Item[], inner: number, gap: number | null): Item[][] {
  const lines: Item[][] = [[]];
  for (const item of items) {
    const line = lines.at(-1) ?? [];
    const taken = line.reduce((sum, one) => sum + one.size + (gap ?? 0), 0);
    if (gap !== null && line.length > 0 && taken + item.size > inner) {
      lines.push([item]);
    } else {
      line.push(item);
    }
  }
  return lines;
}

/**
 * Lays the title line of a Worktree out the way a wrapping flex line does: the items go on a line in turn, and an item
 * that does not fit starts the next one. Returns the lines of items, what overflows the column, and the width the
 * title gets on its own line.
 */
function layOut(column: number): { lines: Item[][]; overflow: string[]; titleWidth: number } {
  const bar = declarations(".title-bar");
  const [, right = "", , left = ""] = (value(bar, "padding") ?? "").split(/\s+/);
  const inner = column - px(left) - px(right);
  const wraps = value(bar, "flex-wrap") === "wrap";
  const gaps = (value(bar, "gap") ?? "").split(/\s+/);
  const gap = px(gaps[1] ?? gaps[0]);
  const groupGap = px(value(declarations(".title-actions"), "gap"));
  const block = (value(declarations(".title-block"), "flex") ?? "").split(/\s+/);
  // A basis of auto is the width of its words: the name, the gap of its line and the legend. The path under it adds
  // nothing, it is given no width of its own.
  const words = NAME + px(value(declarations(".title-line"), "gap")) + MEASURED.legend;
  const shrinks = block[1] !== "0";
  const group = (name: string, sizes: number[]): Item => {
    const size = sizes.reduce((sum, one) => sum + one, 0) + groupGap * (sizes.length - 1);
    return { name, size, least: Math.max(...sizes) };
  };
  // The title of a Worktree asks for a width of its own on top of its words, which its facts are read in.
  const least = /min\(100%, (\d+)px\)/.exec(
    value(declarations(".worktree-bar .title-block"), "min-width") ?? "",
  );
  const asked = block[2] === "auto" ? words : px(block[2]);
  const items: Item[] = [
    {
      name: "title",
      size: Math.max(asked, Math.min(inner, Number(least?.[1] ?? 0))),
      least: shrinks ? 0 : words,
    },
    group("actions", [MEASURED.openInEditor, MEASURED.openInTerminal, MEASURED.release]),
    filterAndControls(),
  ];
  const lines = broken(items, inner, wraps ? gap : null);
  const overflow = lines
    .filter((line) => line.reduce((sum, one) => sum + one.size + gap, -gap) > inner)
    .flatMap((line) =>
      // The items of a crowded line give up width down to their least, and what cannot is what leaves the column.
      line.reduce((sum, one) => sum + one.least + gap, -gap) > inner ? line.map((one) => one.name) : [],
    );
  const own = lines.find((line) => line.some((one) => one.name === "title")) ?? [];
  const others = own.filter((one) => one.name !== "title").reduce((sum, one) => sum + one.size + gap, 0);
  // The title grows into what its line leaves, and never shrinks below its words.
  return { lines, overflow, titleWidth: Math.max(inner - others, shrinks ? 0 : words) };
}

describe("the title line of a screen", () => {
  // jsdom loads no stylesheet and lays nothing out, so the layout is read from the CSS text and worked out from it.
  it("wraps, and is as tall as the strip over the sidebar while it holds a single line", () => {
    const bar = declarations(".title-bar");
    expect(value(bar, "flex-wrap")).toBe("wrap");
    expect(value(bar, "height")).toBe("auto");
    expect(value(bar, "min-height")).toBe("52px");
  });

  // The buttons leave no room for the group on the first line, even at 1280 px.
  it.each([
    ["at 1280 px", COLUMN.at1280],
    ["at 1100 px", COLUMN.at1100],
  ])("shows the path whole %s, with the filter and the controls on a second line", (_, column) => {
    const { lines, overflow, titleWidth } = layOut(column);

    expect(lines.map((line) => line.map((item) => item.name))).toEqual([
      ["title", "actions"],
      ["filter and controls"],
    ]);
    expect(overflow).toEqual([]);
    expect(titleWidth).toBeGreaterThanOrEqual(MEASURED.path);
  });

  it.each([
    ["", 0],
    [", the scrollbars taking their share", 2 * MEASURED.scrollbar],
  ])("keeps everything under the title on one line at the narrowest window%s", (_, taken) => {
    const { lines, overflow, titleWidth } = layOut(COLUMN.narrowest - taken);

    expect(lines.map((line) => line.map((item) => item.name))).toEqual([
      ["title"],
      ["actions", "filter and controls"],
    ]);
    expect(overflow).toEqual([]);
    expect(titleWidth).toBeGreaterThanOrEqual(MEASURED.path);
  });

  it.each([
    ["at 1100 px", COLUMN.at1100],
    ["at the narrowest window", COLUMN.narrowest - MEASURED.scrollbar],
  ])("holds the whole title of the Overview, the filter and the controls on one line %s", (_, column) => {
    const bar = declarations(".title-bar");
    const [, right = "", , left = ""] = (value(bar, "padding") ?? "").split(/\s+/);
    // The title block of the Overview asks for nothing but its least width, which is the title with its counts gone.
    const items: Item[] = [
      { name: "title", size: MEASURED.overview, least: MEASURED.overview },
      filterAndControls(),
    ];

    const lines = broken(items, column - px(left) - px(right), 8);

    expect(lines.map((line) => line.map((item) => item.name))).toEqual([["title", "filter and controls"]]);
  });

  it("never cuts the title of the Overview: the counts give way to it", () => {
    expect(value(declarations(".overview-bar .title"), "flex")).toBe("none");
    const block = declarations(".overview-bar .title-block");
    expect(value(block, "flex")).toBe("1 1 0");
    // Its least width is that of its words, the counts asking for none.
    expect(value(block, "min-width")).toBe("min-content");
    const counts = declarations(".overview-summary");
    expect(value(counts, "flex")).toBe("1 1 0");
    expect(value(counts, "width")).toBe("0");
  });

  it("lets the filter give way first, down to its least width, before anything goes to a line of its own", () => {
    const group = declarations(".title-bar .title-end");
    // Its share of the room of a line dwarfs that of the title, so the field takes its width before the title grows.
    expect(value(group, "flex")).toBe("1000 1 260px");
    expect(value(group, "min-width")).toBe("min-content");
    expect(value(group, "justify-content")).toBe("flex-end");
    const field = declarations(".title-end .filter-field");
    expect(value(field, "flex")).toBe("1 1 64px");
    expect(value(field, "min-width")).toBe("64px");
    expect(value(field, "max-width")).toBe("220px");
    // The group takes no more than the field at its widest beside the controls, the rest goes to the title.
    expect(px(value(group, "max-width"))).toBeGreaterThanOrEqual(220 + px(value(group, "gap")) + CONTROLS);
    // The controls keep their words on one line beside the field, which is the only one to shrink.
    const controls = declarations(".title-end .title-controls");
    expect(value(controls, "flex")).toBe("none");
    expect(value(controls, "flex-wrap")).toBe("nowrap");
  });
  it("never shrinks the title below its words, and only cuts it at the width of the column", () => {
    const block = declarations(".title-block");
    expect(value(block, "flex")).toBe("1 0 auto");
    expect(value(block, "max-width")).toBe("100%");
    expect(value(block, "min-width")).toBe("0");
    const title = declarations(".title-bar .title");
    expect(value(title, "text-overflow")).toBe("ellipsis");
    expect(value(title, "white-space")).toBe("nowrap");
    expect(value(declarations(".title-legend"), "flex")).toBe("none");
    expect(value(declarations(".title-legend"), "white-space")).toBe("nowrap");
  });

  it("gives the path under the title no width of its own and cuts it with an ellipsis", () => {
    const path = declarations(".title-under");
    expect(value(path, "width")).toBe("0");
    expect(value(path, "min-width")).toBe("100%");
    expect(value(path, "overflow")).toBe("hidden");
    expect(value(path, "text-overflow")).toBe("ellipsis");
    expect(value(path, "white-space")).toBe("nowrap");
  });

  it("lets the groups of buttons wrap inside the column and keeps each button and the time whole", () => {
    for (const group of [".title-actions", ".title-controls"]) {
      expect(value(declarations(group), "flex-wrap")).toBe("wrap");
      expect(value(declarations(group), "min-width")).toBe("0");
    }
    expect(value(declarations(".title-bar .button"), "flex")).toBe("none");
    expect(value(declarations(".title-bar .caption"), "white-space")).toBe("nowrap");
  });

  it("gives the facts of a Worktree no width of their own, wraps them and cuts a long one with an ellipsis", () => {
    const facts = declarations(".worktree-facts");
    expect(value(facts, "width")).toBe("0");
    expect(value(facts, "min-width")).toBe("100%");
    expect(value(facts, "flex-wrap")).toBe("wrap");
    expect(value(declarations(".worktree-fact"), "min-width")).toBe("0");
    const fact = declarations(".worktree-value");
    expect(value(fact, "overflow")).toBe("hidden");
    expect(value(fact, "text-overflow")).toBe("ellipsis");
    expect(value(fact, "white-space")).toBe("nowrap");
  });
});

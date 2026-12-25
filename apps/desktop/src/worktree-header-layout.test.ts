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
  showOrphans: 103,
  updatedAt: 110.8,
  refresh: 68.5,
  /** "Overview" in the title size. */
  overview: 75,
  /** What a scrollbar takes from the column where the system always shows it. */
  scrollbar: 17,
  /** The gap between 2 facts, and the least a path is cut to: its icon and a few characters. */
  factGap: 12,
  cutPath: 40,
};

/**
 * The Worktrees of the recorded answer: the width of the title with its mark, of each fact, and of the buttons. A
 * Removed Worktree has 1 button.
 */
const BUTTONS = [MEASURED.openInEditor, MEASURED.openInTerminal, MEASURED.release];
const WORKTREES = {
  web: { title: 126, branch: 44, path: 126, slug: 45, buttons: BUTTONS },
  "web-login": { title: 95, branch: 105, path: 167, slug: 86, buttons: BUTTONS },
  "web-old": { title: 146, branch: 65, path: 153, slug: 73, buttons: [MEASURED.showOrphans] },
};

/** The widths the center column takes beside the sidebar, by the width of the window. */
const COLUMN = { 960: 724, 1100: 864, 1280: 1044, 1440: 1204 };

type Window = keyof typeof COLUMN;

/** The width the controls ask for: when the answer was read, and Refresh. */
const CONTROLS = MEASURED.updatedAt + 8 + MEASURED.refresh;

/** The room of a title line in a window, with a scrollbar that takes `scrollbar` px from it. */
function room(window: Window, scrollbar: number): number {
  const bar = declarations(".title-bar");
  const [, right = "", , left = ""] = (value(bar, "padding") ?? "").split(/\s+/);
  return COLUMN[window] - scrollbar - px(left) - px(right);
}

/** The least the filter and the controls ask for together: the field at its floor beside them. */
function filterAndControls(): number {
  const floor = px(value(declarations(".title-end .filter-field"), "width"));
  return floor + px(value(declarations(".title-bar .title-end"), "gap")) + CONTROLS;
}

interface Item {
  name: string;
  size: number;
}

/** Puts the items on lines in turn, one that does not fit starting the next one. */
function broken(items: Item[], inner: number): string[][] {
  const lines: Item[][] = [[]];
  for (const item of items) {
    const line = lines.at(-1) ?? [];
    const taken = line.reduce((sum, one) => sum + one.size + 8, 0);
    if (line.length > 0 && taken + item.size > inner) {
      lines.push([item]);
    } else {
      line.push(item);
    }
  }
  return lines.map((line) => line.map((item) => item.name));
}

/**
 * Lays out the title line of a Worktree with a filter. The line breaks on the least widths: the title whole, the path
 * of its facts cut. What is left of the line of the title goes to the title block first, up to the width of its facts
 * whole. Returns the lines, and how much of the path shows.
 */
function layOut(name: keyof typeof WORKTREES, window: Window, scrollbar: number) {
  const worktree = WORKTREES[name];
  const facts = worktree.branch + worktree.slug + 2 * MEASURED.factGap;
  const least = Math.max(worktree.title, facts + MEASURED.cutPath);
  const natural = Math.max(worktree.title, facts + worktree.path);
  const buttons = worktree.buttons.reduce((sum, one) => sum + one, 0) + 8 * (worktree.buttons.length - 1);
  const inner = room(window, scrollbar);
  const lines = broken(
    [
      { name: "title", size: least },
      { name: "buttons", size: buttons },
      { name: "filter", size: filterAndControls() },
    ],
    inner,
  );
  const first = lines[0] ?? [];
  const others =
    (first.includes("buttons") ? buttons + 8 : 0) + (first.includes("filter") ? filterAndControls() + 8 : 0);
  const block = Math.min(natural, inner - others);
  return { lines, path: Math.min(worktree.path, block - facts), whole: worktree.path };
}

const ONE_LINE = [["title", "buttons", "filter"]];
const FILTER_BELOW = [["title", "buttons"], ["filter"]];
const BOTH_SCROLLBARS = [0, MEASURED.scrollbar];

describe("the title line of a screen", () => {
  // jsdom loads no stylesheet and lays nothing out, so the layout is read from the CSS text and worked out from it.
  it("wraps, and is as tall as the strip over the sidebar while it holds a single line", () => {
    const bar = declarations(".title-bar");
    expect(value(bar, "flex-wrap")).toBe("wrap");
    expect(value(bar, "height")).toBe("auto");
    expect(value(bar, "min-height")).toBe("52px");
  });

  describe.each(BOTH_SCROLLBARS)("with a scrollbar of %i px", (scrollbar) => {
    it.each([
      ["web", 1280, ONE_LINE],
      ["web", 1100, FILTER_BELOW],
      ["web", 960, FILTER_BELOW],
      ["web-login", 1440, ONE_LINE],
      ["web-login", 1100, FILTER_BELOW],
      ["web-old", 960, ONE_LINE],
    ] as const)(
      "of %s at %i px sends the filter down only when it cannot share it",
      (name, window, lines) => {
        expect(layOut(name, window, scrollbar).lines).toEqual(lines);
      },
    );

    it.each([
      ["web", 960],
      ["web", 1280],
      ["web-login", 1440],
      ["web-login", 1100],
    ] as const)("of %s at %i px shows the path whole", (name, window) => {
      const { path, whole } = layOut(name, window, scrollbar);

      expect(path).toBe(whole);
    });

    it("cuts the path of a Removed Worktree rather than take a second line", () => {
      const { path, whole } = layOut("web-old", 960, scrollbar);

      expect(path).toBeLessThan(whole);
      expect(path).toBeGreaterThanOrEqual(MEASURED.cutPath);
    });

    it.each([960, 1100] as const)(
      "of the Overview holds the title, the filter and the controls on one line at %i px",
      (window) => {
        const items = [
          { name: "title", size: MEASURED.overview },
          { name: "filter", size: filterAndControls() },
        ];

        expect(broken(items, room(window, scrollbar))).toEqual([["title", "filter"]]);
      },
    );
  });

  it("gives the room of the title line to the title block first, then to the filter", () => {
    const block = declarations(".title-bar.filterable .title-block");
    // It breaks the line on its least width and grows up to the width of its content, far ahead of the filter.
    expect(value(block, "flex")).toBe("1000 1 auto");
    expect(value(block, "width")).toBe("min-content");
    expect(value(block, "max-width")).toBe("max-content");
    expect(value(block, "min-width")).toBe("0");
    const group = declarations(".title-bar .title-end");
    expect(value(group, "flex")).toBe("1 1 auto");
    expect(value(group, "width")).toBe("min-content");
    expect(value(group, "max-width")).toBe("420px");
    expect(value(group, "justify-content")).toBe("flex-end");
  });

  it("keeps what follows the title at the end of its line", () => {
    for (const next of [".title-actions", ".title-end"]) {
      const selector = `.title-bar.filterable .title-block + ${next}`;
      expect(value(declarations(selector), "margin-left"), selector).toBe("auto");
    }
  });

  it("narrows the field to a floor of 140 px, and no further", () => {
    const field = declarations(".title-end .filter-field");
    expect(value(field, "flex")).toBe("1 1 140px");
    expect(value(field, "width")).toBe("140px");
    expect(value(field, "min-width")).toBe("140px");
    expect(value(field, "max-width")).toBe("220px");
    // The controls keep their words on one line beside the field, which is the only one to shrink.
    const controls = declarations(".title-end .title-controls");
    expect(value(controls, "flex")).toBe("none");
    expect(value(controls, "flex-wrap")).toBe("nowrap");
  });

  it("never wraps the facts beside a filter, and cuts the slug and the start of the path", () => {
    const facts = declarations(".title-bar.filterable .worktree-facts");
    expect(value(facts, "display")).toBe("grid");
    // The branch asks for its words, the path for the room of its folder, which the header says, and the slug, which
    // the folder gives, for as little as a few characters.
    expect(value(facts, "grid-template-columns")).toBe(
      `max-content minmax(var(--path-floor, ${String(MEASURED.cutPath)}px), max-content) minmax(40px, max-content)`,
    );
    expect(value(facts, "width")).toBe("auto");
    expect(value(facts, "min-width")).toBe("0");
  });

  it("cuts a path from its start, so that the folder it ends with stays", () => {
    // The ellipsis falls where the line ends, which is on the left of a line that runs from the right.
    const path = declarations(".worktree-path .worktree-value");
    expect(value(path, "direction")).toBe("rtl");
    expect(value(path, "text-align")).toBe("left");
  });

  it("never cuts the title of the Overview: the counts give way to it", () => {
    const line = declarations(".overview-bar .title-line");
    expect(value(line, "display")).toBe("grid");
    expect(value(line, "grid-template-columns")).toBe("max-content minmax(0, max-content)");
    const counts = declarations(".overview-summary");
    expect(value(counts, "overflow")).toBe("hidden");
    expect(value(counts, "text-overflow")).toBe("ellipsis");
    expect(value(counts, "white-space")).toBe("nowrap");
  });

  it("lays the title line out the same whether the list under it scrolls", () => {
    const center = declarations(".center");
    expect(value(center, "scrollbar-gutter")).toBe("stable");
    // Text for a screen reader, placed out of the flow, stays in the pane that scrolls instead of scrolling the page.
    expect(value(center, "position")).toBe("relative");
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

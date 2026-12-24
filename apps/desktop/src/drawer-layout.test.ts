// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

/** The declarations of the first rule whose selector is exactly `selector`. */
function declarations(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = new RegExp(`(?:^|\\})\\s*${escaped}\\s*\\{([^}]*)\\}`, "m").exec(css);
  return match?.[1] ?? "";
}

/** The value `selector` gives `property`, empty when it gives none. */
function valueOf(selector: string, property: string): string {
  return new RegExp(`(?:^|;)\\s*${property}:\\s*([^;]*);`).exec(declarations(selector))?.[1]?.trim() ?? "";
}

/** The lengths of a value, in pixels, such as `[4, 14]` for `4px 14px`. */
function pixels(selector: string, property: string): number[] {
  return valueOf(selector, property)
    .split(/\s+/)
    .map((length) => Number.parseFloat(length));
}

// jsdom lays nothing out, so the shape of the window is read from the CSS text.
describe("the window", () => {
  it("has 2 columns, the sidebar and the screen, which takes the width the right inspector had", () => {
    const columns = /grid-template-columns:\s*([^;]*);/.exec(declarations(".window"))?.[1] ?? "";

    expect(columns.replace(/\s+/g, " ")).toBe("236px minmax(0, 1fr)");
  });

  it("docks the drawer under the center, which scrolls in the height the drawer leaves", () => {
    expect(declarations(".workspace")).toMatch(/flex-direction:\s*column\s*;/);
    expect(declarations(".workspace")).toMatch(/min-height:\s*0\s*;/);
    expect(declarations(".center")).toMatch(/flex:\s*1 1 0(px)?\s*;/);
    expect(declarations(".center")).toMatch(/min-height:\s*0\s*;/);
    expect(declarations(".pane")).toMatch(/overflow:\s*auto\s*;/);
    expect(declarations(".drawer")).toMatch(/flex:\s*none\s*;/);
  });

  it("keeps a bar across its whole bottom, of the height the bounds of the drawer leave it", () => {
    // Drawer.tsx takes these 36 px off the most it gives an open drawer, which drawer.test.tsx holds.
    expect(declarations(".window")).toMatch(/grid-template-rows:\s*minmax\(0, 1fr\) 36px\s*;/);
    expect(declarations(".action-bar")).toMatch(/grid-column:\s*1 \/ -1\s*;/);
  });

  it("lets a long command in the bar give way without taking the room of its Worktree", () => {
    // 2 tracks that grow together, each up to its text: the shorter text is whole first, and the longer takes the rest.
    expect(declarations(".action-bar-target")).toMatch(
      /grid-template-columns:\s*minmax\(0, max-content\) minmax\(0, max-content\)\s*;/,
    );
  });

  it("lets the window alone size the open drawer, so that its handle announces the height it is drawn at", () => {
    expect(css).not.toMatch(/\.drawer-open\b/);
    expect(declarations(".drawer")).not.toMatch(/(min|max)-height/);
  });
});

describe("the names in the drawer", () => {
  it("gives the name in the header its whole width before where the item runs takes any", () => {
    // Tracks, which a line of flex items has not: it would cut the name along with the legend.
    expect(declarations(".drawer-title")).toMatch(/display:\s*grid\s*;/);
    // A track up to the width of the name is filled first, the track of the legend takes what is left.
    expect(declarations(".drawer-title")).toMatch(
      /grid-template-columns:\s*auto minmax\(0, max-content\) minmax\(0, 1fr\)\s*;/,
    );
  });

  it("cuts a name or a legend that does not fit with an ellipsis, on one line", () => {
    for (const selector of [".drawer-title .title", ".drawer-title .caption", ".drawer-tab-label span"]) {
      expect(declarations(selector), selector).toMatch(/text-overflow:\s*ellipsis\s*;/);
      expect(declarations(selector), selector).toMatch(/overflow:\s*hidden\s*;/);
    }
  });

  it("never cuts where the output stands in the bar", () => {
    expect(declarations(".drawer-tools")).toMatch(/flex:\s*none\s*;/);
    expect(declarations(".drawer-tools .caption")).not.toMatch(/overflow|flex/);
  });
});

describe("the tabs in the bar of the drawer", () => {
  it("never shrinks a tab under the width its label can be read at, which the +N menu counts with", () => {
    expect(valueOf(".drawer-tab", "min-width")).toBe("136px");
    // The gap after each tab is the rest of the 138 px one of them takes.
    expect(valueOf(".drawer-tablist", "gap")).toBe("2px");
  });

  it("takes the room the tools leave, whatever the tabs hold, and clips nothing else", () => {
    // A width of its own, not that of its content, or the strip would be measured from the tabs it decides.
    expect(valueOf(".drawer-tabs", "flex")).toBe("1 1 0");
    expect(valueOf(".drawer-tabs", "min-width")).toBe("0");
    expect(valueOf(".drawer-tablist", "overflow")).toBe("hidden");
    // The menu of the hidden tabs is drawn outside what the strip clips.
    expect(valueOf(".drawer-tabs", "overflow")).toBe("");
    // Room for the focus ring of the tabs at both ends, which the clipping would cut.
    expect(valueOf(".drawer-tablist", "margin")).toBe("0 -3px");
    expect(valueOf(".drawer-tablist", "padding")).toBe("0 3px");
  });

  it("cuts a label from the start of where it runs, before the end that tells it apart", () => {
    const shrink = (part: string): number => Number(valueOf(`.drawer-tab-${part}`, "flex").split(" ")[1]);

    // Far enough apart that the end loses less than a pixel WebKit would mark with an ellipsis.
    expect(shrink("head")).toBeGreaterThanOrEqual(shrink("tail") * 1_000_000);
    // A name that shares the shrinking, however little, is cut by that fraction of a pixel: it never does.
    expect(valueOf(".drawer-tab-name", "flex")).toBe("none");
    expect(valueOf(".drawer-tab-name", "max-width")).toBe("100%");
    // A name that another tab has too leaves half the label to what tells them apart.
    expect(valueOf(".drawer-tab-name.drawer-tab-twin", "max-width")).toBe("50%");
    // A long name, such as a command, is what gives way: where it runs stays in sight.
    expect(valueOf(".drawer-tab-name.drawer-tab-long", "flex")).toBe("0 1 auto");
    expect(valueOf(".drawer-tab-name.drawer-tab-long", "min-width")).toBe("0");
    expect(valueOf(".drawer-tab-long ~ .drawer-tab-head", "flex")).toBe("none");
    expect(valueOf(".drawer-tab-long ~ .drawer-tab-head", "min-width")).toBe("6ch");
    expect(valueOf(".drawer-tab-long ~ .drawer-tab-head", "max-width")).toBe("45%");
    expect(valueOf(".drawer-tab-dot", "flex")).toBe("none");
    expect(valueOf(".drawer-tab-label", "display")).toBe("flex");
    // The spaces of the separator are kept, which a flex item would otherwise lose.
    expect(valueOf(".drawer-tab-label", "white-space")).toBe("pre");
  });

  it("gives a tab the width of its label, up to its most, while there is room", () => {
    expect(valueOf(".drawer-tab", "max-width")).toBe("240px");
    expect(valueOf(".drawer-tab .drawer-tab-main", "flex")).toBe("1 1 auto");
  });

  it("sets the preview tab in italics, and no pinned one", () => {
    expect(valueOf(".drawer-tab-preview .drawer-tab-label", "font-style")).toBe("italic");
    expect(declarations(".drawer-tab-label")).not.toMatch(/font-style/);
  });

  it("opens the menu of the hidden tabs upward, over the screen, so that a collapsed drawer shows it", () => {
    expect(valueOf(".drawer-menu", "position")).toBe("absolute");
    expect(valueOf(".drawer-menu", "bottom")).toBe("calc(100% + 4px)");
    expect(declarations(".drawer-menu")).not.toMatch(/(?:^|;)\s*top:/);
  });
});

describe("the header of the drawer", () => {
  it("puts what the item is and what happened to it on one line when both fit, and its facts under it", () => {
    expect(declarations(".drawer-about")).toMatch(/display:\s*flex\s*;/);
    expect(declarations(".drawer-about")).toMatch(/flex-wrap:\s*wrap\s*;/);
    expect(declarations(".drawer-head")).toMatch(
      /grid-template-areas:\s*"about actions"\s*"facts facts"\s*;/,
    );
  });

  it.each([
    [".drawer-head", "padding", "4px 14px"],
    [".drawer-head", "gap", "2px 16px"],
    [".drawer-head", "line-height", "1.3"],
    [".drawer-head p", "margin", "0"],
    [".drawer-head .facts", "gap", "1px 12px"],
    [".drawer-head .port", "padding", "0 6px"],
    [".drawer-head .button", "padding", "1px 8px"],
    [".drawer-about", "gap", "1px 14px"],
    [".controls", "gap", "2px"],
    [".controls .caption", "line-height", "1"],
  ])("keeps %s compact: %s is %s", (selector, property, value) => {
    expect(valueOf(selector, property)).toBe(value);
  });

  /**
   * The height of the header in the window of 1100 px by 720 px, added up from the stylesheet. How many lines the text
   * takes there was measured in a real engine, on a Service, a Job and a Compose service: jsdom lays nothing out.
   */
  function headerHeight(item: "service" | "job" | "compose"): number {
    const small = 11;
    const body = 13;
    const line = Number(valueOf(".drawer-head", "line-height"));
    const [above = 0] = pixels(".drawer-head", "padding");
    const [between = 0] = pixels(".drawer-head", "gap");
    const [phrases = 0] = pixels(".drawer-about", "gap");
    const [stacked = 0] = pixels(".controls", "gap");
    const border = 2;
    const button = body * line + 2 * (pixels(".drawer-head .button", "padding")[0] ?? 0) + border;
    const port = small * line + 2 * (pixels(".drawer-head .port", "padding")[0] ?? 0) + border;
    const copyBox =
      small * Number(valueOf(".copybox code", "line-height")) +
      2 * (pixels(".copybox", "padding")[0] ?? 0) +
      border;
    const about = (lines: number): number => lines * body * line + (lines - 1) * phrases;
    const rows = {
      service: { first: Math.max(about(1), button), facts: port },
      job: {
        first: Math.max(
          about(2),
          small * Number(valueOf(".controls .caption", "line-height") || line) + stacked + copyBox,
        ),
        facts: small * line,
      },
      compose: { first: Math.max(about(3), button + stacked + copyBox), facts: port },
    }[item];
    return 2 * above + rows.first + between + rows.facts + 1;
  }

  it.each([
    ["service", 186],
    ["job", 176],
    ["compose", 149],
  ] as const)(
    "leaves the output of a %s more than the %i px it had beside the center, in a window 720 px high",
    (item, before) => {
      // 40 percent of the window, as drawer.test.tsx holds, less the bar and the line under it.
      const under = 288 - 38 - 1;

      // 3 px are kept for what the sum rounds.
      expect(under - headerHeight(item)).toBeGreaterThanOrEqual(before + 3);
    },
  );
});

describe("the header of a Foreign process", () => {
  it("keeps the Process value on one line, cut with an ellipsis when it does not fit", () => {
    const line = declarations(".facts .facts-line");

    expect(line).toMatch(/white-space:\s*nowrap\s*;/);
    expect(line).toMatch(/overflow:\s*hidden\s*;/);
    expect(line).toMatch(/text-overflow:\s*ellipsis\s*;/);
    expect(line).toMatch(/min-width:\s*0\s*;/);
  });
});

describe("the output of a Service", () => {
  it("is not pushed out of the drawer by a long reason why it could not be read, which scrolls instead", () => {
    const failure = declarations(".output-failure");
    expect(failure).toMatch(/flex:\s*0 1 auto\s*;/);
    expect(failure).toMatch(/min-height:\s*0\s*;/);
    expect(failure).toMatch(/overflow-y:\s*auto\s*;/);
  });

  it("keeps its lines whole and scrolls sideways, until Wrap folds them", () => {
    expect(declarations(".output")).toMatch(/white-space:\s*pre\s*;/);
    expect(declarations(".output.wrap")).toMatch(/white-space:\s*pre-wrap\s*;/);
    expect(declarations(".output.wrap")).toMatch(/overflow-wrap:\s*anywhere\s*;/);
  });
});

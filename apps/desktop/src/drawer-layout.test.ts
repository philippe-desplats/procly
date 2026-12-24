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

  it("lets the window alone size the open drawer, so that its handle announces the height it is drawn at", () => {
    expect(css).not.toMatch(/\.drawer-open\b/);
    expect(declarations(".drawer")).not.toMatch(/(min|max)-height/);
  });
});

describe("the names in the drawer", () => {
  it.each([".drawer-title", ".drawer-label"])(
    "gives the name in %s its whole width before what follows it takes any",
    (selector) => {
      // A track up to the width of the name is filled first, the track of the legend takes what is left.
      expect(declarations(selector)).toMatch(
        /grid-template-columns:\s*auto minmax\(0, max-content\) minmax\(0, 1fr\)\s*;/,
      );
    },
  );

  it("cuts a name or a legend that does not fit with an ellipsis, on one line", () => {
    for (const selector of [
      ".drawer-title .title",
      ".drawer-title .caption",
      ".drawer-name",
      ".drawer-where",
    ]) {
      expect(declarations(selector), selector).toMatch(/text-overflow:\s*ellipsis\s*;/);
      expect(declarations(selector), selector).toMatch(/overflow:\s*hidden\s*;/);
    }
  });

  it("never cuts where the output stands in the bar", () => {
    expect(declarations(".drawer-tools")).toMatch(/flex:\s*none\s*;/);
    expect(declarations(".drawer-tools .caption")).not.toMatch(/overflow|flex/);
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
  it("keeps its lines whole and scrolls sideways, until Wrap folds them", () => {
    expect(declarations(".output")).toMatch(/white-space:\s*pre\s*;/);
    expect(declarations(".output.wrap")).toMatch(/white-space:\s*pre-wrap\s*;/);
    expect(declarations(".output.wrap")).toMatch(/overflow-wrap:\s*anywhere\s*;/);
  });
});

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

  it("gives the open drawer a third of the window, and leaves the center 200 px whatever the window", () => {
    expect(declarations(".drawer-open")).toMatch(/[^-]height:\s*33\.3vh\s*;/);
    expect(declarations(".drawer-open")).toMatch(/min-height:\s*200px\s*;/);
    expect(declarations(".drawer-open")).toMatch(/max-height:\s*max\(200px, 100vh - 200px\)\s*;/);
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

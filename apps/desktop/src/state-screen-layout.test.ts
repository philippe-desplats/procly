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

describe("the state screen layout", () => {
  // jsdom loads no stylesheet, so how the screen is laid out is read from the CSS text.
  it("fills the window and scrolls, with the top of the column under the traffic lights", () => {
    const screen = declarations(".state-screen");
    expect(screen).toMatch(/height:\s*100%\s*;/);
    expect(screen).toMatch(/overflow:\s*auto\s*;/);
    expect(Number(/padding:\s*(\d+)px\b/.exec(screen)?.[1])).toBeGreaterThanOrEqual(52);
  });

  it("puts a column of 540 px in the middle of the window, as the mockup does, and never above its top", () => {
    const screen = declarations(".state-screen");
    expect(screen).toMatch(/flex-direction:\s*column\s*;/);
    // `safe` keeps the top of a column taller than the window reachable by scrolling.
    expect(screen).toMatch(/justify-content:\s*safe center\s*;/);
    const column = declarations(".state-column");
    expect(column).toMatch(/width:\s*100%\s*;/);
    expect(column).toMatch(/max-width:\s*540px\s*;/);
    expect(column).toMatch(/margin:\s*0 auto\s*;/);
    expect(column).toMatch(/display:\s*flex\s*;/);
    expect(column).toMatch(/flex-direction:\s*column\s*;/);
    expect(column).toMatch(/align-items:\s*center\s*;/);
    expect(column).toMatch(/text-align:\s*center\s*;/);
    expect(css).not.toMatch(/\.state-screen::(before|after)/);
  });

  it("gives the checks a block of their own, as wide as the column", () => {
    const checks = declarations(".state-screen > section");
    expect(checks).toMatch(/width:\s*100%\s*;/);
    expect(checks).toMatch(/max-width:\s*540px\s*;/);
  });

  it("draws the brand mark at 60 px, and at 48 px on the empty Overview, as the mockup does", () => {
    const mark = declarations(".state-column > .brand-mark");
    expect(mark).toMatch(/width:\s*60px\s*;/);
    expect(mark).toMatch(/height:\s*60px\s*;/);
    const small = declarations(".state-column.overview-empty > .brand-mark");
    expect(small).toMatch(/width:\s*48px\s*;/);
    expect(small).toMatch(/height:\s*48px\s*;/);
  });

  it("centres the empty Overview in the height its pane leaves", () => {
    const section = declarations(".center > section:has(> .overview-empty)");
    expect(section).toMatch(/display:\s*flex\s*;/);
    expect(section).toMatch(/flex-direction:\s*column\s*;/);
    expect(section).toMatch(/min-height:\s*100%\s*;/);
    expect(css).toMatch(/\.state-column\.overview-empty \{\s*margin-block:\s*auto;/);
  });

  it("greys the last state while the Daemon does not answer, but never under a sheet", () => {
    // A filter would pull the fixed sheet of a screen into the pane, so a pane holding one is left as it is.
    const greyed = declarations(
      '.workspace.stale > .center:not(:has([role="dialog"])),\n.workspace.stale > .drawer',
    );
    expect(greyed).toMatch(/opacity:\s*0\.55\s*;/);
    expect(greyed).toMatch(/filter:\s*saturate\(0\.35\)\s*;/);
  });

  it("leaves the top of the window to the traffic lights, and lets it move the window", () => {
    expect(declarations(".state-drag")).toMatch(/position:\s*fixed\s*;/);
  });
});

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

describe("the buttons of a sheet", () => {
  // jsdom loads no stylesheet, so the side the buttons sit on is read from the CSS text. The sheets put the button
  // that acts first and Cancel last, so that flex-end leaves Cancel at the right edge, next to the default focus.
  it("are pushed to the right edge, in the order the sheet writes them", () => {
    const actions = declarations(".actions");
    expect(actions).toMatch(/display:\s*flex\s*;/);
    expect(actions).toMatch(/justify-content:\s*flex-end\s*;/);
    expect(actions).not.toMatch(/flex-direction:\s*row-reverse/);
  });
});

describe("the release sheet", () => {
  // 2 Worktrees told apart by their whole path make a title of one long word.
  it("breaks a title too long for its line rather than letting it out of the sheet", () => {
    expect(declarations(".sheet .title")).toMatch(/overflow-wrap:\s*anywhere\s*;/);
  });

  // The height does not depend on what the dry run answers, so the buttons under the body stay where they are, and the
  // plan scrolls inside the body instead of pushing them out of the window.
  it("keeps its height between reading and answered, and fits the smallest window", () => {
    expect(declarations(".sheet-tall")).toMatch(/height:\s*min\(640px,\s*calc\(100vh - 64px\)\)\s*;/);
    const sheet = declarations(".sheet-release");
    expect(sheet).toMatch(/display:\s*flex\s*;/);
    expect(sheet).toMatch(/flex-direction:\s*column\s*;/);
    expect(sheet).toMatch(/max-height:\s*calc\(100vh - 64px\)\s*;/);
  });

  it("scrolls its body and keeps its buttons out of the scroll", () => {
    const body = declarations(".sheet-body");
    expect(body).toMatch(/flex:\s*1\s*;/);
    expect(body).toMatch(/min-height:\s*0\s*;/);
    expect(body).toMatch(/overflow-y:\s*auto\s*;/);
    expect(declarations(".sheet-release > .actions")).toMatch(/flex:\s*none\s*;/);
  });

  it("keeps the error of a release out of the scroll, short enough to leave the plan its room", () => {
    const error = declarations(".sheet-release > .sheet-error");
    expect(error).toMatch(/flex:\s*none\s*;/);
    expect(error).toMatch(/max-height:\s*96px\s*;/);
    expect(error).toMatch(/overflow-y:\s*auto\s*;/);
  });

  it("is centered in the window, so that its buttons do not depend on where it starts", () => {
    const overlay = declarations(".overlay-centered");
    expect(overlay).toMatch(/align-items:\s*center\s*;/);
    expect(overlay).toMatch(/padding:\s*32px\s*;/);
    // It overrides the placement of the overlay, so it has to come after it.
    expect(css.indexOf("\n.overlay-centered {")).toBeGreaterThan(css.indexOf("\n.overlay {"));
  });
});

/** The `z-index` a rule declares, `NaN` when it declares none. */
function zIndex(selector: string): number {
  return Number(/z-index:\s*(-?\d+)\s*;/.exec(declarations(selector))?.[1] ?? Number.NaN);
}

describe("the overlay of a sheet", () => {
  it("covers the whole window, the sticky title line of a screen included", () => {
    const overlay = declarations(".overlay");
    expect(overlay).toMatch(/position:\s*fixed\s*;/);
    expect(overlay).toMatch(/inset:\s*0\s*;/);
    // The title line sticks above the list it heads with a z-index of its own, so the overlay needs a higher one.
    expect(zIndex(".title-bar")).toBeGreaterThan(0);
    expect(zIndex(".overlay")).toBeGreaterThan(zIndex(".title-bar"));
  });

  // A confirmation inside a sheet may answer with a toast alone, which the backdrop would otherwise dim or hide.
  it("stays under the toast, which takes no click", () => {
    expect(zIndex(".toast-region")).toBeGreaterThan(zIndex(".overlay"));
    expect(declarations(".toast-region")).toMatch(/pointer-events:\s*none\s*;/);
  });

  // Under the title bar, the toast would lie on the title of a sheet and its top right corner. jsdom lays nothing out,
  // so the rule that sends it to the foot of the window is read from the CSS text.
  it("sends the toast to the foot of the window, under the sheet", () => {
    const moved = declarations(":root:has(.overlay) .toast-region");
    expect(moved).toMatch(/top:\s*auto\s*;/);
    expect(moved).toMatch(/bottom:\s*0\s*;/);
    expect(moved).toMatch(/left:\s*50%\s*;/);
  });

  it("draws a warning toast in the colour of a warning, mark included", () => {
    const toast = declarations(".toast-warning");
    expect(toast).toMatch(/background:\s*color-mix\(in srgb, var\(--warn\) 8%, var\(--tile\)\)\s*;/);
    expect(toast).toMatch(/border-color:\s*color-mix\(in srgb, var\(--warn\) 45%, var\(--line\)\)\s*;/);
    expect(declarations(".toast .glyph")).toMatch(/color:\s*var\(--warn\)\s*;/);
  });
});

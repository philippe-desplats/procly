// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

/** The declarations of the first rule whose selector is exactly `selector`. */
function declarations(selector: string): string {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = new RegExp(`(?:^|\\}|\\*/)\\s*${escaped}\\s*\\{([^}]*)\\}`, "m").exec(css);
  return match?.[1] ?? "";
}

/** The value `selector` gives `property`, empty when it gives none. */
function valueOf(selector: string, property: string): string {
  return new RegExp(`(?:^|;)\\s*${property}:\\s*([^;]*);`).exec(declarations(selector))?.[1]?.trim() ?? "";
}

// jsdom lays nothing out, so the shape of the screen is read from the CSS text.
describe("the grouped rows of Settings", () => {
  it("draws a group as a card on the tile, its rows with the control at the end", () => {
    expect(valueOf(".settings-group", "background")).toBe("var(--tile)");
    expect(valueOf(".settings-group", "border")).toBe("1px solid var(--line)");
    expect(valueOf(".settings-row", "display")).toBe("flex");
    expect(valueOf(".settings-text", "flex")).toBe("1");
    expect(valueOf(".settings-text", "min-width")).toBe("0");
  });

  it("keeps the control at the top of a tall row, beside the label, when a button sits in its text", () => {
    expect(valueOf(".settings-row:has(.button)", "align-items")).toBe("flex-start");
    // What is under the text follows the control in the document, and takes a line of its own.
    expect(valueOf(".settings-row:has(.button)", "flex-wrap")).toBe("wrap");
    expect(valueOf(".settings-extra", "flex-basis")).toBe("100%");
  });

  it("separates 2 rows of a group with a line", () => {
    expect(valueOf(".settings-row + .settings-row::before", "background")).toBe("var(--line)");
    expect(valueOf(".settings-row + .settings-row::before", "height")).toBe("1px");
  });

  it("keeps the screen to a readable width", () => {
    expect(valueOf(".settings", "max-width")).toBe("620px");
  });
});

describe("a switch of Settings", () => {
  it("is drawn as a track with a knob, not as the checkbox of the system", () => {
    expect(valueOf(".switch", "appearance")).toBe("none");
    expect(valueOf(".switch::before", "content")).toBe('""');
  });

  // The lime of a switch on does not hold 3:1 on a light tile, so the edge is what draws the track, on or off.
  it("keeps the edge that holds 3:1 on the track and on the knob, on or off", () => {
    expect(valueOf(".switch", "border")).toBe("1px solid var(--switch-edge)");
    expect(valueOf(".switch::before", "box-shadow")).toBe("0 0 0 1px var(--switch-edge)");
    expect(declarations(".switch:checked")).not.toMatch(/border/);
    expect(declarations(".switch:checked::before")).not.toMatch(/box-shadow/);
  });

  it("fills the track and moves the knob when it is on", () => {
    expect(valueOf(".switch:checked", "background")).toBe("var(--switch-on)");
    expect(valueOf(".switch:checked::before", "translate")).toBe("14px 0");
  });

  it("takes a click around its track too, and gives way under it", () => {
    expect(valueOf(".switch::after", "position")).toBe("absolute");
    expect(valueOf(".switch::after", "inset")).toBe("-10px -8px");
    expect(valueOf(".switch:active", "scale")).toBe("0.96");
  });

  it("moves in 160 ms, and not at all under reduced motion", () => {
    expect(valueOf(".switch::before", "transition")).toBe("translate 160ms ease");
    expect(css).toMatch(
      /@media \(prefers-reduced-motion: reduce\) \{\s*\.switch,\s*\.switch::before \{\s*transition: none;/,
    );
  });
});

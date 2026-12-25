// @vitest-environment node
import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const css = readFileSync(new URL("./styles.css", import.meta.url), "utf8");

/** The tokens of the redesign (ADR 0017): light, then dark. */
const SPEC: Record<string, [string, string]> = {
  "--bg": ["#f6f7f8", "#1b1d20"],
  "--side": ["#ebecee", "#151719"],
  "--panel": ["#f6f7f8", "#1b1d20"],
  "--tile": ["#ffffff", "#212327"],
  "--drawer": ["#ffffff", "#131417"],
  "--bar": ["#edeef0", "#16181b"],
  "--raise": ["#e7e8ea", "#2c2e31"],
  "--line": ["#e3e4e5", "#2a2c2f"],
  "--text": ["#14161a", "#e8eaed"],
  "--muted": ["#484d55", "#a9aeb6"],
  "--faint": ["#5f656e", "#959ba4"],
  "--ok": ["#137a43", "#5fd38d"],
  "--warn": ["#7f5200", "#f2b544"],
  "--fail": ["#b0201c", "#ff7a72"],
  "--ended": ["#686e77", "#80868f"],
  "--marker": ["#14161a", "#d7f23c"],
  "--side-selected": ["#fbfbfc", "#27282a"],
  "--default-button": ["#ffffff", "#323436"],
  "--focus": ["#a8bf22", "#d7f23c"],
  "--focus-edge": ["#7a7b7e", "#d7f23c"],
  "--switch-on": ["#a8bf22", "#d7f23c"],
  "--switch-edge": ["#7a7b7e", "#757779"],
  "--brand-lime": ["#d7f23c", "#d7f23c"],
  "--brand-lime-deep": ["#a8bf22", "#a8bf22"],
  "--brand-ink": ["#14161a", "#14161a"],
};

/** The share of lime in the tint of a selected row, light then dark. */
const TINT = { light: 0.14, dark: 0.06 };

/** The surfaces text and glyphs are drawn on. A selected row adds its tint over `--panel`. */
const SURFACES = ["--panel", "--side", "--tile", "--drawer", "--bar", "--side-selected"];

const TEXT = ["--text", "--muted", "--faint", "--ok", "--warn", "--fail"];
const GLYPHS = ["--ok", "--warn", "--fail", "--ended", "--muted"];
const THEMES = ["light", "dark"] as const;

/** The tokens of a block that are a colour, or another token. */
function tokens(block: string): Map<string, string> {
  return new Map(
    [...block.matchAll(/(--[\w-]+):\s*(#[0-9a-f]{6}|var\(--[\w-]+\));/gi)].map((match) => [
      match[1] ?? "",
      (match[2] ?? "").toLowerCase(),
    ]),
  );
}

/** Every token as the colour it ends up being, a token that names another one taking its value. */
function resolved(theme: Map<string, string>): Map<string, string> {
  const value = (name: string): string => {
    const own = theme.get(name) ?? "";
    const named = /^var\((--[\w-]+)\)$/.exec(own)?.[1];
    return named === undefined ? own : value(named);
  };
  return new Map([...theme.keys()].map((name) => [name, value(name)]));
}

/** The first `:root` block, which is the light theme, and the one the dark media query holds. */
function themeBlocks(): { light: string; dark: string } {
  const light = /:root\s*\{[^}]*\}/.exec(css)?.[0] ?? "";
  const dark = /@media \(prefers-color-scheme: dark\)\s*\{[\s\S]*?\n\}/.exec(css)?.[0] ?? "";
  return { light, dark };
}

function palette(): { light: Map<string, string>; dark: Map<string, string> } {
  const blocks = themeBlocks();
  const light = tokens(blocks.light);
  // The dark block only restates what changes.
  const dark = new Map([...light, ...tokens(blocks.dark)]);
  return { light: resolved(light), dark: resolved(dark) };
}

function luminance(hex: string): number {
  const channels = [1, 3, 5].map((start) => {
    const value = Number.parseInt(hex.slice(start, start + 2), 16) / 255;
    return value <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * (channels[0] ?? 0) + 0.7152 * (channels[1] ?? 0) + 0.0722 * (channels[2] ?? 0);
}

function contrast(foreground: string, background: string): number {
  const [lighter, darker] = [luminance(foreground), luminance(background)].sort((a, b) => b - a);
  return ((lighter ?? 0) + 0.05) / ((darker ?? 0) + 0.05);
}

/** `top` over `under` with the share `alpha`, as `color-mix` with `transparent` blends them on a surface. */
function mix(top: string, under: string, alpha: number): string {
  const channel = (hex: string, at: number): number => Number.parseInt(hex.slice(at, at + 2), 16);
  return `#${[1, 3, 5]
    .map((at) =>
      Math.round(channel(top, at) * alpha + channel(under, at) * (1 - alpha))
        .toString(16)
        .padStart(2, "0"),
    )
    .join("")}`;
}

/** Every surface of `theme`, the tint of a selected row included. */
function surfaces(theme: "light" | "dark"): [string, string][] {
  const colours = palette()[theme];
  const picked = mix(colours.get("--brand-lime") ?? "", colours.get("--panel") ?? "", TINT[theme]);
  return [...SURFACES.map((name): [string, string] => [name, colours.get(name) ?? ""]), ["selected", picked]];
}

/** Every token of `names` reaches `floor` on every surface of `theme` that `keep` lets through. */
function expectContrast(
  theme: "light" | "dark",
  names: string[],
  floor: number,
  keep: (surface: string) => boolean = () => true,
): void {
  const colours = palette()[theme];
  for (const name of names) {
    for (const [surface, background] of surfaces(theme)) {
      if (!keep(surface)) continue;
      const ratio = contrast(colours.get(name) ?? "", background);
      expect(ratio, `${name} on ${surface}, ${theme}`).toBeGreaterThanOrEqual(floor);
    }
  }
}

describe("the palette", () => {
  it("holds the tokens of the redesign in both themes", () => {
    const { light, dark } = palette();
    for (const [name, [lightValue, darkValue]] of Object.entries(SPEC)) {
      expect(light.get(name), `${name} light`).toBe(lightValue);
      expect(dark.get(name), `${name} dark`).toBe(darkValue);
    }
  });

  it("follows the system for dark and light", () => {
    expect(css).toMatch(/:root\s*\{[^}]*color-scheme: light dark;/);
    expect(themeBlocks().dark).not.toBe("");
  });

  it("takes no colour from the system, neither its accent nor a system colour keyword", () => {
    expect(css).not.toMatch(/--accent\b/);
    expect(css).not.toMatch(/-apple-system-control-accent|AccentColor|Highlight\b|@supports/);
  });

  it("gives the native controls the marker, never the blue of the system", () => {
    expect(themeBlocks().light).toMatch(/accent-color: var\(--marker\);/);
  });

  it.each(THEMES)("keeps every text token at 4.5:1 on every surface in the %s theme", (theme) => {
    expectContrast(theme, TEXT, 4.5);
    // A banner and a button under the pointer are drawn on the raised surface, and say their words in these.
    const colours = palette()[theme];
    for (const name of ["--text", "--muted", "--faint", "--fail"]) {
      const ratio = contrast(colours.get(name) ?? "", colours.get("--raise") ?? "");
      expect(ratio, `${name} on --raise, ${theme}`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it.each(THEMES)("keeps the label of the default button at 4.5:1 in the %s theme", (theme) => {
    const colours = palette()[theme];
    const ratio = contrast(colours.get("--text") ?? "", colours.get("--default-button") ?? "");
    expect(ratio, `--text on --default-button, ${theme}`).toBeGreaterThanOrEqual(4.5);
  });

  it.each(THEMES)("keeps the ended grey at 4.5:1 on the panel in the %s theme", (theme) => {
    expectContrast(theme, ["--ended"], 4.5, (surface) => surface === "--panel");
  });

  // 3:1 is the floor of WCAG 1.4.11 for a graphical object.
  it.each(THEMES)("keeps every state glyph at 3:1 on every surface in the %s theme", (theme) => {
    expectContrast(theme, GLYPHS, 3);
  });

  it.each(THEMES)("keeps the edge of the focus ring at 3:1 on every surface in the %s theme", (theme) => {
    expectContrast(theme, ["--focus-edge"], 3);
  });

  it.each(THEMES)("keeps the edge of a switch track at 3:1 where a switch sits in the %s theme", (theme) => {
    expectContrast(theme, ["--switch-edge"], 3, (surface) => surface === "--panel" || surface === "--tile");
  });

  // The lime of a switch on holds under 3:1 on a light surface, so a track may be read by its fill or by its outline.
  // Each state is read from what the stylesheet draws: the track, then what `:checked` puts over it.
  it.each(THEMES)("keeps the track of a switch at 3:1 in the %s theme, off and on", (theme) => {
    const colours = palette()[theme];
    const rule = (selector: string): string =>
      new RegExp(`\\n${selector.replaceAll(".", "\\.")} \\{([^}]*)\\}`).exec(css)?.[1] ?? "";
    /** The colour of the last declaration of `property`, empty when it names no token. */
    const drawn = (declarations: string, property: RegExp): string => {
      const value = [...declarations.matchAll(property)].at(-1)?.[1] ?? "";
      return colours.get(/var\((--[\w-]+)\)/.exec(value)?.[1] ?? "") ?? "";
    };
    const off = rule(".switch");
    const states = { off, on: `${off}${rule(".switch:checked")}` };
    for (const [state, track] of Object.entries(states)) {
      const fill = drawn(track, /(?<![\w-])background(?:-color)?:([^;]*);/g);
      const outline = drawn(track, /(?<![\w-])border(?:-color)?:([^;]*);/g);
      for (const surface of ["--panel", "--tile"]) {
        const under = colours.get(surface) ?? "";
        const ratios = [fill, outline].map((colour) => (colour === "" ? 1 : contrast(colour, under)));
        expect(Math.max(...ratios), `a switch ${state} on ${surface}, ${theme}`).toBeGreaterThanOrEqual(3);
      }
    }
  });

  it.each(THEMES)("keeps the selection bar at 3:1 on every surface in the %s theme", (theme) => {
    expectContrast(theme, ["--marker"], 3);
  });

  // A placeholder says nothing, so no WCAG floor applies: 1.5:1 is what keeps it in sight on the plan it is drawn on.
  it.each(THEMES)("keeps the skeleton rows of a sheet visible on its plan in the %s theme", (theme) => {
    const share =
      /\.skel\s*\{[^}]*background:\s*color-mix\(in srgb, var\(--muted\) (\d+)%, transparent\)/.exec(css)?.[1];
    const colours = palette()[theme];
    const plan = colours.get("--side") ?? "";
    const drawn = mix(colours.get("--muted") ?? "", plan, Number(share) / 100);
    expect(contrast(drawn, plan), `.skel on --side, ${theme}`).toBeGreaterThanOrEqual(1.5);
  });

  it("pulses a skeleton row toward more contrast, never toward its plan", () => {
    const share = (from: RegExp): number => Number(from.exec(css)?.[1]);
    const base = share(/\.skel\s*\{[^}]*var\(--muted\) (\d+)%/);
    const pulse = /@keyframes skeleton-pulse\s*\{\s*50%\s*\{([^}]*)\}/.exec(css)?.[1] ?? "";

    expect(pulse).not.toMatch(/opacity/);
    expect(share(/@keyframes skeleton-pulse[^}]*var\(--muted\) (\d+)%/)).toBeGreaterThan(base);
  });

  it.each(THEMES)("keeps the mark cut out of a warning triangle readable in the %s theme", (theme) => {
    const colours = palette()[theme];
    const cut = colours.get("--panel") ?? "";
    // The bar and the dot are drawn in the pane colour, a graphical object.
    expect(contrast(cut, colours.get("--warn") ?? ""), `--panel on --warn, ${theme}`).toBeGreaterThanOrEqual(
      3,
    );
  });

  it("draws the cross of a failure white in light, as the mockup does, and at 3:1 on the red disc in both themes", () => {
    const { light, dark } = palette();
    expect(light.get("--fail-cut")).toBe("#ffffff");
    for (const [theme, colours] of [
      ["light", light],
      ["dark", dark],
    ] as const) {
      // White on the dark red would fall under 3:1, so the dark theme draws the cross in the colour of the pane.
      const ratio = contrast(colours.get("--fail-cut") ?? "", colours.get("--fail") ?? "");
      expect(ratio, `--fail-cut on --fail, ${theme}`).toBeGreaterThanOrEqual(3);
    }
  });

  it.each(THEMES)("keeps the count of a badge at 4.5:1 on its own tint in the %s theme", (theme) => {
    const colours = palette()[theme];
    for (const tone of ["fail", "warn"]) {
      const rule = new RegExp(`\\.badge-${tone} \\{([^}]*)\\}`).exec(css)?.[1] ?? "";
      const share = new RegExp(`color-mix\\(in srgb, var\\(--${tone}\\) (\\d+)%, transparent\\)`).exec(rule);
      const ink = colours.get(`--${tone}`) ?? "";
      const tint = mix(ink, colours.get("--panel") ?? "", Number(share?.[1] ?? Number.NaN) / 100);
      expect(contrast(ink, tint), `--${tone} on its badge, ${theme}`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("tints a selected row with the lime, at the share of each theme", () => {
    const blocks = themeBlocks();
    for (const theme of THEMES) {
      expect(blocks[theme], theme).toContain(
        `--selected: color-mix(in srgb, var(--brand-lime) ${Math.round(TINT[theme] * 100)}%, transparent);`,
      );
    }
  });
});

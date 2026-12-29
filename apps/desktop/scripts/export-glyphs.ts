/**
 * Draws the glyphs of the menu bar from their SVG sources: `bun scripts/export-glyphs.ts`.
 *
 * The sources in `glyphs/` ship as drawn. The 3 template glyphs of the icon are drawn 36 px tall (18 pt at 2x, 3 px per
 * unit of the 12x12 grid of the brand tile) in an image of 44 px, and the 3 state glyphs the lines of Needs you lead
 * with at 32 px (16 pt at 2x, the size of an image in a menu item), into `src-tauri/icons/`, where the app embeds them.
 * Run it again whenever a source changes and commit the PNGs with it.
 */
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { Resvg } from "@resvg/resvg-js";

/** The folder of the SVG sources. */
export const GLYPHS = new URL("../glyphs/", import.meta.url);

/** The folder the app embeds the PNGs from. */
export const ICONS = new URL("../src-tauri/icons/", import.meta.url);

/** The height of a glyph of the icon, in pixels. */
const ICON_HEIGHT = 36;

/**
 * The transparent margin above and below a glyph of the icon, in pixels. On macOS `tray-icon` reads a pixel as a point
 * and shrinks the image to 22 pt at most, and Tauri gives no way to pass it a scale. An image of 44 px is thus drawn at
 * 22 pt, which leaves the glyph its 18 pt.
 */
const ICON_MARGIN = 4;

/** The height of a state glyph in a menu item, in pixels. */
const ITEM_HEIGHT = 32;

/** Each source, the PNG it becomes, its height and its margin, in the order the app names them. */
const EXPORTS = [
  ["mark.svg", "tray-mark.png", ICON_HEIGHT, ICON_MARGIN],
  ["mark-needs-you.svg", "tray-mark-needs-you.png", ICON_HEIGHT, ICON_MARGIN],
  ["outline.svg", "tray-outline.png", ICON_HEIGHT, ICON_MARGIN],
  ["menu-failure.svg", "menu-failure.png", ITEM_HEIGHT, 0],
  ["menu-foreign.svg", "menu-foreign.png", ITEM_HEIGHT, 0],
  ["menu-ended.svg", "menu-ended.png", ITEM_HEIGHT, 0],
] as const;

/** Draws `svg` as a PNG `height` pixels tall, with `margin` transparent pixels more above and below. */
function draw(svg: Buffer, height: number, margin: number): Buffer {
  const glyph = new Resvg(svg, { fitTo: { mode: "height", value: height } }).render();
  if (margin === 0) {
    return glyph.asPng();
  }
  const size = `width="${glyph.width}" height="${glyph.height}"`;
  const href = `data:image/png;base64,${glyph.asPng().toString("base64")}`;
  return new Resvg(
    `<svg xmlns="http://www.w3.org/2000/svg" width="${glyph.width}" height="${glyph.height + 2 * margin}"><image y="${margin}" ${size} href="${href}"/></svg>`,
  )
    .render()
    .asPng();
}

/** Exports every glyph of `sources` as a PNG into `out`, and returns the paths it wrote. */
export async function exportGlyphs(sources: URL, out: string | URL): Promise<string[]> {
  const folder = typeof out === "string" ? out : fileURLToPath(out);
  await mkdir(folder, { recursive: true });
  const written: string[] = [];
  for (const [source, png, height, margin] of EXPORTS) {
    const svg = await readFile(new URL(source, sources));
    const path = join(folder, png);
    await writeFile(path, draw(svg, height, margin));
    written.push(path);
  }
  return written;
}

if (import.meta.main) {
  for (const path of await exportGlyphs(GLYPHS, ICONS)) {
    console.log(path);
  }
}

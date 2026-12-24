import { browser, expect } from "@wdio/globals";

import { procly, stopDaemon, writeScene, type Scene } from "../environment";
import { showingText, textOf } from "../window";

/** The bar across the bottom of the window, which holds the status of the Daemon. */
const ACTION_BAR = 'footer[aria-label="Action bar"]';
/** Its left part, under the sidebar: the release of the Daemon and its glyph. */
const DAEMON = `${ACTION_BAR} .action-bar-daemon`;

describe("the status of the Daemon in the bottom bar", () => {
  let scene: Scene;

  before(async () => {
    scene = await writeScene("footer", "web");
  });

  after(async () => {
    await stopDaemon();
  });

  it("names the release the Daemon runs and the absolute time of the last Status, with a quiet glyph", async () => {
    const up = await procly(["up", "--json", scene.service], scene.path);
    expect(up.code).toBe(0);
    // The release is the one of the embedded `procly`, which started the Daemon: "procly 0.5.0".
    const version = (await procly(["--version"])).stdout.trim().split(" ").at(-1) ?? "";
    expect(version).not.toBe("");

    // The bar may still show what the Daemon of the flow before said, its version and its time included, with no glyph
    // when a tick met that Daemon stopping. Only the Daemon of this flow knows this scene's folder.
    await showingText('nav[aria-label="Worktrees"]', [scene.folder]);
    await showingText(DAEMON, [`Daemon ${version}`]);

    // An absolute time of day, never an age that would drift between two ticks.
    expect(await textOf(ACTION_BAR)).toMatch(/Status read at \d{2}:\d{2}:\d{2}/);
    const glyph = await browser.execute(
      (css: string) => document.querySelector(`${css} svg`)?.getAttribute("data-glyph") ?? null,
      DAEMON,
    );
    expect(glyph).toBe("healthy");
    expect(await textOf('nav[aria-label="Worktrees"]')).not.toContain("Daemon");
  });

  it("keeps the release whole under the sidebar in a font 15 percent wider than the default", async () => {
    await showingText(DAEMON, ["Daemon "]);
    // A font of another platform is wider than the system font of macOS. It is set on the element by script, since the
    // content security policy of the app refuses a style the page adds in its markup.
    const measure = await browser.execute((css: string) => {
      const part = document.querySelector<HTMLElement>(css);
      if (part === null) {
        return null;
      }
      part.style.setProperty("font-size", "12.65px", "important");
      const measured = {
        font: getComputedStyle(part).fontSize,
        overflow: part.scrollWidth - part.clientWidth,
      };
      part.style.removeProperty("font-size");
      return measured;
    }, DAEMON);

    expect(measure).not.toBeNull();
    // The font really was wider, so that the check below is not a no-op.
    expect(measure?.font).toBe("12.65px");
    expect(measure?.overflow).toBeLessThanOrEqual(0);
  });
});

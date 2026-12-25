import { browser, expect } from "@wdio/globals";

import { procly, reportedService, stopDaemon, writeScene, type Scene } from "../environment";
import { openingWorktree, press, showingText, showingTitle } from "../window";

/** The sheet the Release button opens, and the one that shows the report. */
const SHEET = "div.sheet";

describe("a Worktree released through its sheet", () => {
  let scene: Scene;

  before(async () => {
    scene = await writeScene("web-release", "web");
  });

  after(async () => {
    await stopDaemon();
  });

  it("reads what the release would do first, changes nothing until confirmed, then stops the Service", async () => {
    const up = await procly(["up", "--json", scene.service], scene.path);
    expect(up.code).toBe(0);
    expect((await reportedService(scene, scene.service))?.state).toBe("healthy");

    // The Worktree is found by its folder. Every scene is on `main`, and until its next answer the window may still
    // list the Worktree of the flow before, whose release would stop nothing. The sheet names it by its folder too, as
    // the title line of its screen does.
    await openingWorktree(scene.folder);
    await browser.waitUntil(() => press("Release…"), { timeout: 60_000, interval: 500 });

    // The dry run names the Service it would stop and the logs it would delete, which the button names once it answered,
    // and the Daemon has not touched anything.
    await showingTitle("Release web-release?");
    const confirm = "Release and Delete Logs";
    await showingText(SHEET, ["Deletes the logs", "Will stop", scene.service, confirm]);
    expect((await reportedService(scene, scene.service))?.state).toBe("healthy");

    expect(await press(confirm)).toBe(true);

    await showingTitle("Released web-release");
    await showingText(SHEET, ["Stopped", scene.service]);
    // The real release stopped the Service and forgot it, so the Daemon lists it as a declared Service that never ran.
    await browser.waitUntil(async () => (await reportedService(scene, scene.service))?.state === "stopped", {
      timeout: 60_000,
      interval: 500,
      timeoutMsg: "the status never listed the Service as stopped after the release",
    });
    expect(await press("Done")).toBe(true);
  });
});

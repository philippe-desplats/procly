import { expect } from "@wdio/globals";

import { procly, stopDaemon, writeScene, type Scene } from "../environment";
import { openingOverview, showingTile } from "../window";

describe("a Service started with the CLI", () => {
  let scene: Scene;

  before(async () => {
    scene = await writeScene("web-app", "web");
  });

  after(async () => {
    await stopDaemon();
  });

  it("appears on the Overview as a tile of its Worktree, with its port and its state", async () => {
    const up = await procly(["up", "--json", scene.service], scene.path);
    expect(up.code).toBe(0);

    await openingOverview();
    await showingTile(scene.folder, [scene.service, String(scene.port), "healthy"]);
  });
});

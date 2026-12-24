import { describe, expect, it } from "vitest";

import { endedCounts, endedItems, endedWords, holdsNothing } from "./release";
import type { ReleaseReport } from "./protocol/ReleaseReport";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";

const exited = { kind: "exited", code: 1 } as const;

describe("the ended items a release forgets", () => {
  it("lists the ended Services and Jobs with how each ended, not the ones that run or restart", () => {
    const worktree: Pick<WorktreeStatus, "jobs" | "services"> = {
      jobs: [
        { id: "a", command: "make", cwd: "/p", state: "running" },
        { id: "b", command: "make", cwd: "/p", state: "ended", end: exited },
      ],
      services: [
        { service: "web", port: 1, reattached: false, started_at: 0, restartable: true, state: "healthy" },
        { service: "api", port: 2, reattached: false, started_at: 0, restartable: true, state: "restarting" },
        { service: "db", port: 3, reattached: false, started_at: 0, restartable: true, state: "starting" },
        {
          service: "old",
          port: null,
          reattached: false,
          started_at: 0,
          restartable: true,
          state: "ended",
          end: exited,
        },
      ],
    };

    expect(endedItems(worktree)).toEqual([
      { kind: "service", name: "old", word: "exited 1" },
      { kind: "job", name: "Job b", word: "exited 1" },
    ]);
    expect(endedCounts(endedItems(worktree))).toEqual({ jobs: 1, services: 1 });
  });

  it("words each kind alone, in the singular for one, and nothing when none is left", () => {
    expect(endedWords({ jobs: 2, services: 1 })).toBe("2 ended Jobs and 1 ended Service");
    expect(endedWords({ jobs: 1, services: 0 })).toBe("1 ended Job");
    expect(endedWords({ jobs: 0, services: 3 })).toBe("3 ended Services");
    expect(endedWords({ jobs: 0, services: 0 })).toBe("");
  });
});

describe("a release that holds nothing", () => {
  const empty: ReleaseReport = {
    worktree: "/p/app-idle",
    services: [],
    jobs: [],
    compose_services: [],
    leases: [],
    kept_leases: [],
    logical_resources: [],
    retention: [],
    deleted_output_directory: null,
    warnings: [],
  };

  it("holds nothing when it stops, lets go of, releases and applies nothing, whatever it keeps", () => {
    expect(
      holdsNothing({
        ...empty,
        logical_resources: [{ service: "db", driver: "postgres", resource: "dev", name: "app__app_idle" }],
      }),
    ).toBe(true);
  });

  it("does not hold nothing when it only applies a Retention policy, which may delete data", () => {
    expect(
      holdsNothing({
        ...empty,
        retention: [{ worktree: "/p/app-feature", service: "db", policy: "delete" }],
      }),
    ).toBe(false);
  });

  it("does not hold nothing when it only deletes the output directory, which holds the logs", () => {
    expect(
      holdsNothing({
        ...empty,
        deleted_output_directory: "/state/output/app_idle-5c2e0d6b8a41f7e3",
      }),
    ).toBe(false);
  });

  it("holds nothing from an older Daemon that leaves the output directory out of its report", () => {
    const { deleted_output_directory: _left_out, ...older } = empty;
    expect(holdsNothing(older as ReleaseReport)).toBe(true);
  });
});

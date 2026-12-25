import { useRef, type ReactNode } from "react";

import { BrandMark } from "./BrandMark";
import { CopyBox } from "./CopyBox";
import type { FailureKey, NeedsYou } from "./daemon";
import { NeedsYouSection, type LineActs } from "./NeedsYou";
import { overviewSummary } from "./overview-summary";
import type { JobStatus } from "./protocol/JobStatus";
import type { StatusReport } from "./protocol/StatusReport";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { TileGroups } from "./TileGroups";
import { TitleBar } from "./TitleBar";
import { useTileArrows } from "./useTileArrows";

/**
 * Whether the Overview has nothing to list: no line of Needs you, and no Service, Isolated Compose service or Job
 * anywhere. A Foreign process is a line of Needs you.
 */
export function overviewIsEmpty(
  needsYou: NeedsYou[],
  worktrees: WorktreeStatus[],
  outsideJobs: JobStatus[] = [],
): boolean {
  return (
    needsYou.length === 0 &&
    outsideJobs.length === 0 &&
    worktrees.every(
      (worktree) =>
        worktree.services.length === 0 &&
        (worktree.containers ?? []).length === 0 &&
        worktree.jobs.length === 0,
    )
  );
}

/**
 * The title line, with what the answer counts and when it was read, then "Needs you" pinned on top, then every item as a
 * tile of its Worktree. `at` is when the answer was read, the day the times are compared with. When nothing runs and
 * nothing needs the developer, the Overview says how to have the agents start something.
 */
export function Overview({
  report,
  at,
  needsYou,
  seen,
  controls,
  banner,
  ...acts
}: {
  report: StatusReport;
  at: number;
  needsYou: NeedsYou[];
  seen: FailureKey[];
  controls: ReactNode;
  banner: ReactNode;
} & LineActs) {
  const worktrees = report.repositories.flatMap((repository) => repository.worktrees);
  const nothingRuns = overviewIsEmpty(needsYou, worktrees, report.jobs_outside_repositories);
  const counts = overviewSummary(report);
  const items = useRef<HTMLElement>(null);
  useTileArrows(items);
  return (
    <section aria-label="Overview" ref={items}>
      <TitleBar
        title="Overview"
        className="overview-bar"
        filterable={!nothingRuns}
        beside={
          // The line may cut the counts, which the tooltip still gives whole.
          nothingRuns ? null : (
            <span className="overview-summary" title={counts}>
              {counts}
            </span>
          )
        }
      >
        {controls}
      </TitleBar>
      {banner}
      {nothingRuns ? (
        <NothingRunsYet />
      ) : (
        <>
          <NeedsYouSection lines={needsYou} report={report} seen={seen} {...acts} />
          <TileGroups report={report} needsYou={needsYou} seen={seen} at={at} />
        </>
      )}
    </section>
  );
}

/** The Overview of a Daemon that knows no Service: what appears here, and the command that steers the agents to Procly. */
function NothingRunsYet() {
  return (
    <div className="state-column overview-empty">
      <BrandMark />
      <h3 className="title">Nothing is running yet</h3>
      <p className="muted">
        Your coding agents start Services and Jobs through Procly, and they appear here. To steer them to
        Procly, install the Guard and the Rules block in a Repository.
      </p>
      <CopyBox text="procly agent install" />
    </div>
  );
}

import type { KeyboardEvent } from "react";

import type { FailureKey, NeedsYou } from "./daemon";
import { basename, worktreeTooltip } from "./labels";
import { isSeen, useFailed } from "./needs-you";
import type { ContainerStatus } from "./protocol/ContainerStatus";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { JobStatus } from "./protocol/JobStatus";
import type { ServiceStatus } from "./protocol/ServiceStatus";
import type { StatusReport } from "./protocol/StatusReport";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { counted } from "./overview-summary";
import { foreignDetail, RemovedMark } from "./Rows";
import { foreignId } from "./selection";
import { foreignWord, jobWord, serviceWord } from "./state";
import { Tile } from "./Tile";
import { isArrow, neighbour } from "./tile-grid";
import { leaseFact, serviceFacts } from "./tile-facts";

/**
 * Every item of the answer as tiles, grouped by Worktree, the Worktrees that need the developer first, in the order the
 * report lists them otherwise, then the Jobs outside any Repository. A group is left out when it holds nothing.
 */
export function TileGroups({
  report,
  needsYou,
  seen,
  at,
}: {
  report: StatusReport;
  needsYou: NeedsYou[];
  seen: FailureKey[];
  /** When the answer was read, the day the times are compared with. */
  at: number;
}) {
  const needy = new Set(needsYou.map((line) => line.worktree));
  const worktrees = report.repositories
    .flatMap((repository) => repository.worktrees)
    .filter((worktree) => itemsIn(worktree) > 0)
    .sort((a, b) => Number(needy.has(b.path)) - Number(needy.has(a.path)));
  return (
    <div className="tile-groups" onKeyDown={moveAcross}>
      {worktrees.map((worktree) => (
        <WorktreeGroup key={worktree.path} worktree={worktree} seen={seen} at={at} />
      ))}
      {report.jobs_outside_repositories.length === 0 ? null : (
        <section className="tile-group">
          <header className="tile-group-head">
            <h3 className="tile-group-name">Outside Repositories</h3>
          </header>
          <ul className="list tiles">
            {report.jobs_outside_repositories.map((job) => (
              <JobTile key={job.id} job={job} seen={seen} meta={job.cwd} />
            ))}
          </ul>
        </section>
      )}
    </div>
  );
}

/**
 * Moves from the tile that has the focus to the one the arrow key points at, and picks it, so that the developer browses
 * without the mouse. An arrow with a modifier, or on a port pill, is left alone.
 */
function moveAcross(event: KeyboardEvent<HTMLDivElement>): void {
  if (!isArrow(event.key) || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) {
    return;
  }
  const tiles = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(".tile-select")];
  const from = tiles.find((tile) => tile === event.target);
  if (from === undefined) {
    return;
  }
  event.preventDefault();
  const to = neighbour(from, tiles, event.key);
  to?.focus();
  to?.click();
}

function itemsIn(worktree: WorktreeStatus): number {
  return (
    worktree.services.length +
    (worktree.containers ?? []).length +
    worktree.jobs.length +
    (worktree.foreign ?? []).length
  );
}

/** "2 Services · 1 Job": what a group holds, by kind, the Compose services counted as Services. */
function groupCounts(worktree: WorktreeStatus): string {
  const counts: [number, string, string][] = [
    [worktree.services.length + (worktree.containers ?? []).length, "Service", "Services"],
    [worktree.jobs.length, "Job", "Jobs"],
    [(worktree.foreign ?? []).length, "Foreign process", "Foreign processes"],
  ];
  return counts
    .filter(([count]) => count > 0)
    .map(([count, one, many]) => counted(count, one, many))
    .join(" · ");
}

function WorktreeGroup({ worktree, seen, at }: { worktree: WorktreeStatus; seen: FailureKey[]; at: number }) {
  return (
    <section className="tile-group">
      <header className="tile-group-head" title={worktreeTooltip(worktree)}>
        <h3 className="tile-group-name mono">{basename(worktree.path)}</h3>
        {worktree.branch ? <span className="tile-group-branch mono">{worktree.branch}</span> : null}
        <RemovedMark worktree={worktree} />
        {worktree.main ? <span className="title-legend">Main worktree</span> : null}
        <span className="tile-group-counts">{groupCounts(worktree)}</span>
      </header>
      <ul className="list tiles">
        {worktree.services.map((service) => (
          <ServiceTile key={service.service} service={service} worktree={worktree.path} seen={seen} at={at} />
        ))}
        {(worktree.containers ?? []).map((container) => (
          <ComposeTile key={container.service} container={container} worktree={worktree.path} />
        ))}
        {worktree.jobs.map((job) => (
          <JobTile key={job.id} job={job} seen={seen} meta="" />
        ))}
        {(worktree.foreign ?? []).map((process) => (
          <ForeignTile key={foreignId(process)} process={process} worktree={worktree.path} />
        ))}
      </ul>
    </section>
  );
}

function ServiceTile({
  service,
  worktree,
  seen,
  at,
}: {
  service: ServiceStatus;
  worktree: string;
  seen: FailureKey[];
  at: number;
}) {
  const key: FailureKey = {
    kind: "service",
    worktree,
    service: service.service,
    started_at: service.started_at,
  };
  const failed = useFailed(key);
  const marked = isSeen(seen, key);
  return (
    <Tile
      target={{ kind: "service", worktree, service: service.service }}
      state={serviceWord(service, failed)}
      name={service.service}
      kind="Process"
      facts={serviceFacts(service, failed, at)}
      ports={service.port === null ? [] : [service.port]}
      seen={marked}
      failed={failed && !marked}
    />
  );
}

/** An Isolated Compose service: the answer lists the containers that run, and no other state of them. */
function ComposeTile({ container, worktree }: { container: ContainerStatus; worktree: string }) {
  return (
    <Tile
      target={{ kind: "compose", worktree, service: container.service }}
      state={{ word: "running", tone: "ok", glyph: "healthy" }}
      name={container.service}
      kind="Compose · Isolated"
      facts={{ meta: "", fact: leaseFact(container.port) }}
      ports={container.port === null ? [] : [container.port]}
    />
  );
}

/** A Job, which the answer gives no start time: its id names it, and `meta` says where it runs outside a Repository. */
function JobTile({ job, seen, meta }: { job: JobStatus; seen: FailureKey[]; meta: string }) {
  const key: FailureKey = { kind: "job", id: job.id };
  const failed = useFailed(key);
  const marked = isSeen(seen, key);
  return (
    <Tile
      target={{ kind: "job", id: job.id }}
      state={jobWord(job, failed)}
      name={job.command}
      kind="Job"
      facts={{ meta, fact: job.id }}
      seen={marked}
      failed={failed && !marked}
    />
  );
}

function ForeignTile({ process, worktree }: { process: ForeignProcess; worktree: string }) {
  return (
    <Tile
      target={{ kind: "foreign", worktree, process: foreignId(process) }}
      state={foreignWord()}
      word={false}
      name={process.kind === "process" ? process.command : process.name}
      kind="Foreign process"
      facts={{ meta: "", fact: foreignDetail(process) }}
      ports={process.ports}
    />
  );
}

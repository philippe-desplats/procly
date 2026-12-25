import type { FailureKey, NeedsYou } from "./daemon";
import { matchedCount, matchesEnded, matchesOutsideJob, matchingItems, useFilter } from "./filter";
import { NoMatch } from "./FilterField";
import { basename, worktreeTooltip } from "./labels";
import { isSeen, useFailed } from "./needs-you";
import type { ContainerStatus } from "./protocol/ContainerStatus";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { JobStatus } from "./protocol/JobStatus";
import type { ServiceStatus } from "./protocol/ServiceStatus";
import type { StatusReport } from "./protocol/StatusReport";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { counted } from "./overview-summary";
import { foreignDetail, foreignName, RemovedMark } from "./Rows";
import { foreignId } from "./selection";
import { foreignWord, jobWord, serviceWord } from "./state";
import { Tile } from "./Tile";
import { leaseFact, serviceFacts } from "./tile-facts";

/**
 * Every item of the answer as tiles, grouped by Worktree, the Worktrees that need the developer first, in the order the
 * report lists them otherwise, then the Jobs outside any Repository. While a filter is on, each group draws the items
 * it keeps and says how many that is. A group is left out when it has nothing to draw.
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
  const { query } = useFilter();
  const needy = new Set(needsYou.map((line) => line.worktree));
  const worktrees = report.repositories
    .flatMap((repository) => repository.worktrees)
    .map((worktree) => ({ worktree, kept: matchingItems(worktree, query) }))
    .filter(({ kept }) => kept.shown > 0)
    .sort((a, b) => Number(needy.has(b.worktree.path)) - Number(needy.has(a.worktree.path)));
  const outside = report.jobs_outside_repositories.filter((job) => matchesOutsideJob(query, job));
  const matched = worktrees.reduce((total, { kept }) => total + kept.shown, outside.length);
  if (query !== "" && matched === 0) {
    // What the last Daemon stop ended has a line in Needs you and no tile, so its match shows above.
    const above = report.repositories.some((repository) =>
      repository.worktrees.some((worktree) => matchesEnded(query, worktree)),
    );
    return above ? null : <NoMatch />;
  }
  return (
    <div className="tile-groups">
      {query === "" ? null : (
        <p role="status" className="filter-count">
          {`${String(matched)} matching "${query}"`}
        </p>
      )}
      {worktrees.map(({ worktree, kept }) => (
        <WorktreeGroup key={worktree.path} worktree={worktree} kept={kept} seen={seen} at={at} />
      ))}
      {outside.length === 0 ? null : (
        <section className="tile-group">
          <header className="tile-group-head">
            <h3 className="tile-group-name">Outside Repositories</h3>
            {query === "" ? null : (
              <span className="tile-group-counts">
                {matchedCount(outside.length, report.jobs_outside_repositories.length)}
              </span>
            )}
          </header>
          <ul className="list tiles">
            {outside.map((job) => (
              <JobTile key={job.id} job={job} seen={seen} meta={job.cwd} />
            ))}
          </ul>
        </section>
      )}
    </div>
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

function WorktreeGroup({
  worktree,
  kept,
  seen,
  at,
}: {
  worktree: WorktreeStatus;
  /** The items the group draws, those the filter keeps. */
  kept: ReturnType<typeof matchingItems>;
  seen: FailureKey[];
  at: number;
}) {
  const { query } = useFilter();
  return (
    <section className="tile-group">
      <header className="tile-group-head" title={worktreeTooltip(worktree)}>
        <h3 className="tile-group-name mono">{basename(worktree.path)}</h3>
        {worktree.branch ? <span className="tile-group-branch mono">{worktree.branch}</span> : null}
        <RemovedMark worktree={worktree} />
        {worktree.main ? <span className="title-legend">Main worktree</span> : null}
        <span className="tile-group-counts">
          {query === "" ? groupCounts(worktree) : matchedCount(kept.shown, kept.total)}
        </span>
      </header>
      <ul className="list tiles">
        {kept.services.map((service) => (
          <ServiceTile key={service.service} service={service} worktree={worktree} seen={seen} at={at} />
        ))}
        {kept.containers.map((container) => (
          <ComposeTile key={container.service} container={container} worktree={worktree.path} />
        ))}
        {kept.jobs.map((job) => (
          <JobTile key={job.id} job={job} seen={seen} meta="" />
        ))}
        {kept.foreign.map((process) => (
          <ForeignTile key={foreignId(process)} process={process} worktree={worktree.path} />
        ))}
      </ul>
    </section>
  );
}

export function ServiceTile({
  service,
  worktree,
  seen,
  at,
}: {
  service: ServiceStatus;
  /** The Worktree of the Service, whose list of what the last Daemon stop ended the tile tells of. */
  worktree: WorktreeStatus;
  seen: FailureKey[];
  at: number;
}) {
  const key: FailureKey = {
    kind: "service",
    worktree: worktree.path,
    service: service.service,
    started_at: service.started_at,
  };
  const failed = useFailed(key);
  const marked = isSeen(seen, key);
  const ended = worktree.ended_by_daemon_stop ?? null;
  // A Service a listed Group covered ended with it, and only the Group is listed.
  const endedByStop =
    ended !== null && [...ended.services, ...(ended.covered ?? [])].includes(service.service);
  return (
    <Tile
      target={{ kind: "service", worktree: worktree.path, service: service.service }}
      state={serviceWord(service, failed)}
      name={service.service}
      kind="Process"
      facts={serviceFacts(service, failed, at, endedByStop)}
      ports={service.port === null ? [] : [service.port]}
      seen={marked}
      failed={failed && !marked}
    />
  );
}

/** An Isolated Compose service: the answer lists the containers that run, and no other state of them. */
export function ComposeTile({ container, worktree }: { container: ContainerStatus; worktree: string }) {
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
export function JobTile({ job, seen, meta }: { job: JobStatus; seen: FailureKey[]; meta: string }) {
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

export function ForeignTile({ process, worktree }: { process: ForeignProcess; worktree: string }) {
  return (
    <Tile
      target={{ kind: "foreign", worktree, process: foreignId(process) }}
      state={foreignWord()}
      word={false}
      name={foreignName(process)}
      kind="Foreign process"
      facts={{ meta: "", fact: foreignDetail(process) }}
      ports={process.ports}
    />
  );
}

import type { ReactNode } from "react";

import type { FailureKey } from "./daemon";
import type { DoctorStore } from "./doctor";
import { WorktreeChecks } from "./DoctorScreen";
import { matchedCount, matchesFilter, matchingItems, useFilter } from "./filter";
import { NoMatch } from "./FilterField";
import { isSeen, useFailed } from "./needs-you";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { JobStatus } from "./protocol/JobStatus";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { ItemRow } from "./ItemRow";
import { ContainerRow, foreignDetail, foreignName, JobRow, ServiceRow } from "./Rows";
import { TitleBar } from "./TitleBar";
import { foreignId } from "./selection";
import { foreignWord, jobWord } from "./state";
import { WorktreeHeader } from "./WorktreeHeader";

/** The title over a list, which says how many of the list match while a filter is on. */
function ListTitle({ shown, total, children }: { shown: number; total: number; children: string }) {
  const { query } = useFilter();
  return (
    <h3 className="caption">
      {children}
      {query === "" ? null : <span className="matched"> {matchedCount(shown, total)}</span>}
    </h3>
  );
}

/** A Foreign process of the Worktree. A row picks it for the drawer, which gives the command to stop it by hand. */
function ForeignRow({ process, worktreePath }: { process: ForeignProcess; worktreePath: string }) {
  return (
    <ItemRow
      target={{ kind: "foreign", worktree: worktreePath, process: foreignId(process) }}
      seen={false}
      state={foreignWord()}
      name={foreignName(process)}
      mono
      detail={foreignDetail(process)}
      detailWhole={process.kind === "process"}
      ports={process.ports}
    />
  );
}

/** Whether nothing runs in the Worktree, so that its screen has no item to pick. */
export function worktreeIsEmpty(worktree: WorktreeStatus): boolean {
  return (
    worktree.services.length === 0 &&
    worktree.jobs.length === 0 &&
    (worktree.foreign ?? []).length === 0 &&
    (worktree.containers ?? []).length === 0
  );
}

/**
 * One Worktree in detail: what runs in it that Procly did not start, then its Services, its Isolated Compose services
 * and its Jobs. It draws what the status returns and nothing else, or what the filter keeps of it. A row picks the item
 * for the drawer, which holds the Stop and the Restart.
 */
export function WorktreeScreen({
  worktree,
  at,
  seen,
  doctor,
  controls,
  banner,
  onRelease,
  onNeedEditor,
}: {
  worktree: WorktreeStatus;
  at: number;
  seen: FailureKey[];
  doctor: DoctorStore;
  /** The end of the title line: when the answer was read, and Refresh. */
  controls: ReactNode;
  /** The notice the screen draws under its title line, nothing when there is none. */
  banner: ReactNode;
  /**
   * Opens the release sheet. The app holds the sheet, not this screen: a release can leave the Daemon with nothing to
   * report for the Worktree, and the screen is gone by then while the sheet still shows the result.
   */
  onRelease: (worktree: WorktreeStatus) => void;
  /** Open in Editor found no editor set: the app sends the developer to the field that names one. */
  onNeedEditor: () => void;
}) {
  const { query } = useFilter();
  const kept = matchingItems(worktree, query);
  const { foreign, services, containers, jobs } = kept;
  const nothingMatches = query !== "" && kept.shown === 0 && !worktreeIsEmpty(worktree);
  return (
    <section>
      <WorktreeHeader
        key={worktree.path}
        worktree={worktree}
        controls={controls}
        onNeedEditor={onNeedEditor}
      />
      {banner}
      <div className="actions-row release-row">
        <button
          type="button"
          className="button"
          onClick={() => {
            onRelease(worktree);
          }}
        >
          Release…
        </button>
      </div>
      {worktreeIsEmpty(worktree) ? <p className="muted">Nothing runs in this Worktree.</p> : null}
      {nothingMatches ? <NoMatch /> : null}
      {foreign.length > 0 ? (
        <>
          <ListTitle shown={foreign.length} total={(worktree.foreign ?? []).length}>
            Foreign processes
          </ListTitle>
          <ul className="list">
            {foreign.map((process) => (
              <ForeignRow key={foreignId(process)} process={process} worktreePath={worktree.path} />
            ))}
          </ul>
        </>
      ) : null}
      {services.length + containers.length > 0 ? (
        <>
          <ListTitle
            shown={services.length + containers.length}
            total={worktree.services.length + (worktree.containers ?? []).length}
          >
            Services
          </ListTitle>
          <ul className="list">
            {services.map((service) => (
              <ServiceRow
                key={service.service}
                service={service}
                worktreePath={worktree.path}
                at={at}
                seen={seen}
              />
            ))}
            {containers.map((container) => (
              <ContainerRow key={container.service} container={container} worktreePath={worktree.path} />
            ))}
          </ul>
        </>
      ) : null}
      {jobs.length > 0 ? (
        <>
          <ListTitle shown={jobs.length} total={worktree.jobs.length}>
            Jobs
          </ListTitle>
          <ul className="list">
            {jobs.map((job) => (
              <JobRow key={job.id} job={job} seen={seen} />
            ))}
          </ul>
        </>
      ) : null}
      <WorktreeChecks store={doctor} path={worktree.path} />
    </section>
  );
}

/**
 * A Job of the screen outside any Repository, with the directory it started in. A row picks it for the drawer,
 * which follows its output as for any other Job.
 */
function OutsideJobRow({ job, seen }: { job: JobStatus; seen: FailureKey[] }) {
  const key: FailureKey = { kind: "job", id: job.id };
  const marked = isSeen(seen, key);
  const failed = useFailed(key);
  return (
    <ItemRow
      target={{ kind: "job", id: job.id }}
      seen={marked}
      state={jobWord(job, failed)}
      name={job.command}
      mono
      where={<span className="mono">{job.cwd}</span>}
    >
      <span className="caption mono">{job.id}</span>
    </ItemRow>
  );
}

/**
 * The Jobs started in a directory outside any Repository. They have no Worktree, so nothing here stops them, and a row
 * picks the Job for the drawer.
 */
export function OutsideRepositoriesScreen({
  jobs,
  seen,
  controls,
}: {
  jobs: JobStatus[];
  seen: FailureKey[];
  /** The time of the last answer and the button that asks for another, which every screen carries on its title line. */
  controls: ReactNode;
}) {
  const { query } = useFilter();
  const kept = jobs.filter((job) => matchesFilter(query, job.command, null, []));
  return (
    <section aria-label="Outside Repositories">
      <TitleBar title="Outside Repositories">{controls}</TitleBar>
      {kept.length === 0 ? (
        <NoMatch />
      ) : (
        <>
          <ListTitle shown={kept.length} total={jobs.length}>
            Jobs started from a directory in no git Repository
          </ListTitle>
          <ul className="list">
            {kept.map((job) => (
              <OutsideJobRow key={job.id} job={job} seen={seen} />
            ))}
          </ul>
        </>
      )}
    </section>
  );
}

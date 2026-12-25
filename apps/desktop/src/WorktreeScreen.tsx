import { useId, useRef, type ReactNode } from "react";

import type { FailureKey } from "./daemon";
import type { DoctorStore } from "./doctor";
import { WorktreeChecks } from "./DoctorScreen";
import { EndedSection } from "./EndedByDaemonStop";
import { FactIcon } from "./FactIcon";
import { matchedCount, matchesEnded, matchesOutsideJob, matchingItems, useFilter } from "./filter";
import { NoMatch } from "./FilterField";
import { GlyphMark } from "./Glyph";
import type { JobStatus } from "./protocol/JobStatus";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { Section } from "./Section";
import { ComposeTile, ForeignTile, JobTile, ServiceTile } from "./TileGroups";
import { TitleBar } from "./TitleBar";
import { foreignId } from "./selection";
import { useTileArrows } from "./useTileArrows";
import { WorktreeHeader } from "./WorktreeHeader";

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
 * How many Services the section holds, out of how many it has while a filter is on, and otherwise whether Compose
 * services are among them.
 */
function servicesMeta(shown: number, declared: number, containers: number, query: string): string {
  if (query !== "") {
    return matchedCount(shown, declared);
  }
  return containers === 0 ? String(shown) : `${String(shown)}, Compose services included`;
}

/** What the screen says when nothing runs, and where what a Removed Worktree left behind waits. */
function NothingRuns({ listed }: { listed: boolean }) {
  return (
    <div className="worktree-empty">
      <GlyphMark glyph="ended" />
      <h3 className="title">Nothing runs in this Worktree.</h3>
      <p className="muted">
        {listed ? (
          <>
            Its Services and Jobs appear here once an agent or you start them with{" "}
            <code className="mono">procly up</code>.
          </>
        ) : (
          "Git no longer lists it. What it left behind, Leases, databases and volumes, waits in Orphans."
        )}
      </p>
    </div>
  );
}

/**
 * One Worktree in detail: what runs in it that Procly did not start, then its Services, its Isolated Compose services
 * among them, and its Jobs, as tiles, then its Doctor checks. It draws what the status returns and nothing else, or
 * what the filter keeps of it. A tile picks the item for the drawer, which holds the Stop and the Restart.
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
  onShowOrphans,
  onChanged,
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
  /** Takes to the Orphans, where what a Removed Worktree left behind waits. */
  onShowOrphans: () => void;
  /** Asks the poller for a fresh answer after a Dismiss. */
  onChanged: () => void;
}) {
  const items = useRef<HTMLDivElement>(null);
  useTileArrows(items);
  const { query } = useFilter();
  const kept = matchingItems(worktree, query);
  const { foreign, containers, jobs } = kept;
  const services = kept.services.length + containers.length;
  const declared = worktree.services.length + (worktree.containers ?? []).length;
  const empty = worktreeIsEmpty(worktree);
  return (
    <section>
      <WorktreeHeader
        key={worktree.path}
        worktree={worktree}
        controls={controls}
        onNeedEditor={onNeedEditor}
        onRelease={() => {
          onRelease(worktree);
        }}
        onShowOrphans={onShowOrphans}
        filterable={!empty}
      />
      {banner}
      <EndedSection worktree={worktree} onChanged={onChanged} />
      {empty ? <NothingRuns listed={worktree.listed} /> : null}
      {query !== "" && kept.shown === 0 && !empty && !matchesEnded(query, worktree) ? <NoMatch /> : null}
      <div ref={items}>
        {foreign.length === 0 ? null : (
          <Section
            title="Foreign processes"
            badges={<span className="badge badge-warn">{foreign.length}</span>}
            meta={
              query === ""
                ? "Procly never stops a process it did not start"
                : matchedCount(foreign.length, (worktree.foreign ?? []).length)
            }
          >
            <ul className="list tiles">
              {foreign.map((process) => (
                <ForeignTile key={foreignId(process)} process={process} worktree={worktree.path} />
              ))}
            </ul>
          </Section>
        )}
        {services === 0 ? null : (
          <Section title="Services" meta={servicesMeta(services, declared, containers.length, query)}>
            <ul className="list tiles">
              {kept.services.map((service) => (
                <ServiceTile
                  key={service.service}
                  service={service}
                  worktree={worktree.path}
                  seen={seen}
                  at={at}
                />
              ))}
              {containers.map((container) => (
                <ComposeTile key={container.service} container={container} worktree={worktree.path} />
              ))}
            </ul>
          </Section>
        )}
        {jobs.length === 0 ? null : (
          <Section
            title="Jobs"
            meta={query === "" ? String(jobs.length) : matchedCount(jobs.length, worktree.jobs.length)}
          >
            <ul className="list tiles">
              {jobs.map((job) => (
                <JobTile key={job.id} job={job} seen={seen} meta="" />
              ))}
            </ul>
          </Section>
        )}
      </div>
      <WorktreeChecks store={doctor} path={worktree.path} listed={worktree.listed} />
    </section>
  );
}

/** The Jobs started in one directory outside any Repository, under the directory, which names their list. */
function DirectoryJobs({
  directory,
  jobs,
  seen,
}: {
  directory: string;
  jobs: JobStatus[];
  seen: FailureKey[];
}) {
  const heading = useId();
  return (
    <div className="tile-group">
      <header className="tile-group-head">
        <FactIcon icon="folder" />
        <span id={heading} className="tile-group-branch mono" title={directory}>
          {directory}
        </span>
      </header>
      <ul className="list tiles" aria-labelledby={heading}>
        {jobs.map((job) => (
          <JobTile key={job.id} job={job} seen={seen} meta="" />
        ))}
      </ul>
    </div>
  );
}

/**
 * The Jobs started in a directory outside any Repository, as tiles grouped by that directory. They have no Worktree, so
 * nothing here stops them, and a tile picks the Job for the drawer.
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
  const groups = useRef<HTMLDivElement>(null);
  useTileArrows(groups);
  const { query } = useFilter();
  const kept = jobs.filter((job) => matchesOutsideJob(query, job));
  const directories = [...new Set(kept.map((job) => job.cwd))];
  return (
    <section aria-label="Outside Repositories">
      <TitleBar
        title="Outside Repositories"
        className="outside-bar"
        under="Jobs started from a directory in no git Repository"
        filterable
      >
        {controls}
      </TitleBar>
      {kept.length === 0 ? (
        <NoMatch />
      ) : (
        <Section
          title="Jobs"
          meta={query === "" ? String(jobs.length) : matchedCount(kept.length, jobs.length)}
        >
          <div ref={groups}>
            {directories.map((directory) => (
              <DirectoryJobs
                key={directory}
                directory={directory}
                jobs={kept.filter((job) => job.cwd === directory)}
                seen={seen}
              />
            ))}
          </div>
        </Section>
      )}
      <p className="foot-note">
        A Job started outside a Repository holds no Lease. Its folder is not a Worktree, so nothing releases
        it.
      </p>
    </section>
  );
}

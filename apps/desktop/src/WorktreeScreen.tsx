import { useId, useRef, type ReactNode } from "react";

import type { FailureKey } from "./daemon";
import type { DoctorStore } from "./doctor";
import { WorktreeChecks } from "./DoctorScreen";
import { FactIcon } from "./FactIcon";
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
 * among them, and its Jobs, as tiles, then its Doctor checks. It draws what the status returns and nothing else. A tile
 * picks the item for the drawer, which holds the Stop and the Restart.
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
}) {
  const items = useRef<HTMLDivElement>(null);
  useTileArrows(items);
  const foreign = worktree.foreign ?? [];
  const containers = worktree.containers ?? [];
  const services = worktree.services.length + containers.length;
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
      />
      {banner}
      {worktreeIsEmpty(worktree) ? <NothingRuns listed={worktree.listed} /> : null}
      <div ref={items}>
        {foreign.length === 0 ? null : (
          <Section
            title="Foreign processes"
            badges={<span className="badge badge-warn">{foreign.length}</span>}
            meta="Procly never stops a process it did not start"
          >
            <ul className="list tiles">
              {foreign.map((process) => (
                <ForeignTile key={foreignId(process)} process={process} worktree={worktree.path} />
              ))}
            </ul>
          </Section>
        )}
        {services === 0 ? null : (
          <Section
            title="Services"
            meta={
              containers.length === 0 ? String(services) : `${String(services)}, Compose services included`
            }
          >
            <ul className="list tiles">
              {worktree.services.map((service) => (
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
        {worktree.jobs.length === 0 ? null : (
          <Section title="Jobs" meta={String(worktree.jobs.length)}>
            <ul className="list tiles">
              {worktree.jobs.map((job) => (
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
  const directories = [...new Set(jobs.map((job) => job.cwd))];
  return (
    <section aria-label="Outside Repositories">
      <TitleBar title="Outside Repositories" under="Jobs started from a directory in no git Repository">
        {controls}
      </TitleBar>
      <Section title="Jobs" meta={String(jobs.length)}>
        <div ref={groups}>
          {directories.map((directory) => (
            <DirectoryJobs
              key={directory}
              directory={directory}
              jobs={jobs.filter((job) => job.cwd === directory)}
              seen={seen}
            />
          ))}
        </div>
      </Section>
      <p className="foot-note">
        A Job started outside a Repository holds no Lease. Its folder is not a Worktree, so nothing releases
        it.
      </p>
    </section>
  );
}

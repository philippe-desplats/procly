import { useContext, useState } from "react";

import type { DaemonSnapshot, FailureKey, NeedsYou } from "./daemon";
import type { DoctorState } from "./doctor";
import { GlyphMark } from "./Glyph";
import { basename, needsYouCount, repositoryLabel, worktreeTooltip } from "./labels";
import { FailuresContext, reasonOf, type WorktreeReason } from "./needs-you";
import type { OrphanScan } from "./orphan-scan";
import type { RepositoryStatus } from "./protocol/RepositoryStatus";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { RemovedMark } from "./Rows";
import { MOST_GLYPHS, sidebarItems, stateCounts, type SidebarItem } from "./sidebar-items";
import { SidebarFooter } from "./SidebarFooter";

/** From this many Worktrees the sidebar is compact. */
const COMPACT_FROM = 7;

/** "1 Job", "2 Jobs": what the Outside Repositories entry holds, which is only drawn while a Job runs there. */
function jobsOutside(count: number): string {
  return `${count} ${count === 1 ? "Job" : "Jobs"}`;
}

export function Sidebar({
  snapshot,
  repositories,
  current,
  settings,
  checking,
  orphans,
  outside,
  outsideJobs,
  updatedAt,
  doctor,
  orphanScan,
  needsYou,
  onSelect,
  onWorktreeMenu,
  onOverview,
  onOrphans,
  onOutside,
  onDoctor,
  onSettings,
}: {
  snapshot: DaemonSnapshot;
  repositories: RepositoryStatus[];
  current: WorktreeStatus | null;
  settings: boolean;
  checking: boolean;
  orphans: boolean;
  outside: boolean;
  /** How many Jobs started outside any Repository: the entry is drawn only when there is one. */
  outsideJobs: number;
  /** When the poller last read a Status, `null` while none was read. */
  updatedAt: number | null;
  /** The last run of doctor for the machine, which the footer counts the problems of. */
  doctor: DoctorState;
  /** The last dry run of `Gc`, which the footer counts the Orphans of. */
  orphanScan: OrphanScan;
  /** The items of Needs you, the same list the Overview pins on top. */
  needsYou: NeedsYou[];
  onSelect: (path: string) => void;
  /** Shows the context menu of a Worktree, which a right-click on its entry asks for. */
  onWorktreeMenu: (worktree: WorktreeStatus) => void;
  onOverview: () => void;
  onOrphans: () => void;
  onOutside: () => void;
  onDoctor: () => void;
  onSettings: () => void;
}) {
  return (
    <>
      <div className="sidebar-scroll">
        <button
          type="button"
          className="row"
          aria-current={
            current === null && !settings && !orphans && !outside && !checking ? "true" : undefined
          }
          onClick={onOverview}
        >
          <span className="row-name">Overview</span>
          {needsYou.length === 0 ? null : <span className="row-count">{needsYouCount(needsYou.length)}</span>}
        </button>
        <SidebarWorktrees
          snapshot={snapshot}
          repositories={repositories}
          current={current}
          needsYou={needsYou}
          seen={snapshot.kind === "status" ? snapshot.seen : []}
          onSelect={onSelect}
          onMenu={onWorktreeMenu}
        />
        {outsideJobs === 0 ? null : (
          <section className="group" aria-labelledby="outside-repositories">
            <h2 id="outside-repositories" className="group-title">
              Outside Repositories
            </h2>
            <button
              type="button"
              className="row"
              aria-current={outside ? "true" : undefined}
              onClick={onOutside}
            >
              <span className="row-name">{jobsOutside(outsideJobs)}</span>
            </button>
          </section>
        )}
      </div>
      <SidebarFooter
        updatedAt={updatedAt}
        doctor={doctor}
        orphans={orphanScan}
        checking={checking}
        orphansOpen={orphans}
        settings={settings}
        onDoctor={onDoctor}
        onOrphans={onOrphans}
        onSettings={onSettings}
      />
    </>
  );
}

function SidebarWorktrees({
  snapshot,
  repositories,
  current,
  needsYou,
  seen,
  onSelect,
  onMenu,
}: {
  snapshot: DaemonSnapshot;
  repositories: RepositoryStatus[];
  current: WorktreeStatus | null;
  needsYou: NeedsYou[];
  seen: FailureKey[];
  onSelect: (path: string) => void;
  onMenu: (worktree: WorktreeStatus) => void;
}) {
  const failures = useContext(FailuresContext);
  // The Repositories whose Removed Worktrees the developer unfolded.
  const [unfolded, setUnfolded] = useState<ReadonlySet<string>>(new Set<string>());
  if (snapshot.kind === "loading") {
    return <p className="caption">Reading the Daemon…</p>;
  }
  if (repositories.length === 0) {
    return <p className="caption">No Worktree.</p>;
  }
  const count = repositories.reduce((total, repository) => total + repository.worktrees.length, 0);
  const compact = count >= COMPACT_FROM;
  const list = (worktrees: WorktreeStatus[]) => (
    <ul className="list">
      {worktrees.map((worktree) => (
        <li key={worktree.path}>
          <WorktreeEntry
            worktree={worktree}
            compact={compact}
            current={worktree.path === current?.path}
            items={sidebarItems(worktree, failures, seen)}
            reason={reasonOf(needsYou, worktree.path)}
            onSelect={onSelect}
            onMenu={onMenu}
          />
        </li>
      ))}
    </ul>
  );
  const toggle = (repository: string): void => {
    setUnfolded((open) => {
      const next = new Set(open);
      if (!next.delete(repository)) {
        next.add(repository);
      }
      return next;
    });
  };
  return (
    <>
      {repositories.map((repository) => {
        // The compact sidebar folds the Removed Worktrees of each Repository under their count, but never one that needs
        // the developer.
        const folded = compact
          ? repository.worktrees.filter(
              (worktree) => !worktree.listed && reasonOf(needsYou, worktree.path) === null,
            )
          : [];
        // The one open in the center stays on show.
        const open =
          unfolded.has(repository.git_common_dir) ||
          folded.some((worktree) => worktree.path === current?.path);
        return (
          <section key={repository.git_common_dir} className="group">
            <h2 className="group-title">{repositoryLabel(repository.git_common_dir)}</h2>
            {list(repository.worktrees.filter((worktree) => !folded.includes(worktree)))}
            {folded.length === 0 ? null : (
              <button
                type="button"
                className="row row-fold"
                // Each Repository has its own fold, which the count alone would not tell apart.
                aria-label={`${String(folded.length)} Removed in ${repositoryLabel(repository.git_common_dir)}`}
                aria-expanded={open}
                onClick={() => {
                  toggle(repository.git_common_dir);
                }}
              >
                {`${String(folded.length)} Removed`}
              </button>
            )}
            {open ? list(folded) : null}
          </section>
        );
      })}
    </>
  );
}

/** A glyph for each item of a Worktree, its state in a tooltip, or past 5 items a count per state. */
function ItemStates({ items }: { items: SidebarItem[] }) {
  if (items.length > MOST_GLYPHS) {
    const counts = stateCounts(items);
    return (
      <span className="row-summary" title={counts}>
        {counts}
      </span>
    );
  }
  return (
    <span className="row-glyphs">
      {items.map((item) => (
        <span key={item.key} className={`tone-${item.tone}`} title={`${item.name}, ${item.word}`}>
          <GlyphMark glyph={item.glyph} />
        </span>
      ))}
    </span>
  );
}

/**
 * What a screen reader reads for a Worktree: its folder, what it is, the state of each of its items, then why it needs
 * the developer. The glyphs carry the states by their shape alone, so the name says them in words.
 */
function spokenName(worktree: WorktreeStatus, items: SidebarItem[], reason: WorktreeReason | null): string {
  const said = [
    basename(worktree.path),
    ...(worktree.main ? ["Main worktree"] : []),
    ...(worktree.listed ? [] : ["Removed"]),
    ...items.map((item) => `${item.name} ${item.word}`),
  ].join(", ");
  if (reason === null) {
    return said;
  }
  const more = reason.more === 0 ? "" : `, and ${String(reason.more)} more`;
  return `${said}. Needs you: ${reason.text}${more}`;
}

/**
 * A Worktree of the sidebar: its folder and a glyph for each of its items, under them its branch, and under that why it
 * needs the developer when something does.
 */
function WorktreeEntry({
  worktree,
  compact,
  current,
  items,
  reason,
  onSelect,
  onMenu,
}: {
  worktree: WorktreeStatus;
  /** Whether the sidebar lists too many Worktrees to give each one its branch. */
  compact: boolean;
  /** Whether this Worktree is the one open in the center. */
  current: boolean;
  items: SidebarItem[];
  reason: WorktreeReason | null;
  onSelect: (path: string) => void;
  onMenu: (worktree: WorktreeStatus) => void;
}) {
  return (
    <button
      type="button"
      className="row row-worktree"
      // Read as the description of the entry, so it leaves out the reason, which the name says.
      title={worktreeTooltip(worktree)}
      aria-label={spokenName(worktree, items, reason)}
      aria-current={current ? "true" : undefined}
      onClick={() => {
        onSelect(worktree.path);
      }}
      onContextMenu={(event) => {
        // The native menu of the Worktree replaces the one of the webview. The center stays where it is.
        event.preventDefault();
        onMenu(worktree);
      }}
    >
      <span className="row-line">
        <span className="row-name mono">{basename(worktree.path)}</span>
        <RemovedMark worktree={worktree} />
        <ItemStates items={items} />
      </span>
      {compact ? null : (
        <span className="row-sub">
          {worktree.branch ? <span className="row-branch mono">{worktree.branch}</span> : null}
          {worktree.main ? <span className="caption row-legend">Main worktree</span> : null}
        </span>
      )}
      {reason === null ? null : (
        // The line is cut where the row ends, so its tooltip holds the whole of it.
        <span className={`row-reason tone-${reason.tone}`} title={`Needs you: ${reason.text}`}>
          <GlyphMark glyph={reason.glyph} />
          <span className="row-reason-text">{reason.text}</span>
          {reason.more === 0 ? null : <span className="row-reason-more">{`+${String(reason.more)}`}</span>}
        </span>
      )}
    </button>
  );
}

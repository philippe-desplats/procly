import { basename, worktreeTooltip } from "./labels";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";

/** Git no longer lists the Worktree, though the Daemon still runs something in it. */
export function RemovedMark({ worktree }: { worktree: WorktreeStatus }) {
  return worktree.listed ? null : <span className="mark">Removed</span>;
}

/** What names a Foreign process: its command, or the name of its container. */
export function foreignName(process: ForeignProcess): string {
  return process.kind === "process" ? process.command : process.name;
}

/** What a Foreign process leaves to say after its name, quietly: its pid, or the Compose project and service it is. */
export function foreignDetail(process: ForeignProcess): string {
  return process.kind === "process"
    ? `pid ${String(process.pid)}`
    : `${process.project} / ${process.service}`;
}

/**
 * The Worktree a row runs in, as the props of `ItemRow` that name it: its folder, since the folders of the Worktrees
 * of every Repository tell them apart, and its 3 names in the tooltip.
 */
export function worktreeWhere(worktree: WorktreeStatus) {
  return {
    where: (
      <>
        {basename(worktree.path)}
        <RemovedMark worktree={worktree} />
      </>
    ),
    whereTitle: worktreeTooltip(worktree),
  };
}

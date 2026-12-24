import type { FailureKey } from "./daemon";
import { isSeen, sameFailure } from "./needs-you";
import type { JobStatus } from "./protocol/JobStatus";
import type { ServiceStatus } from "./protocol/ServiceStatus";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { foreignId } from "./selection";
import { foreignWord, jobWord, serviceWord, type Glyph, type Tone } from "./state";

/** One Service, Compose service, Job or Foreign process of a Worktree, as the sidebar draws and names it. */
export interface SidebarItem {
  key: string;
  name: string;
  /** The word of its state, "exited 1". */
  word: string;
  tone: Tone;
  glyph: Glyph;
  /** Whether it is a failure the developer marked as Seen. */
  seen: boolean;
}

/** Past this many items the glyphs of a Worktree give way to a count per state. */
export const MOST_GLYPHS = 5;

/** The words of the count of each state, in the order the count lists them, the ones that need the developer first. */
const COUNTED: readonly [Tone, string][] = [
  ["fail", "failed"],
  ["warn", "busy or foreign"],
  ["ok", "ok"],
  ["muted", "running"],
  ["ended", "ended"],
];

/** "1 failed, 4 ok": how many items are in each state, a Seen failure counted as ended. */
export function stateCounts(items: SidebarItem[]): string {
  return COUNTED.flatMap(([tone, word]) => {
    const count = items.filter((item) => (item.seen ? "ended" : item.tone) === tone).length;
    return count === 0 ? [] : [`${String(count)} ${word}`];
  }).join(", ");
}

/**
 * The items of a Worktree, in the order its tiles take. `failures` and `seen` are Rust's: which ends are failures, and
 * which of them the developer marked as Seen, which keeps its shape and loses its red.
 */
export function sidebarItems(
  worktree: WorktreeStatus,
  failures: FailureKey[],
  seen: FailureKey[],
): SidebarItem[] {
  const failed = (key: FailureKey): boolean => failures.some((known) => sameFailure(known, key));
  const marked = (key: FailureKey): boolean => isSeen(seen, key);
  const service = (status: ServiceStatus): SidebarItem => {
    const key: FailureKey = {
      kind: "service",
      worktree: worktree.path,
      service: status.service,
      started_at: status.started_at,
    };
    const { word, tone, glyph } = serviceWord(status, failed(key));
    return item(`service:${status.service}`, status.service, { word, tone, glyph }, marked(key));
  };
  const job = (status: JobStatus): SidebarItem => {
    const key: FailureKey = { kind: "job", id: status.id };
    const { word, tone, glyph } = jobWord(status, failed(key));
    return item(`job:${status.id}`, status.command, { word, tone, glyph }, marked(key));
  };
  return [
    ...worktree.services.map(service),
    ...(worktree.containers ?? []).map((container) =>
      // The answer lists the Isolated containers that run, and no other state of them.
      item(
        `compose:${container.service}`,
        container.service,
        { word: "running", tone: "ok", glyph: "healthy" },
        false,
      ),
    ),
    ...worktree.jobs.map(job),
    ...(worktree.foreign ?? []).map((process) =>
      item(
        `foreign:${foreignId(process)}`,
        process.kind === "process" ? process.command : process.name,
        foreignWord(),
        false,
      ),
    ),
  ];
}

function item(
  key: string,
  name: string,
  state: Pick<SidebarItem, "word" | "tone" | "glyph">,
  seen: boolean,
): SidebarItem {
  return seen
    ? { key, name, seen, glyph: state.glyph, tone: "muted", word: `${state.word}, seen` }
    : { key, name, seen, ...state };
}

import { invoke } from "@tauri-apps/api/core";

import type { Response } from "./protocol/Response";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import type { Glyph, Tone } from "./state";

/** The look of what a Daemon stop ended: not a failure, so it is amber and the ring of an ended item, never red. */
export const ENDED_LOOK: { tone: Tone; glyph: Glyph } = { tone: "warn", glyph: "ended" };

/**
 * The command that starts again what a Daemon stop ended in `worktree`, when `service` is one of the Services it ended,
 * listed by name or covered by a listed Group, and `null` for any other.
 */
export function startCommandAfterStop(
  worktree: Pick<WorktreeStatus, "ended_by_daemon_stop">,
  service: string,
): string | null {
  const ended = worktree.ended_by_daemon_stop ?? null;
  if (ended === null || ![...ended.services, ...(ended.covered ?? [])].includes(service)) {
    return null;
  }
  return ended.start_command ?? null;
}

/**
 * Has the Daemon forget what its stops ended in the Worktree at `cwd`. It starts and stops nothing. Rejects with why
 * the Daemon refused.
 */
export async function dismissEnded(cwd: string): Promise<void> {
  const response = await invoke<Response>("dismiss_ended", { cwd });
  switch (response.response) {
    case "status":
      return;
    case "error":
      throw new Error(response.message);
    default:
      throw new Error(`unexpected answer from the Daemon: ${response.response}`);
  }
}

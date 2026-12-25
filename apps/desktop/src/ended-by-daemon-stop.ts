import { invoke } from "@tauri-apps/api/core";

import type { EndedByDaemonStop } from "./protocol/EndedByDaemonStop";
import type { Response } from "./protocol/Response";
import type { StateWord } from "./state";

/** The state of what a Daemon stop ended: not a failure, so it is amber and the ring of an ended item, never red. */
export function interruptedWord(word: string): StateWord {
  return { word, tone: "warn", glyph: "ended" };
}

/** What one line says of the list of a Worktree: its Services by name, or its Jobs by command when it holds no Service. */
export function endedStatement(ended: EndedByDaemonStop): {
  name: string;
  state: StateWord;
  /** How many Jobs were interrupted beside the Services, `null` when the name already tells them or there is none. */
  jobs: string | null;
} {
  const { services, jobs } = ended;
  if (services.length === 0) {
    return {
      name: jobs.map((job) => job.command).join(", "),
      state: interruptedWord("interrupted by the last Daemon stop"),
      jobs: null,
    };
  }
  return {
    name: services.join(", "),
    state: interruptedWord("ended by the last Daemon stop"),
    jobs:
      jobs.length === 0 ? null : `${String(jobs.length)} ${jobs.length === 1 ? "Job" : "Jobs"} interrupted`,
  };
}

/**
 * Has the Daemon forget what the last stop ended in the Worktree at `cwd`. It starts and stops nothing. Rejects with
 * why the Daemon refused.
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

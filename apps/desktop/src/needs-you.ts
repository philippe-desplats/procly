import { createContext, useContext } from "react";

import type { FailureKey, NeedsYou } from "./daemon";
import { endedStatement } from "./ended-by-daemon-stop";
import { foreignWord, jobEndWord, serviceEndWord, type Glyph, type Tone } from "./state";

/** Whether two keys name the same failure: a Service that started again is another one. */
export function sameFailure(a: FailureKey, b: FailureKey): boolean {
  switch (a.kind) {
    case "service":
      return (
        b.kind === "service" &&
        a.worktree === b.worktree &&
        a.service === b.service &&
        a.started_at === b.started_at
      );
    case "job":
      return b.kind === "job" && a.id === b.id;
    default: {
      const unhandled: never = a;
      throw new Error(`unhandled key: ${JSON.stringify(unhandled)}`);
    }
  }
}

/** Whether the developer marked the failure as Seen. Rust holds the set, the window only reads it. */
export function isSeen(seen: FailureKey[], key: FailureKey): boolean {
  return seen.some((marked) => sameFailure(marked, key));
}

/**
 * The key to send back to mark a line as Seen, nothing for what a Daemon stop ended, which is dismissed, nor for a
 * Foreign process, which is not an ended failure.
 */
export function failureKey(line: NeedsYou): FailureKey | null {
  switch (line.kind) {
    case "service":
      return { kind: "service", worktree: line.worktree, service: line.service, started_at: line.started_at };
    case "job":
      return { kind: "job", id: line.id };
    case "daemon_stop":
    case "foreign":
      return null;
    default: {
      const unhandled: never = line;
      throw new Error(`unhandled line: ${JSON.stringify(unhandled)}`);
    }
  }
}

/**
 * The failures of the answer on screen, as Rust decided them: every line of "Needs you" that is a failure, and every
 * failure marked as Seen. An ended Service or Job that is in neither ended in a routine way.
 */
export function failuresOf(needsYou: NeedsYou[], seen: FailureKey[]): FailureKey[] {
  return [...needsYou.flatMap((line) => failureKey(line) ?? []), ...seen];
}

/** The failures of the answer on screen, which the window provides to the rows, the tiles and the drawer that draw an end. */
export const FailuresContext = createContext<FailureKey[]>([]);

/** Whether the item `key` names ended in a failure, as Rust said it. */
export function useFailed(key: FailureKey | null): boolean {
  const failures = useContext(FailuresContext);
  return key !== null && failures.some((failure) => sameFailure(failure, key));
}

/** Why a Worktree needs the developer, in the words and the glyph of the item that says it. */
export interface Reason {
  text: string;
  tone: Tone;
  glyph: Glyph;
}

/** The reason of a Worktree: its first line of "Needs you", and how many more lines it has. */
export type WorktreeReason = Reason & { more: number };

/** What one line of "Needs you" says about itself: the item, then how it ended. */
function reasonOfLine(line: NeedsYou): Reason {
  switch (line.kind) {
    case "service": {
      // A line of "Needs you" that is not a Foreign process is a failure: Rust put it there.
      const { word, tone, glyph } = serviceEndWord(line.end, true);
      return { text: `${line.service} ${word}`, tone, glyph };
    }
    case "job": {
      const { word, tone, glyph } = jobEndWord(line.end, true);
      return { text: `${line.command} ${word}`, tone, glyph };
    }
    case "daemon_stop": {
      const { name, state } = endedStatement(line.ended);
      return { text: `${name} ${state.word}`, tone: state.tone, glyph: state.glyph };
    }
    case "foreign": {
      // The line reads alone under a label, with no process name before it, so it names the process instead of its state.
      const { tone, glyph } = foreignWord();
      return { text: "a process outside Procly", tone, glyph };
    }
    default: {
      const unhandled: never = line;
      throw new Error(`unhandled line: ${JSON.stringify(unhandled)}`);
    }
  }
}

/**
 * Why the Worktree at `path` needs the developer: its first failure in "Needs you", else its first other line, what
 * the last Daemon stop ended before a Foreign process, nothing when none sits in it. A failure comes first since it is
 * what broke, a Foreign process only stands in the way. A Job outside every Repository sits in no Worktree. A failure marked as Seen has left the list, so it says
 * nothing here either.
 */
export function reasonOf(needsYou: NeedsYou[], path: string): WorktreeReason | null {
  const here = needsYou.filter((line) => line.worktree === path);
  const first = here.find((line) => failureKey(line) !== null) ?? here[0];
  return first === undefined ? null : { ...reasonOfLine(first), more: here.length - 1 };
}

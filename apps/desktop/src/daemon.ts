import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type { AppFailure } from "./protocol/AppFailure";
import type { ClientFailure } from "./protocol/ClientFailure";
import type { ClientFailureKind } from "./protocol/ClientFailureKind";
import type { EndedByDaemonStop } from "./protocol/EndedByDaemonStop";
import type { EndedLabel } from "./protocol/EndedLabel";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { JobEnd } from "./protocol/JobEnd";
import type { ProtocolMismatch } from "./protocol/ProtocolMismatch";
import type { Response } from "./protocol/Response";
import type { ServiceEnd } from "./protocol/ServiceEnd";
import type { StatusReport } from "./protocol/StatusReport";

/** What identifies a failure, so that one that happens again is not taken for the one already seen. */
export type FailureKey =
  | { kind: "service"; worktree: string; service: string; started_at: number }
  | { kind: "job"; id: string };

/**
 * One line of "Needs you", derived in Rust: a failure that is not Seen, what a Daemon stop ended in a Worktree,
 * or a Foreign process.
 */
export type NeedsYou =
  | { kind: "service"; worktree: string; service: string; started_at: number; end: ServiceEnd }
  | { kind: "job"; worktree: string | null; id: string; command: string; end: JobEnd }
  | { kind: "ended_by_daemon_stop"; worktree: string; label: EndedLabel; ended: EndedByDaemonStop }
  | { kind: "foreign"; worktree: string; process: ForeignProcess };

/** What the window knows of the Daemon: the last answer of the poller, or why there is none. `at` is when it was read. */
export type DaemonSnapshot =
  | { kind: "loading" }
  | { kind: "status"; report: StatusReport; at: number; needsYou: NeedsYou[]; seen: FailureKey[] }
  | { kind: "no-daemon"; at: number }
  | { kind: "protocol-mismatch"; daemon: number; app: number; at: number }
  /** `unanswered` when the Daemon gave no answer at all, as opposed to one that is no Status. */
  | { kind: "failure"; message: string; at: number; unanswered: boolean };

/**
 * A command failure as the Rust side sends it: a `ClientFailure`, an `AppFailure` for a failure that is not the
 * client's, or a `ProtocolMismatch`. All 3 are exported from Rust, so the kinds cannot drift from what it writes.
 */
export type Failure = ClientFailure | AppFailure | ProtocolMismatch;

/** What the banner and the screen of a failure are headed by: a silence is not an answer that says why it failed. */
export function failureTitle(unanswered: boolean): string {
  return unanswered ? "The Daemon did not answer" : "The Daemon answered with an error";
}

/** What a rejected command says, whether the Rust side sent a `Failure` or something else broke. */
export function failureMessage(error: unknown): string {
  if (typeof error === "string") {
    return error;
  }
  if (
    typeof error === "object" &&
    error !== null &&
    "message" in error &&
    typeof error.message === "string"
  ) {
    return error.message;
  }
  return "unknown error";
}

/**
 * One tick of the poller, as the Rust side emits it: the time it was read, and the `Response` unchanged or why there is
 * none. "Needs you" and the Seen keys come next to it, derived once in Rust so the window and the menu agree.
 */
export type Update = { at_ms: number; needs_you: NeedsYou[]; seen: FailureKey[] } & (
  | { response: Response }
  | { failure: Failure }
);

/** The event the poller emits on each tick. */
export const DAEMON_UPDATE = "daemon-update";

/** The last answer of the Daemon, read through `useSyncExternalStore`. The window never polls, the poller of the app does. */
export interface DaemonStore {
  subscribe(listener: () => void): () => void;
  getSnapshot(): DaemonSnapshot;
  /** Starts following the poller, and returns what stops it. */
  start(): () => void;
  /** Asks the poller for a tick now. It changes nothing in the Daemon, and the answer comes back as any other tick. */
  refresh(): Promise<void>;
  /** Marks an ended failure as Seen. The app answers with a new update, and the Daemon is not asked anything. */
  markSeen(key: FailureKey): Promise<void>;
  /** Marks a Seen failure as Unseen, so that it needs the developer again. As for `markSeen`, the app answers with a new update. */
  markUnseen(key: FailureKey): Promise<void>;
  /** Starts the Daemon with the `procly` the app embeds. Only the developer's click calls it. Rejects with why it failed. */
  startDaemon(): Promise<void>;
  /** Stops the Daemon of another version, then starts the embedded one. Only a confirmed sheet calls it. Rejects with why it failed. */
  restartDaemon(): Promise<void>;
}

const NO_DAEMON: ClientFailureKind = "unreachable";
/**
 * A Daemon that runs gave no answer: it said nothing in time, or closed the connection before it answered. `NO_DAEMON`
 * gave none either.
 */
const NO_ANSWER: Failure["kind"][] = ["connection", "no_response"];

function fromResponse(update: Update, response: Response): DaemonSnapshot {
  const at = update.at_ms;
  switch (response.response) {
    case "status":
      return { kind: "status", report: response, at, needsYou: update.needs_you, seen: update.seen };
    case "error":
      return { kind: "failure", message: response.message, at, unanswered: false };
    default: {
      const message = `unexpected answer from the Daemon: ${response.response}`;
      return { kind: "failure", message, at, unanswered: false };
    }
  }
}

function fromUpdate(update: Update): DaemonSnapshot {
  if ("response" in update) {
    return fromResponse(update, update.response);
  }
  const { failure } = update;
  if (failure.kind === "protocol_mismatch") {
    return {
      kind: "protocol-mismatch",
      daemon: failure.daemon_protocol,
      app: failure.app_protocol,
      at: update.at_ms,
    };
  }
  return failure.kind === NO_DAEMON
    ? { kind: "no-daemon", at: update.at_ms }
    : {
        kind: "failure",
        message: failure.message,
        at: update.at_ms,
        unanswered: NO_ANSWER.includes(failure.kind),
      };
}

export function createDaemonStore(): DaemonStore {
  let snapshot: DaemonSnapshot = { kind: "loading" };
  const listeners = new Set<() => void>();

  function publish(next: DaemonSnapshot): void {
    snapshot = next;
    for (const listener of listeners) {
      listener();
    }
  }

  return {
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    getSnapshot: () => snapshot,
    start() {
      let stopped = false;
      let unlisten: (() => void) | null = null;
      void (async () => {
        // Listen first, so that no tick falls between the last answer and the first event.
        const off = await listen<Update>(DAEMON_UPDATE, (event) => {
          if (!stopped) {
            publish(fromUpdate(event.payload));
          }
        });
        if (stopped) {
          off();
          return;
        }
        unlisten = off;
        const last = await invoke<Update | null>("last_update");
        // A tick that arrived meanwhile is newer than the one the poller kept.
        if (!stopped && last !== null && snapshot.kind === "loading") {
          publish(fromUpdate(last));
        }
      })();
      return () => {
        stopped = true;
        unlisten?.();
      };
    },
    refresh: () => invoke("refresh"),
    markSeen: (key) => invoke("mark_seen", { key }),
    markUnseen: (key) => invoke("mark_unseen", { key }),
    startDaemon: () => invoke("start_daemon"),
    restartDaemon: () => invoke("restart_daemon"),
  };
}

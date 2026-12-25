import { invoke } from "@tauri-apps/api/core";

import { composeStatement } from "./inspect";
import { basename } from "./labels";
import { commandIn } from "./services";
import { jobEndWord, jobWord, runs, serviceEndText, serviceWord, type StateWord } from "./state";
import type { AppliedRetention } from "./protocol/AppliedRetention";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { ReleaseReport } from "./protocol/ReleaseReport";
import type { Response } from "./protocol/Response";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";

/** The command the sheet stands for, run from the Worktree it releases. */
export function releaseCommand(path: string): string {
  return commandIn(path, "worktree release");
}

function reportOf(response: Response): ReleaseReport {
  switch (response.response) {
    case "worktree_release":
      return response;
    case "error":
      throw new Error(response.message);
    default:
      throw new Error(`unexpected answer from the Daemon: ${response.response}`);
  }
}

/** Asks what releasing the Worktree at `path` would do, with `WorktreeRelease { dry_run: true }`. Nothing changes. */
export async function previewRelease(path: string): Promise<ReleaseReport> {
  return reportOf(await invoke<Response>("preview_release", { path }));
}

/** Releases the Worktree at `path`, with `WorktreeRelease { dry_run: false }`. */
export async function releaseWorktree(path: string): Promise<ReleaseReport> {
  return reportOf(await invoke<Response>("release_worktree", { path }));
}

/**
 * Whether Procly holds nothing in the Worktree: no Service or Job to stop, no Compose service to let go of, no Lease to
 * release, no Retention policy to apply, since one may delete the data of an Isolated container, and no output
 * directory to delete, since it holds the logs of the Worktree. A Lease or a Logical resource the release keeps is not
 * held, so it does not count. This is the test `ReleaseReport::released_nothing` makes in Rust, written over the same
 * fields because the window only has the JSON.
 */
export function holdsNothing(report: ReleaseReport): boolean {
  return (
    report.services.length === 0 &&
    report.jobs.length === 0 &&
    report.compose_services.length === 0 &&
    report.leases.length === 0 &&
    report.retention.length === 0 &&
    deletedDirectory(report) === null
  );
}

/**
 * The output directory of the Worktree the release deletes, or would delete, with the logs of its Services and Jobs.
 * Null when it keeps it, and when the Daemon is an older build of protocol 23 that leaves the key out.
 */
export function deletedDirectory(report: ReleaseReport): string | null {
  return report.deleted_output_directory ?? null;
}

/**
 * What a release deletes for good, as its report says it: the Isolated containers a Retention policy deletes with their
 * volumes, and the output directory with the logs. Null when it deletes nothing.
 */
export function lossOf(report: ReleaseReport): { button: string; callout: string } | null {
  const containers = report.retention;
  const logs = deletedDirectory(report) !== null;
  if (containers.length === 0 && !logs) {
    return null;
  }
  const counted =
    containers.length === 0
      ? []
      : [`${containers.length} Isolated ${containers.length === 1 ? "Container" : "Containers"}`];
  const button = `Release and Delete ${[...counted, ...(logs ? ["Logs"] : [])].join(" and ")}`;

  const named = containers.map(
    (applied) => `${applied.service} of the removed Worktree ${basename(applied.worktree)}`,
  );
  const clauses = [
    ...(named.length === 0
      ? []
      : [
          named.length === 1
            ? `the Isolated container ${named[0]}, with its volumes`
            : `the Isolated containers ${listOf(named)}, with their volumes`,
        ]),
    ...(logs ? ["the logs of the Services and Jobs of this Worktree"] : []),
  ];
  return { button, callout: `Deletes ${clauses.join(", and ")}.` };
}

/** "a", "a and b", "a, b and c". */
export function listOf(words: string[]): string {
  const last = words.at(-1) ?? "";
  return words.length > 1 ? `${words.slice(0, -1).join(", ")} and ${last}` : last;
}

/**
 * What a release does to the Isolated container of a Worktree already removed, worded from one entry of the report:
 * the removed Worktree, the Service and the Retention policy that deletes the container now. The Worktree being
 * released keeps its own container, so the line never says "its" of it.
 */
export function retentionLine(applied: AppliedRetention): string {
  return `applies Retention policy ${applied.policy} of ${applied.service} to the removed Worktree ${basename(applied.worktree)}, which deletes its Isolated container and its volumes`;
}

/** What a release does to a Foreign process of the Worktree: nothing, it is left running on the ports it holds. */
export function foreignLine(process: ForeignProcess): string {
  const what = process.kind === "process" ? `${process.command}, pid ${String(process.pid)}` : process.name;
  const ports =
    process.ports.length === 0
      ? ""
      : `: it keeps ${process.ports.length === 1 ? "port" : "ports"} ${process.ports.join(", ")}`;
  return `leaves ${what}, which Procly did not start${ports}`;
}

/** The ended Jobs and Services of a Worktree, which a release forgets. */
export interface Ended {
  jobs: number;
  services: number;
}

/** A Service, Isolated container or Job of a Worktree that runs, as the sheets of a release draw its line. */
export interface RunningItem {
  kind: "service" | "container" | "job";
  /** The name of the Service or the id of the Job, as the report of the release names it. */
  id: string;
  /** The name of the Service, or the command of the Job, which tells it better than its id. */
  name: string;
  state: StateWord;
}

/**
 * What the status holds as running for a Worktree, which the report of a release only names. The Daemon adds the
 * Services of its Isolated containers to the `services` of the report.
 */
export function runningItems(
  worktree: Pick<WorktreeStatus, "jobs" | "services" | "containers">,
): RunningItem[] {
  return [
    ...(worktree.containers ?? []).map((container) => ({
      kind: "container" as const,
      id: container.service,
      name: container.service,
      state: composeStatement(container).state,
    })),
    ...worktree.services.flatMap((service) =>
      runs(service)
        ? [
            {
              kind: "service" as const,
              id: service.service,
              name: service.service,
              state: serviceWord(service, false),
            },
          ]
        : [],
    ),
    ...worktree.jobs.flatMap((job) =>
      job.state === "running"
        ? [{ kind: "job" as const, id: job.id, name: job.command, state: jobWord(job, false) }]
        : [],
    ),
  ];
}

/** An ended Service or Job of a Worktree, as the plan of a release lists it. */
export interface EndedItem {
  kind: "service" | "job";
  name: string;
  /** How it ended, in the words of the rows of the window. */
  word: string;
}

/**
 * The ended Services and Jobs the status holds for a Worktree. The dry run lists only what runs, so the sheet reads
 * the rest from the status the window already has, with no request of its own.
 */
export function endedItems(worktree: Pick<WorktreeStatus, "jobs" | "services">): EndedItem[] {
  return [
    ...worktree.services.flatMap((service) =>
      service.state === "ended"
        ? [{ kind: "service" as const, name: service.service, word: serviceEndText(service.end) }]
        : [],
    ),
    ...worktree.jobs.flatMap((job) =>
      job.state === "ended"
        ? [{ kind: "job" as const, name: `Job ${job.id}`, word: jobEndWord(job.end, false).word }]
        : [],
    ),
  ];
}

export function endedCounts(items: EndedItem[]): Ended {
  return {
    jobs: items.filter((item) => item.kind === "job").length,
    services: items.filter((item) => item.kind === "service").length,
  };
}

/** "2 ended Jobs and 1 ended Service", leaving out the kind that has none. Empty when nothing ended is left. */
export function endedWords({ jobs, services }: Ended): string {
  const parts = [
    ...(jobs === 0 ? [] : [`${jobs} ended ${jobs === 1 ? "Job" : "Jobs"}`]),
    ...(services === 0 ? [] : [`${services} ended ${services === 1 ? "Service" : "Services"}`]),
  ];
  return parts.join(" and ");
}

/** What happens to the container of a Compose service the Worktree lets go of: it keeps running for others, or stops. */
export function composeLine(released: ReleaseReport["compose_services"][number]): string {
  const { service, others, grace_ms } = released;
  if (others === 0) {
    return `${service}: its container stops after ${graceOf(grace_ms)} unless a Worktree needs it again`;
  }
  return `${service}: its container keeps running for ${
    others === 1 ? "1 other Worktree" : `${others} other Worktrees`
  }`;
}

function graceOf(ms: number): string {
  const seconds = Math.round(ms / 1000);
  if (seconds >= 3600 && seconds % 3600 === 0) {
    return `${seconds / 3600} h`;
  }
  if (seconds >= 60 && seconds % 60 === 0) {
    return `${seconds / 60} min`;
  }
  return `${seconds} s`;
}

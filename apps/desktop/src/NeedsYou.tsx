import type { ReactNode } from "react";

import type { FailureKey, NeedsYou } from "./daemon";
import { EndedLine } from "./EndedByDaemonStop";
import { matchedCount, matchesEnded, matchesFilter, useFilter } from "./filter";
import { ItemRow } from "./ItemRow";
import { basename } from "./labels";
import { stopCommand } from "./menu";
import { failureKey, isSeen } from "./needs-you";
import type { StatusReport } from "./protocol/StatusReport";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { foreignDetail, foreignName, worktreeWhere } from "./Rows";
import { foreignId, isItemLine, targetOfLine, type ItemLine, type Selection } from "./selection";
import { useMaySend } from "./daemon-gate";
import { useServiceAction } from "./ServiceActions";
import { restartService } from "./services";
import { foreignWord, jobEndWord, serviceEndWord } from "./state";
import { StateGlyph } from "./StateMark";
import { useCopy } from "./Toast";

/** What the lines of Needs you do, each through the command the app already calls. */
export interface LineActs {
  /** Picks the item of the line and opens the Output drawer on it. */
  onShowOutput: (target: Selection) => void;
  onMarkSeen: (key: FailureKey) => void;
  onMarkUnseen: (key: FailureKey) => void;
  /** Asks the poller for a fresh answer after a Restart or a Dismiss. */
  onChanged: () => void;
}

/**
 * The failures the developer marked as Seen, as lines, read back from the report: Rust leaves them out of Needs you and
 * sends their keys. Their Services come first, then their Jobs, each in the order the report lists them.
 */
function seenLines(report: StatusReport, seen: FailureKey[]): NeedsYou[] {
  const worktrees = report.repositories.flatMap((repository) => repository.worktrees);
  const services: NeedsYou[] = worktrees.flatMap((worktree) =>
    worktree.services.flatMap((service) =>
      service.state === "ended" &&
      isSeen(seen, {
        kind: "service",
        worktree: worktree.path,
        service: service.service,
        started_at: service.started_at,
      })
        ? [
            {
              kind: "service",
              worktree: worktree.path,
              service: service.service,
              started_at: service.started_at,
              end: service.end,
            },
          ]
        : [],
    ),
  );
  const jobs = [
    ...worktrees.flatMap((worktree) => worktree.jobs.map((job) => ({ job, worktree: worktree.path }))),
    ...report.jobs_outside_repositories.map((job) => ({ job, worktree: null })),
  ];
  return [
    ...services,
    ...jobs.flatMap(({ job, worktree }): NeedsYou[] =>
      job.state === "ended" && isSeen(seen, { kind: "job", id: job.id })
        ? [{ kind: "job", worktree, id: job.id, command: job.command, end: job.end }]
        : [],
    ),
  ];
}

/**
 * What the developer has to look at, pinned on top of the Overview: the lines of "Needs you" with their count, then,
 * under a separator and out of the count, the failures marked as Seen. It stays, and says so, when there is no line.
 * While a filter is on, it draws and counts the lines the filter keeps, and is left out when it keeps none.
 */
export function NeedsYouSection({
  lines,
  report,
  seen,
  ...acts
}: { lines: NeedsYou[]; report: StatusReport; seen: FailureKey[] } & LineActs) {
  const { query } = useFilter();
  const worktrees = report.repositories.flatMap((repository) => repository.worktrees);
  const keeps = (line: NeedsYou): boolean => lineMatches(line, query, worktrees);
  const shown = lines.filter(keeps);
  const marked = seenLines(report, seen).filter(keeps);
  if (query !== "" && shown.length === 0 && marked.length === 0) {
    return null;
  }
  return (
    <section aria-label="Needs you" className="needs-you">
      <div className="subtitle">
        <h3 className="needs-title">Needs you</h3>
        {shown.length === 0 ? null : (
          <span className="needs-count" title={countTitle(shown.length, lines.length, query)}>
            {shown.length}
          </span>
        )}
      </div>
      {lines.length === 0 && query === "" ? (
        <p className="needs-empty">
          <StateGlyph tone="ok" glyph="passed" />
          Nothing needs you. Everything is running or ended on its own.
        </p>
      ) : shown.length === 0 ? null : (
        <ul className="list">
          {shown.map((line) => (
            <Line key={lineKey(line)} line={line} seen={false} worktrees={worktrees} {...acts} />
          ))}
        </ul>
      )}
      {marked.length === 0 ? null : (
        <>
          <p className="needs-divider" aria-hidden="true">
            Seen
          </p>
          <ul className="list" aria-label="Seen">
            {marked.map((line) => (
              <Line key={lineKey(line)} line={line} seen worktrees={worktrees} {...acts} />
            ))}
          </ul>
        </>
      )}
    </section>
  );
}

/** "3 items need you", or, while a filter is on, how many of them it keeps. */
function countTitle(shown: number, total: number, query: string): string {
  if (query !== "") {
    return `${matchedCount(shown, total)} items that need you`;
  }
  return total === 1 ? "1 item needs you" : `${String(total)} items need you`;
}

/** Whether a filter keeps a line: by its name, its Worktree or the ports of its item. */
function lineMatches(line: NeedsYou, query: string, worktrees: WorktreeStatus[]): boolean {
  switch (line.kind) {
    case "service": {
      const port = worktrees
        .find((worktree) => worktree.path === line.worktree)
        ?.services.find((service) => service.service === line.service)?.port;
      return matchesFilter(query, line.service, line.worktree, typeof port === "number" ? [port] : []);
    }
    case "job":
      return matchesFilter(query, line.command, line.worktree, []);
    case "ended_by_daemon_stop":
      return matchesEnded(query, { path: line.worktree, ended_by_daemon_stop: line.ended });
    case "foreign":
      return matchesFilter(query, foreignName(line.process), line.worktree, line.process.ports);
    default: {
      const unhandled: never = line;
      throw new Error(`unhandled line: ${JSON.stringify(unhandled)}`);
    }
  }
}

function lineKey(line: NeedsYou): string {
  switch (line.kind) {
    case "service":
      return `service:${line.worktree}:${line.service}:${String(line.started_at)}`;
    case "job":
      return `job:${line.id}`;
    case "ended_by_daemon_stop":
      return `ended_by_daemon_stop:${line.worktree}`;
    case "foreign":
      return `foreign:${line.worktree}:${foreignId(line.process)}`;
    default: {
      const unhandled: never = line;
      throw new Error(`unhandled line: ${JSON.stringify(unhandled)}`);
    }
  }
}

/**
 * One item of Needs you, picked like any row, with the actions that fix it beside it. A Foreign process is stopped by
 * hand, so its line copies the command. A Seen failure keeps its line and offers to be marked as Unseen. What the last
 * Daemon stop ended is several items at once, so its line picks none.
 */
function Line({
  line,
  seen,
  worktrees,
  ...acts
}: { line: NeedsYou; seen: boolean; worktrees: WorktreeStatus[] } & LineActs) {
  const whereOf = (path: string): { where: ReactNode; whereTitle: string } => {
    const worktree = worktrees.find((candidate) => candidate.path === path);
    return worktree === undefined ? { where: basename(path), whereTitle: path } : worktreeWhere(worktree);
  };
  const copy = useCopy();
  if (!isItemLine(line)) {
    return (
      <EndedLine
        label={line.label}
        ended={line.ended}
        worktree={line.worktree}
        {...whereOf(line.worktree)}
        onChanged={acts.onChanged}
      />
    );
  }
  // A Seen failure keeps the shape of its glyph and loses its red.
  const muted = seen ? { glyphTone: "muted" as const } : {};
  const row = { target: targetOfLine(line), seen, className: "needs-line", ...muted };
  switch (line.kind) {
    case "service": {
      const service = worktrees
        .find((candidate) => candidate.path === line.worktree)
        ?.services.find((candidate) => candidate.service === line.service);
      const port = service?.port ?? null;
      return (
        <ItemRow
          {...row}
          // A line of "Needs you" that is not a Foreign process is a failure: Rust put it there.
          state={serviceEndWord(line.end, true)}
          name={line.service}
          mono
          {...whereOf(line.worktree)}
          ports={port === null ? [] : [port]}
          actions={
            <Actions
              line={line}
              name={line.service}
              restartIn={service?.restartable === true ? line.worktree : null}
              seen={seen}
              {...acts}
            />
          }
        />
      );
    }
    case "job":
      return (
        <ItemRow
          {...row}
          state={jobEndWord(line.end, true)}
          name={line.command}
          mono
          {...(line.worktree === null ? { where: "outside Repositories" } : whereOf(line.worktree))}
          actions={<Actions line={line} name={line.command} restartIn={null} seen={seen} {...acts} />}
        >
          <span className="caption mono">{line.id}</span>
        </ItemRow>
      );
    case "foreign": {
      const kill = stopCommand(line.process);
      return (
        <ItemRow
          {...row}
          state={foreignWord()}
          name={foreignName(line.process)}
          mono
          detail={foreignDetail(line.process)}
          detailWhole={line.process.kind === "process"}
          {...whereOf(line.worktree)}
          ports={line.process.ports}
          actions={
            kill === null ? null : (
              <button
                type="button"
                className="button"
                onClick={() => {
                  copy(kill, `Copied ${kill}`);
                }}
              >
                {`Copy ${kill}`}
              </button>
            )
          }
        />
      );
    }
    default: {
      const unhandled: never = line;
      throw new Error(`unhandled line: ${JSON.stringify(unhandled)}`);
    }
  }
}

/** Restart, when the Daemon can, then Show output and Mark as Seen, or Unseen, on the line of a failure. */
function Actions({
  line,
  name,
  restartIn,
  seen,
  onShowOutput,
  onMarkSeen,
  onMarkUnseen,
  onChanged,
}: {
  line: ItemLine;
  name: string;
  /** The Worktree the Restart of the Service runs in, `null` when there is none to offer. */
  restartIn: string | null;
  seen: boolean;
} & LineActs) {
  const { busy, error, run } = useServiceAction(onChanged);
  const maySend = useMaySend();
  const key = failureKey(line);
  const mark = seen ? "Mark as Unseen" : "Mark as Seen";
  return (
    <>
      {restartIn === null ? null : (
        <button
          type="button"
          className="button"
          aria-label={`Restart ${name}`}
          disabled={busy}
          onClick={() => {
            if (maySend()) {
              run(restartService(name, restartIn));
            }
          }}
        >
          Restart
        </button>
      )}
      <button
        type="button"
        className="button"
        aria-label={`Show output, ${name}`}
        data-opens-output
        onClick={() => {
          onShowOutput(targetOfLine(line));
        }}
      >
        Show output
      </button>
      {key === null ? null : (
        <button
          type="button"
          className="button"
          aria-label={`${mark}, ${name}`}
          onClick={() => {
            (seen ? onMarkUnseen : onMarkSeen)(key);
          }}
        >
          {mark}
        </button>
      )}
      {error === null ? null : (
        <p role="alert" className="error">
          {error}
        </p>
      )}
    </>
  );
}

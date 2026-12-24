import { useEffect, useId, useRef, useState, type ReactNode } from "react";

import { CopyBox } from "./CopyBox";
import { failureMessage } from "./daemon";
import { useMaySend } from "./daemon-gate";
import { GlyphMark } from "./Glyph";
import { StateGlyph } from "./StateMark";
import {
  composeLine,
  deletedDirectory,
  endedCounts,
  endedWords,
  foreignLine,
  holdsNothing,
  lossOf,
  previewRelease,
  releaseCommand,
  releaseWorktree,
  retentionLine,
  type EndedItem,
  type RunningItem,
} from "./release";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { KeptLease } from "./protocol/KeptLease";
import type { ReleaseReport } from "./protocol/ReleaseReport";
import { foreignId } from "./selection";
import { Sheet, useReturnFocus } from "./Sheet";

/** Whether a report says what a release would do, or what it did. Only the verbs of the headings differ. */
type Tense = "preview" | "result";

type Phase =
  | { kind: "reading" }
  | { kind: "failure"; message: string }
  | { kind: "confirm"; report: ReleaseReport; error: string | null }
  | { kind: "releasing"; report: ReleaseReport }
  | { kind: "result"; report: ReleaseReport };

function keptLeaseLine(kept: KeptLease): string {
  const lease = `Lease ${kept.service}.${kept.port_name}, port ${kept.port}`;
  return kept.reason === "pinned_branch"
    ? `${lease}, kept for Pinned branch ${kept.branch}`
    : `${lease}, kept because its container still runs`;
}

/** One group of the plan, named by its heading. A group with no line says "Nothing". */
function PlanGroup({ title, lines }: { title: string; lines: ReactNode[] }) {
  const id = useId();
  return (
    <section className="plan-group" aria-labelledby={id}>
      <h3 id={id} className="plan-key">
        {title}
      </h3>
      <ul className="plan-lines">{lines.length === 0 ? <li className="plan-none">Nothing</li> : lines}</ul>
    </section>
  );
}

/** The groups the plan holds while the dry run is read, each with the widths of its placeholder rows, in percent. */
const SKELETON: [string, number[]][] = [
  ["Will stop", [46, 38, 58]],
  ["Will let go of", [40, 36, 44]],
  ["Will delete", [62, 70]],
  ["Kept", [74, 52]],
];

/** Holds the place of the plan, hidden from a screen reader, which is told that the sheet is reading. */
function SkeletonPlan() {
  return (
    <div className="plan" aria-hidden="true">
      {SKELETON.map(([title, widths]) => (
        <div key={title} className="plan-group">
          <p className="plan-key">{title}</p>
          <div className="plan-lines">
            {widths.map((width) => (
              <span key={width} className="skel" style={{ width: `${width}%` }} />
            ))}
          </div>
        </div>
      ))}
    </div>
  );
}

/** What a kind of running item is called, as its tile calls it. */
const KINDS: Record<RunningItem["kind"], string> = {
  service: "Process",
  container: "Compose · Isolated",
  job: "Job",
};

/**
 * A line of what stops, or stopped, named as the report names it. What the status held as running under that name adds
 * the glyph of its state and its kind, and the command of a Job. Once stopped, the glyph is the one of an end.
 */
function StoppedLine({ name, item, tense }: { name: string; item: RunningItem | undefined; tense: Tense }) {
  if (item === undefined) {
    return <li>{name}</li>;
  }
  const state = tense === "preview" ? item.state : ({ tone: "ended", glyph: "ended" } as const);
  return (
    <li className="plan-running">
      <StateGlyph tone={state.tone} glyph={state.glyph} />
      <span className="plan-name mono">{item.name}</span>
      <span className="plan-soft">{KINDS[item.kind]}</span>
    </li>
  );
}

/** What a release keeps whatever its report says: it stops and forgets, and never touches what git holds. */
interface Untouched {
  /** The folder of the Worktree. */
  path: string;
  /** Its branch, null on a detached `HEAD`. */
  branch: string | null;
  /** The Foreign processes of the Worktree, which the release leaves running. */
  foreign: ForeignProcess[];
}

/** The effects of a release, in the groups of the plan. */
function Plan({
  report,
  tense,
  ended,
  running = [],
  untouched: { path, branch, foreign },
}: {
  report: ReleaseReport;
  tense: Tense;
  /** What ran when the sheet opened, which the lines of what stops are drawn from. */
  running?: RunningItem[];
  /** Listed under "Already ended" before a release, the group being left out when there is none. */
  ended: EndedItem[];
  untouched: Untouched;
}) {
  const preview = tense === "preview";
  const deleted = deletedDirectory(report);
  const itemOf = (kind: RunningItem["kind"], id: string): RunningItem | undefined =>
    running.find((item) => item.kind === kind && item.id === id);
  return (
    <>
      <div className="plan">
        <PlanGroup
          title={preview ? "Will stop" : "Stopped"}
          lines={[
            // The `services` of the report name the Services of the Isolated containers too.
            ...report.services.map((service) => (
              <StoppedLine
                key={`service:${service}`}
                name={service}
                item={itemOf("service", service) ?? itemOf("container", service)}
                tense={tense}
              />
            )),
            ...report.jobs.map((job) => (
              <StoppedLine key={`job:${job}`} name={`Job ${job}`} item={itemOf("job", job)} tense={tense} />
            )),
          ]}
        />
        {ended.length === 0 ? null : (
          <PlanGroup
            title="Already ended"
            lines={ended.map((item) => (
              <li key={`${item.kind}:${item.name}`} className="plan-ended">
                <GlyphMark glyph="ended" />
                <span>{item.name}</span>
                <span className="plan-soft">{`${item.word}, nothing to stop`}</span>
              </li>
            ))}
          />
        )}
        <PlanGroup
          title={preview ? "Will let go of" : "Let go of"}
          lines={[
            ...report.compose_services.map((released) => (
              <li key={`compose:${released.service}`}>{composeLine(released)}</li>
            )),
            ...report.leases.map((lease) => (
              <li key={`lease:${lease.service}.${lease.port_name}`}>
                {`Lease ${lease.service}.${lease.port_name}, port ${lease.port}`}
              </li>
            )),
          ]}
        />
        <PlanGroup
          title={preview ? "Will delete" : "Deleted"}
          lines={[
            ...report.retention.map((applied) => (
              <li
                key={`retention:${applied.worktree}:${applied.service}`}
                className="loss"
                title={applied.worktree}
              >
                {retentionLine(applied)}
              </li>
            )),
            ...(deleted === null
              ? []
              : [
                  <li key="output">
                    <span>{`Output directory ${deleted}`}</span>
                    <span className="loss">
                      {preview
                        ? "With the logs of the Services and Jobs of this Worktree, which cannot be brought back."
                        : "With the logs of the Services and Jobs of this Worktree."}
                    </span>
                  </li>,
                ]),
          ]}
        />
        <PlanGroup
          title="Kept"
          lines={[
            <li key="folder">{`${path} and its files`}</li>,
            ...(branch === null ? [] : [<li key="branch">{`The branch ${branch}`}</li>]),
            ...report.kept_leases.map((kept) => (
              <li key={`lease:${kept.service}.${kept.port_name}`}>{keptLeaseLine(kept)}</li>
            )),
            ...report.logical_resources.map((resource) => (
              <li key={`resource:${resource.service}.${resource.resource}`}>
                <span>{`Logical resource ${resource.name} of ${resource.service} (${resource.driver})`}</span>
                <span className="plan-soft">
                  Not deleted, procly gc lists it once the Worktree is removed.
                </span>
              </li>
            )),
            ...foreign.map((process) => <li key={foreignId(process)}>{foreignLine(process)}</li>),
          ]}
        />
      </div>
      {report.warnings.map((warning) => (
        <p key={warning} className="caption">
          {warning}
        </p>
      ))}
    </>
  );
}

/**
 * The sheet that releases a Worktree. It reads what a release would do once, when it opens, with a dry run, then
 * names every effect and the command it stands for, what it deletes first. Confirming sends the real release and shows
 * the report it returns, which is not compared with the dry run. Cancel takes the focus, so that Enter never releases
 * by reflex, and sits on the right, after the button that releases.
 */
export function ReleaseSheet({
  path,
  label,
  listed,
  branch,
  ended,
  running: toStop,
  foreign,
  onClose,
  onChanged,
}: {
  /** The Services and Jobs the status held as running for the Worktree when the sheet opened. */
  running: RunningItem[];
  path: string;
  /** The branch of the Worktree when the sheet opened, null on a detached `HEAD`, which a release keeps. */
  branch: string | null;
  /** What the title calls the Worktree: its name in the bars, which tells 2 Worktrees of one folder name apart. */
  label: string;
  /** Whether git still lists the Worktree, in which case an agent may still be working in it. */
  listed: boolean;
  /** The ended Jobs and Services the status held for the Worktree when the sheet opened, which a release forgets. */
  ended: EndedItem[];
  /** The Foreign processes the status held for the Worktree when the sheet opened, which a release leaves alone. */
  foreign: ForeignProcess[];
  onClose: () => void;
  /** Called once the real release is over, so the window shows its effect without waiting for the poller. */
  onChanged: () => void;
}) {
  const [phase, setPhase] = useState<Phase>({ kind: "reading" });
  const cancel = useRef<HTMLButtonElement>(null);
  const maySend = useMaySend();
  useReturnFocus();

  // The buttons come back after a release that failed, and the focus goes to the one that does no harm.
  const failed = phase.kind === "confirm" && phase.error !== null;
  useEffect(() => {
    if (failed) {
      cancel.current?.focus();
    }
  }, [failed]);

  useEffect(() => {
    let current = true;
    previewRelease(path).then(
      (report) => {
        if (current) {
          setPhase({ kind: "confirm", report, error: null });
        }
      },
      (reason: unknown) => {
        if (current) {
          setPhase({ kind: "failure", message: failureMessage(reason) });
        }
      },
    );
    return () => {
      current = false;
    };
  }, [path]);

  function release(shown: ReleaseReport): void {
    if (!maySend()) {
      return;
    }
    setPhase({ kind: "releasing", report: shown });
    releaseWorktree(path).then(
      (report) => {
        setPhase({ kind: "result", report });
        onChanged();
      },
      (reason: unknown) => {
        setPhase({ kind: "confirm", report: shown, error: failureMessage(reason) });
        onChanged();
      },
    );
  }

  const forgotten = endedWords(endedCounts(ended));
  const untouched: Untouched = { path, branch, foreign };
  if (phase.kind === "result") {
    return (
      <ResultSheet
        label={label}
        report={phase.report}
        forgot={forgotten !== ""}
        running={toStop}
        untouched={untouched}
        onDone={onClose}
      />
    );
  }
  const pending = phase.kind === "releasing";
  const report = phase.kind === "confirm" || phase.kind === "releasing" ? phase.report : null;
  // Nothing runs, and nothing ended is left for the release to forget: the one case with no point in confirming.
  const running = report !== null && !holdsNothing(report);
  const nothing = report !== null && !running && forgotten === "";
  // Only a process that stops loses what it held in memory, a Lease or a Compose service let go of loses none.
  const stops = report !== null && report.services.length + report.jobs.length > 0;
  const loss = report === null ? null : lossOf(report);
  const busy = phase.kind === "reading" || pending;
  const confirmLabel = phase.kind === "reading" ? "Reading…" : pending ? "Releasing…" : loss?.button;
  return (
    <Sheet
      overlay="overlay overlay-centered"
      className="sheet sheet-release sheet-tall"
      labelledBy="release-title"
      busy={pending}
      onEscape={onClose}
    >
      <div className="sheet-body">
        <h2 id="release-title" className="title">
          {`Release ${label}?`}
        </h2>
        {listed ? (
          <p role="alert" className="warning">
            <GlyphMark glyph="warning" />
            <span>
              Git still lists this Worktree, so an agent may still be working in it. A release stops what it
              runs.
            </span>
          </p>
        ) : null}
        {phase.kind === "failure" ? (
          <p role="alert" className="error">
            {phase.message}
          </p>
        ) : null}
        {loss === null ? null : (
          <p role="alert" className="callout">
            <GlyphMark glyph="failure" />
            <span>
              <strong>What this release deletes cannot be brought back.</strong> {loss.callout}
            </span>
          </p>
        )}
        {phase.kind === "reading" ? (
          <>
            <p className="caption">Reading what a release would do…</p>
            <SkeletonPlan />
          </>
        ) : null}
        {report === null ? null : (
          <>
            {nothing ? (
              <p>Procly holds nothing in this Worktree, so there is nothing to release.</p>
            ) : stops ? (
              <>
                <p>Each Service and Job is stopped with its whole process tree.</p>
                <p className="loss">What it held in memory is lost.</p>
              </>
            ) : report.compose_services.length > 0 ? (
              <p>No Service or Job stops in this Worktree.</p>
            ) : (
              <p>Nothing runs in this Worktree.</p>
            )}
            <Plan report={report} tense="preview" ended={ended} running={toStop} untouched={untouched} />
            {forgotten === "" ? null : (
              <p>
                {`The release forgets ${forgotten} of this Worktree, so procly wait, procly logs and procly status no longer know them.`}
              </p>
            )}
            {nothing || loss !== null ? null : <p>No data is deleted.</p>}
          </>
        )}
        <p className="caption">From a terminal, in the Worktree:</p>
        <CopyBox text={releaseCommand(path)} />
      </div>
      {/* Outside the body, so that a release that failed says why where it is seen without scrolling. */}
      {phase.kind === "confirm" && phase.error !== null ? (
        <p role="alert" className="error sheet-error">
          {phase.error}
        </p>
      ) : null}
      <div className="actions">
        <button
          type="button"
          className="button danger"
          disabled={report === null || nothing || pending}
          aria-busy={busy || undefined}
          onClick={() => {
            if (report !== null) {
              release(report);
            }
          }}
        >
          {busy ? <GlyphMark glyph="busy" /> : null}
          {confirmLabel ?? "Release"}
        </button>
        <button
          ref={cancel}
          type="button"
          className="button default"
          autoFocus
          disabled={pending}
          onClick={onClose}
        >
          Cancel
        </button>
      </div>
    </Sheet>
  );
}

/** What the release did, as the Daemon reported it. */
function ResultSheet({
  label,
  report,
  forgot,
  running,
  untouched,
  onDone,
}: {
  label: string;
  report: ReleaseReport;
  /** Whether the sheet had ended Jobs or Services to forget, which the report does not list. */
  forgot: boolean;
  /** What ran when the sheet opened, which gives the lines of what stopped their glyph and kind. */
  running: RunningItem[];
  /** What the plan said is kept besides the report, which the result keeps saying. */
  untouched: Untouched;
  onDone: () => void;
}) {
  return (
    <Sheet
      overlay="overlay overlay-centered"
      className="sheet sheet-release"
      labelledBy="released-title"
      onEscape={onDone}
    >
      <div className="sheet-body">
        <h2 id="released-title" className="title">
          {`Released ${label}`}
        </h2>
        {holdsNothing(report) ? (
          <p>
            {forgot
              ? "Nothing ran in this Worktree."
              : "Procly held nothing in this Worktree, nothing was released."}
          </p>
        ) : null}
        {forgot ? <p>Its ended Jobs and Services were forgotten.</p> : null}
        <Plan report={report} tense="result" ended={[]} running={running} untouched={untouched} />
      </div>
      <div className="actions">
        <button type="button" className="button default" autoFocus onClick={onDone}>
          Done
        </button>
      </div>
    </Sheet>
  );
}

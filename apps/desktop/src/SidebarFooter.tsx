import { problemCount, warningCount, type DoctorDocument, type DoctorState } from "./doctor";
import { orphanCount, type OrphanScan } from "./orphan-scan";
import { counted } from "./overview-summary";
import { formatMinute } from "./time";

/** What the sidebar reads of the last doctor run: its failed checks and its warnings, and when it ran. */
interface LastRun {
  failed: number;
  warnings: number;
  at: number;
}

function summarize(document: DoctorDocument, at: number): LastRun {
  return { failed: problemCount(document), warnings: warningCount(document), at };
}

/** The last doctor run the sidebar counts from: the one on show while a new one is on its way. */
function lastRun(state: DoctorState): LastRun | null {
  switch (state.kind) {
    case "report":
      return summarize(state.document, state.at);
    case "running":
      return state.document === null || state.at === null ? null : summarize(state.document, state.at);
    case "idle":
    case "failure":
      return null;
    default: {
      const unhandled: never = state;
      throw new Error(`unhandled state: ${JSON.stringify(unhandled)}`);
    }
  }
}

/**
 * The badges of the Doctor entry: the failed checks of the last run and its warnings, each a bare count. Their tooltip
 * and their spoken name say which is which and when the run was.
 */
function DoctorBadges({ run, now }: { run: LastRun; now: number }) {
  const named = [
    ...(run.failed > 0 ? [`${String(run.failed)} failed`] : []),
    ...(run.warnings > 0 ? [counted(run.warnings, "warning", "warnings")] : []),
  ];
  if (named.length === 0) {
    return null;
  }
  const said = `${named.join(", ")}, checked at ${formatMinute(run.at, now)}`;
  return (
    <>
      {/* A space, which the row lays out as none, keeps the name of the entry and its counts apart when spoken. */}{" "}
      <span className="badges" role="img" aria-label={said} title={said}>
        {run.failed > 0 ? <span className="badge badge-fail">{run.failed}</span> : null}
        {run.warnings > 0 ? <span className="badge badge-warn">{run.warnings}</span> : null}
      </span>
    </>
  );
}

/**
 * The foot of the sidebar: Doctor with the badges of its last run, Orphans with the count of the last dry run, and
 * Settings pinned last. Every time is absolute, since an age would drift between two ticks.
 * A count is drawn only once a run happened and found something, so nothing is invented before the first run.
 * `updatedAt` is when the poller last read a Status, `null` while none was read.
 */
export function SidebarFooter({
  updatedAt,
  doctor,
  orphans,
  checking,
  orphansOpen,
  settings,
  onDoctor,
  onOrphans,
  onSettings,
}: {
  updatedAt: number | null;
  doctor: DoctorState;
  orphans: OrphanScan;
  checking: boolean;
  orphansOpen: boolean;
  settings: boolean;
  onDoctor: () => void;
  onOrphans: () => void;
  onSettings: () => void;
}) {
  const run = lastRun(doctor);
  const orphaned = orphanCount(orphans);
  return (
    <div className="sidebar-foot">
      <button type="button" className="row" aria-current={checking ? "true" : undefined} onClick={onDoctor}>
        <span className="row-name">Doctor</span>
        {run === null ? null : <DoctorBadges run={run} now={updatedAt ?? run.at} />}
      </button>
      <button
        type="button"
        className="row"
        aria-current={orphansOpen ? "true" : undefined}
        onClick={onOrphans}
      >
        <span className="row-name">Orphans</span>
        {orphaned === null || orphaned === 0 ? null : <span className="row-count">{orphaned}</span>}
      </button>
      <button type="button" className="row" aria-current={settings ? "true" : undefined} onClick={onSettings}>
        <span className="row-name">Settings</span>
        <span className="caption">⌘,</span>
      </button>
    </div>
  );
}

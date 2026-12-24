import type { ReactNode } from "react";

import { Checks, counted, StatusGlyph, type ShowAction } from "./CheckList";
import { FactIcon } from "./FactIcon";
import {
  checksWithoutDaemon,
  machineChecks,
  releaseDrift,
  useDoctor,
  useDoctorOpen,
  worktreeChecks,
  type DoctorState,
  type DoctorStore,
} from "./doctor";
import { PrimaryAction } from "./PrimaryAction";
import type { Check } from "./protocol/Check";
import type { CheckStatus } from "./protocol/CheckStatus";
import { Section } from "./Section";
import { formatMinute, formatMoment } from "./time";
import { TitleBar } from "./TitleBar";
import { useCopy } from "./Toast";

/**
 * How many of the listed checks failed and how many only warn, in a line, with the glyph of the worst of them and how many
 * checks there are.
 */
function Summary({ checks }: { checks: Check[] }) {
  const count = (status: CheckStatus): number => checks.filter((check) => check.status === status).length;
  const failed = count("failed");
  const warnings = count("warning");
  const parts = [
    ...(failed > 0 ? [`${counted(failed, "check")} failed`] : []),
    ...(warnings > 0 ? [counted(warnings, "warning")] : []),
  ];
  return (
    <div className="doctor-summary">
      <StatusGlyph status={failed > 0 ? "failed" : warnings > 0 ? "warning" : "passed"} />
      <span className="doctor-summary-text">
        {parts.length === 0 ? "No problem found" : parts.join(", ")}
      </span>
      <span className="doctor-summary-count">{`${counted(checks.length, "check")} in all`}</span>
    </div>
  );
}

/**
 * The checks of the machine and the Daemon, problems first, each fix behind a Copy button, and the prompt to hand to
 * the developer's own agent. Doctor runs when the screen opens, and again on Refresh.
 */
export function DoctorScreen({
  store,
  controls = null,
  banner = null,
  onShowOrphans,
  onShowProcess,
}: {
  store: DoctorStore;
  /** The end of the title line: when the answer was read, and Refresh. */
  controls?: ReactNode;
  /** The notice the screen draws under its title line, nothing when there is none. */
  banner?: ReactNode;
  onShowOrphans: () => void;
  /** Takes to the Foreign process that holds a port a Lease holds, `null` while the Status reports none. */
  onShowProcess: (() => void) | null;
}) {
  useDoctorOpen(store, null);
  const state = useDoctor(store, null);
  const document = state.kind === "report" || state.kind === "running" ? state.document : null;
  // Where to look for a problem is the screen's to say: the Orphans screen lists the Orphans, the Worktree names the
  // Foreign process. A check that passed has no problem to look for.
  const show = (check: Check): ShowAction | null => {
    if (check.status !== "failed") {
      return null;
    }
    if (check.name === "orphans") {
      return { label: "Show Orphans", onShow: onShowOrphans };
    }
    return check.name === "leased_ports" && onShowProcess !== null
      ? { label: "Show the Process", onShow: onShowProcess }
      : null;
  };
  return (
    <section aria-label="Doctor" className="doctor">
      <TitleBar
        title="Doctor"
        under={
          state.kind === "report"
            ? `This Mac and the Daemon, checked at ${formatMoment(state.at, state.at)}. Doctor runs none of the fixes.`
            : "This Mac and the Daemon. Doctor runs none of the fixes."
        }
      >
        {controls}
      </TitleBar>
      {banner}
      {document === null ? null : <Summary checks={machineChecks(document.checks)} />}
      <Checks state={state} pick={machineChecks} fold show={show} />
      {document === null || document.prompt === null ? null : <AgentPrompt prompt={document.prompt} />}
      <p className="doctor-foot">
        The checks of a Worktree (configuration, Guard, Worktrunk hooks) are in its view.
      </p>
    </section>
  );
}

/** What doctor would hand to a coding agent for the failed checks, to paste into the developer's own. */
function AgentPrompt({ prompt }: { prompt: string }) {
  const copy = useCopy();
  return (
    <div role="group" aria-label="Prompt for your agent" className="agent">
      <PrimaryAction
        label="Copy the prompt"
        run={() => {
          copy(prompt, "Copied the prompt");
        }}
      />
      <div className="agent-head">
        <h3 className="subtitle">
          <FactIcon icon="agent" />
          Hand it to your agent
        </h3>
        <button
          type="button"
          className="button"
          onClick={() => {
            void navigator.clipboard.writeText(prompt);
          }}
        >
          Copy the prompt
        </button>
      </div>
      <p className="caption">Paste this prompt into your own coding agent to have it fix the problems.</p>
      {/* A long prompt scrolls in its box, which takes the focus so that the keyboard can scroll it too. */}
      <pre className="agent-prompt mono" role="group" tabIndex={0} aria-label="Prompt">
        {prompt}
      </pre>
    </div>
  );
}

/** How many of the checks of a Worktree failed and how many warn, as 2 badges named in words. */
function ProblemBadges({ checks }: { checks: Check[] }) {
  const failed = checks.filter((check) => check.status === "failed").length;
  const warnings = checks.filter((check) => check.status === "warning").length;
  if (failed === 0 && warnings === 0) {
    return null;
  }
  const name = [
    ...(failed > 0 ? [`${String(failed)} failed`] : []),
    ...(warnings > 0 ? [counted(warnings, "warning")] : []),
  ].join(", ");
  return (
    <span className="badges" title={name}>
      <span className="visually-hidden">{name}</span>
      {failed > 0 ? (
        <span className="badge badge-fail" aria-hidden="true">
          {failed}
        </span>
      ) : null}
      {warnings > 0 ? (
        <span className="badge badge-warn" aria-hidden="true">
          {warnings}
        </span>
      ) : null}
    </span>
  );
}

/**
 * The doctor checks of one Worktree: doctor runs from its directory when the Worktree screen opens, and again on Check
 * Again. A Removed Worktree has no directory to check from, so it offers no run and says why quietly.
 */
export function WorktreeChecks({
  store,
  path,
  listed,
}: {
  store: DoctorStore;
  path: string;
  listed: boolean;
}) {
  useDoctorOpen(store, path);
  const state = useDoctor(store, path);
  const answered = state.kind === "report" || state.kind === "running" ? state : null;
  const ran =
    answered === null || answered.at === null ? "" : `, at ${formatMinute(answered.at, answered.at)}`;
  return (
    <Section
      title="Checks"
      label="Doctor checks"
      className="worktree-checks"
      badges={
        answered === null || answered.document === null ? null : (
          <ProblemBadges checks={worktreeChecks(answered.document.checks)} />
        )
      }
      meta={`configuration, Guard and Worktrunk hooks${ran}`}
      action={
        listed ? (
          <button type="button" className="link-button" onClick={() => void store.run(path)}>
            Check Again
          </button>
        ) : undefined
      }
    >
      {!listed && state.kind === "failure" ? (
        <p className="caption">{state.message}</p>
      ) : (
        <Checks state={state} pick={worktreeChecks} worktree={path} />
      )}
    </Section>
  );
}

/**
 * The checks that run without the Daemon, for the screen that tells it does not run: only the problems, under a header
 * that names the time they ran at. The run itself starts when the app enters that state (see `App`), so this only reads
 * what it found.
 */
export function ChecksWithoutDaemon({ store }: { store: DoctorStore }) {
  const state = useDoctor(store, null);
  // The report kept from before the Daemon stopped says it answers, so nothing is shown until doctor ran again.
  const fresh: DoctorState = state.kind === "running" ? { kind: "running", document: null, at: null } : state;
  return (
    <section aria-label="Checks without the Daemon">
      <h3 className="subtitle">
        {fresh.kind === "report"
          ? `Doctor, which runs without the Daemon, at ${formatMinute(fresh.at, fresh.at)}`
          : "Doctor, which runs without the Daemon"}
      </h3>
      <Checks state={fresh} pick={checksWithoutDaemon} problemsOnly />
    </section>
  );
}

/**
 * The Daemon answers in the protocol of this app but runs another release of Procly. Doctor says so, and the banner
 * only tells: nothing is blocked, restarting is the developer's call.
 */
export function ReleaseBanner({ store, onOpenDoctor }: { store: DoctorStore; onOpenDoctor: () => void }) {
  const state = useDoctor(store, null);
  // A run that refreshes the report keeps the banner up until it answers.
  const document = state.kind === "report" || state.kind === "running" ? state.document : null;
  const drift = document === null ? null : releaseDrift(document);
  if (drift === null) {
    return null;
  }
  return (
    <div role="status" className="banner">
      <span>{drift.message}</span>
      <button type="button" className="button" onClick={onOpenDoctor}>
        Open Doctor
      </button>
    </div>
  );
}

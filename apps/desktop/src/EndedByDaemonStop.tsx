import type { ReactNode } from "react";

import { CopyBox } from "./CopyBox";
import { useMaySend } from "./daemon-gate";
import { dismissEnded, endedStatement, interruptedWord } from "./ended-by-daemon-stop";
import { matchesEnded, useFilter } from "./filter";
import { basename } from "./labels";
import type { EndedByDaemonStop } from "./protocol/EndedByDaemonStop";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { Section } from "./Section";
import { useServiceAction } from "./ServiceActions";
import { StateGlyph } from "./StateMark";

/**
 * What the developer does about the Services and Jobs the last Daemon stop ended in the Worktree at `worktree`: copies
 * the command that starts the Services again, or dismisses the list. The app starts nothing itself, since no
 * environment survives the Daemon that held it (ADR 0014).
 */
function EndedActs({
  ended,
  worktree,
  onChanged,
}: {
  ended: EndedByDaemonStop;
  worktree: string;
  onChanged: () => void;
}) {
  const { busy, error, run } = useServiceAction(onChanged);
  const maySend = useMaySend();
  const command = ended.start_command ?? null;
  return (
    <div className="ended-acts">
      {command === null ? null : <CopyBox text={command} action="Copy the start command" />}
      <button
        type="button"
        className="button"
        aria-label={`Dismiss, ${basename(worktree)}`}
        disabled={busy}
        onClick={() => {
          if (maySend()) {
            run(dismissEnded(worktree));
          }
        }}
      >
        Dismiss
      </button>
      {error === null ? null : (
        <p role="alert" className="error">
          {error}
        </p>
      )}
    </div>
  );
}

/** The line of Needs you for what the last Daemon stop ended in one Worktree. It names no item the drawer could open. */
export function EndedLine({
  ended,
  worktree,
  where,
  whereTitle,
  onChanged,
}: {
  ended: EndedByDaemonStop;
  worktree: string;
  where: ReactNode;
  whereTitle: string;
  onChanged: () => void;
}) {
  const { name, state, jobs } = endedStatement(ended);
  return (
    <li className="item needs-line">
      <div className="needs-text">
        <StateGlyph tone={state.tone} glyph={state.glyph} />
        <span className="item-main">
          <span className="item-name mono" title={name}>
            {name}
          </span>{" "}
          <span className={`word tone-${state.tone}`}>{state.word}</span>
        </span>
        <span className="item-where" title={whereTitle}>
          {where}
        </span>
        {jobs === null ? null : (
          <span className="caption" title={ended.jobs.map((job) => job.command).join("\n")}>
            {jobs}
          </span>
        )}
      </div>
      <EndedActs ended={ended} worktree={worktree} onChanged={onChanged} />
    </li>
  );
}

/**
 * What the last Daemon stop ended in `worktree`, one row each, nothing when the Daemon lists none. The command and
 * Dismiss act on the whole list, so a filter keeps all of it or none.
 */
export function EndedSection({ worktree, onChanged }: { worktree: WorktreeStatus; onChanged: () => void }) {
  const { query } = useFilter();
  const ended = worktree.ended_by_daemon_stop ?? null;
  if (ended === null || !matchesEnded(query, worktree)) {
    return null;
  }
  const rows = [
    ...ended.services.map((service) => ({ key: `service:${service}`, name: service, word: "ended" })),
    ...ended.jobs.map((job) => ({ key: `job:${job.id}`, name: job.command, word: "interrupted" })),
  ];
  const { tone, glyph } = interruptedWord("ended");
  return (
    <Section title="Ended by the last Daemon stop" meta={String(rows.length)}>
      <ul className="list">
        {rows.map((row) => (
          <li key={row.key} className="item">
            <StateGlyph tone={tone} glyph={glyph} />
            <span className="item-main">
              <span className="item-name mono" title={row.name}>
                {row.name}
              </span>{" "}
              <span className={`word tone-${tone}`}>{row.word}</span>
            </span>
          </li>
        ))}
      </ul>
      <EndedActs ended={ended} worktree={worktree.path} onChanged={onChanged} />
    </Section>
  );
}

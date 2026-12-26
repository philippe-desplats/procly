import type { ReactNode } from "react";

import { CopyBox } from "./CopyBox";
import { useMaySend } from "./daemon-gate";
import { dismissEnded, ENDED_LOOK } from "./ended-by-daemon-stop";
import { matchesEnded, useFilter } from "./filter";
import { basename } from "./labels";
import type { EndedByDaemonStop } from "./protocol/EndedByDaemonStop";
import type { EndedLabel } from "./protocol/EndedLabel";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { Section } from "./Section";
import { useServiceAction } from "./ServiceActions";
import { StateGlyph } from "./StateMark";

/**
 * What the developer does about the Services and Jobs a Daemon stop ended in the Worktree at `worktree`: copies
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

/**
 * The line of Needs you for what a Daemon stop ended in one Worktree, in the words Rust gives the menu bar menu too. It
 * names no item the drawer could open.
 */
export function EndedLine({
  label: { name, word, jobs },
  ended,
  worktree,
  where,
  whereTitle,
  onChanged,
}: {
  label: EndedLabel;
  ended: EndedByDaemonStop;
  worktree: string;
  where: ReactNode;
  whereTitle: string;
  onChanged: () => void;
}) {
  return (
    <li className="item needs-line">
      <div className="needs-text">
        <StateGlyph {...ENDED_LOOK} />
        <span className="item-main">
          <span className="item-name mono" title={name}>
            {name}
          </span>{" "}
          <span className={`word tone-${ENDED_LOOK.tone}`}>{word}</span>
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
 * What a Daemon stop ended in `worktree`, one row each, nothing when the Daemon lists none. The command and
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
  return (
    <Section title="Ended by a Daemon stop" meta={String(rows.length)}>
      <ul className="list">
        {rows.map((row) => (
          <li key={row.key} className="item">
            <StateGlyph {...ENDED_LOOK} />
            <span className="item-main">
              <span className="item-name mono" title={row.name}>
                {row.name}
              </span>{" "}
              <span className={`word tone-${ENDED_LOOK.tone}`}>{row.word}</span>
            </span>
          </li>
        ))}
      </ul>
      <EndedActs ended={ended} worktree={worktree.path} onChanged={onChanged} />
    </Section>
  );
}

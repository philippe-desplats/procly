import type { CSSProperties, ReactNode } from "react";

import { PortPills } from "./PortPill";
import { SelectableRow } from "./selectable";
import type { Selection } from "./selection";
import type { StateWord, Tone } from "./state";
import { StateGlyph } from "./StateMark";

/**
 * A row of the center, the same for a Service, a Job, a Foreign process and a line of Needs you: the glyph of the state
 * first, then the name followed by the word of the state, then where the item runs, then its time and its ports.
 */
export function ItemRow({
  target,
  seen,
  state,
  name,
  mono = false,
  detail,
  detailWhole = false,
  where,
  whereTitle,
  moment,
  ports = [],
  className,
  actions,
  glyphTone = state.tone,
  children,
}: {
  target: Selection;
  seen: boolean;
  state: StateWord;
  name: string;
  /** Whether the name is a command or a path, which is set in the monospace face. */
  mono?: boolean;
  /** What the name leaves to say about the item, quietly: a pid, the Compose project. */
  detail?: string;
  /** Whether the detail keeps its width, which a pid needs to be read at all: the name gives way before it does. */
  detailWhole?: boolean;
  /** Where the item runs, which gives the row a column for it. */
  where?: ReactNode;
  /** The tooltip of `where`, for a Worktree that has more names than the one shown. */
  whereTitle?: string;
  /** When the item started, already worded. */
  moment?: string;
  ports?: number[];
  /** The colour of the glyph, when it is not the one of the state. */
  glyphTone?: Tone;
  /** What tells a kind of row from the others, such as a line of Needs you. */
  className?: string;
  /** The buttons that act on the item without picking it, after its ports. */
  actions?: ReactNode;
  /** What else the row says at its end, before the time: a Job id, the mark of a Seen failure. */
  children?: ReactNode;
}) {
  return (
    <SelectableRow
      target={target}
      seen={seen}
      wide={where !== undefined}
      className={className}
      trail={
        <>
          <span className="item-ports">
            <PortPills ports={ports} />
          </span>
          {actions === undefined ? null : <span className="needs-actions">{actions}</span>}
        </>
      }
    >
      <StateGlyph tone={glyphTone} glyph={state.glyph} />
      <span className="item-main">
        {/* The length of the name sets the floor it keeps when the line is short, see `.item-main .item-name`. */}
        <span
          className={mono ? "item-name mono" : "item-name"}
          style={{ "--name-chars": String(name.length) } as CSSProperties}
        >
          {name}
        </span>{" "}
        {detail === undefined ? null : (
          <>
            <span className={detailWhole ? "caption caption-whole" : "caption"}>{detail}</span>{" "}
          </>
        )}
        <span className={`word tone-${state.tone}`}>{seen ? `${state.word}, seen` : state.word}</span>
      </span>
      {where === undefined ? null : (
        <span className="item-where" title={whereTitle}>
          {where}
        </span>
      )}
      <span className="item-end">
        {children}
        {moment === undefined ? null : <span className="caption">{moment}</span>}
      </span>
    </SelectableRow>
  );
}

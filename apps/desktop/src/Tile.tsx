import type { CSSProperties } from "react";

import { PortPills } from "./PortPill";
import { SelectableRow } from "./selectable";
import type { Selection } from "./selection";
import type { StateWord } from "./state";
import { StateGlyph } from "./StateMark";
import type { TileFacts } from "./tile-facts";

/**
 * A tile of the center, the same for a Service, a Compose service, a Job and a Foreign process: the glyph of its state,
 * its name and its ports, then its kind with the word of its state, then the facts the Daemon reports about it.
 */
export function Tile({
  target,
  state,
  word = true,
  name,
  kind,
  facts,
  ports = [],
  seen = false,
  failed = false,
}: {
  target: Selection;
  state: StateWord;
  /** Whether the word of the state follows the kind: not for a Foreign process, whose kind says it. */
  word?: boolean;
  name: string;
  kind: string;
  facts: TileFacts;
  ports?: number[];
  seen?: boolean;
  /** Whether it ended in a failure that is not Seen. */
  failed?: boolean;
}) {
  return (
    <SelectableRow
      target={target}
      seen={seen}
      failed={failed}
      tile
      trail={
        ports.length === 0 ? null : (
          <span className="tile-ports">
            <PortPills ports={ports} />
          </span>
        )
      }
    >
      {/* The stylesheet keeps room for the port pills laid over the end of this line. */}
      <span className="tile-line" style={{ "--ports": ports.length } as CSSProperties}>
        {/* A Seen failure keeps its shape and loses its red. */}
        <StateGlyph tone={seen ? "muted" : state.tone} glyph={state.glyph} />
        <span className="tile-name mono" title={name}>
          {name}
        </span>
      </span>
      <span className="tile-kind">
        {kind}
        {word ? (
          <>
            {" · "}
            <span className={`word tone-${state.tone}`}>{seen ? `${state.word}, seen` : state.word}</span>
          </>
        ) : null}
      </span>
      <span className="tile-facts" title={facts.title}>
        <span className="tile-meta">{facts.meta}</span>
        <span className="tile-fact mono">{facts.fact}</span>
      </span>
    </SelectableRow>
  );
}

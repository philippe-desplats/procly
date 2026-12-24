import { memo, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";

import { useTauriEvent } from "./doctor";
import { MENU_CHOICE } from "./menu";
import type { OutputView } from "./output";
import type { MenuChoice } from "./protocol/MenuChoice";
import { formatMoment } from "./time";
import type { Line } from "./transcript";

const WORDS: Record<Exclude<OutputView["status"], "snapshot">, string> = {
  connecting: "Connecting…",
  following: "Following",
  ended: "Ended",
  paused: "Paused while the window is hidden",
  failed: "",
};

/** The text of a line, which is what Find looks in. */
function textOf(line: Line): string {
  return line.spans.map((span) => span.text).join("");
}

/** How the developer reads an output: what Find looks for, whether the lines wrap, and whether the end is followed. */
export interface OutputReading {
  /** The lines on show, which Find narrows to the ones that hold its text. */
  lines: Line[];
  finding: boolean;
  query: string;
  /** The place among `lines` of the one Enter went to, `null` before the first Enter. */
  match: number | null;
  field: RefObject<HTMLInputElement | null>;
  toggleFind: () => void;
  search: (query: string) => void;
  /** Goes to the next line that matches, or to the one before when `back` is set, around the ends of the list. */
  step: (back: boolean) => void;
  /** The line Enter went to, a new object at each Enter so that the same line is shown again. */
  target: { id: number } | null;
  wrap: boolean;
  toggleWrap: () => void;
  following: boolean;
  setFollowing: (following: boolean) => void;
}

/** Keeps how the output `all` is read. `show` opens the drawer that holds it, which Find asks for. */
export function useOutputReading(all: Line[], show: () => void): OutputReading {
  // The field of Find is revealed by its button, and closing it drops the filter.
  const [finding, setFinding] = useState(false);
  const [query, setQuery] = useState("");
  const [target, setTarget] = useState<{ id: number } | null>(null);
  const [wrap, setWrap] = useState(false);
  const [following, setFollowing] = useState(true);
  // Find in Output of the menu bar opens the field and focuses it, also when it is already open.
  const field = useRef<HTMLInputElement>(null);
  const [findAsked, setFindAsked] = useState(0);
  useTauriEvent<MenuChoice>(MENU_CHOICE, (choice) => {
    if (choice === "find-in-output") {
      show();
      setFinding(true);
      setFindAsked((asked) => asked + 1);
    }
  });
  useEffect(() => {
    if (findAsked > 0) {
      field.current?.focus();
    }
  }, [findAsked]);
  const needle = finding ? query.toLowerCase() : "";
  const lines = needle === "" ? all : all.filter((line) => textOf(line).toLowerCase().includes(needle));
  const found = needle === "" || target === null ? -1 : lines.findIndex((line) => line.id === target.id);
  return {
    lines,
    finding,
    query: finding ? query : "",
    match: found === -1 ? null : found,
    field,
    toggleFind: () => {
      if (!finding) {
        show();
      }
      setFinding(!finding);
      setQuery("");
      setTarget(null);
    },
    search: (next) => {
      setQuery(next);
      setTarget(null);
    },
    step: (back) => {
      if (needle === "") {
        return;
      }
      const last = lines.length - 1;
      const from = found === -1 ? (back ? 0 : last) : found;
      const next = back ? (from === 0 ? last : from - 1) : from === last ? 0 : from + 1;
      const line = lines[next];
      // There is no line to go to when none holds the text.
      if (line !== undefined) {
        // The reader leaves the end for the line, which new output would otherwise scroll away.
        setFollowing(false);
        setTarget({ id: line.id });
      }
    },
    target: found === -1 ? null : target,
    wrap,
    toggleWrap: () => {
      setWrap(!wrap);
    },
    following,
    setFollowing,
  };
}

/** How many lines hold the text of Find, and which one Enter went to. */
function matches({ lines, match }: OutputReading): string {
  if (lines.length === 0) {
    return "No line holds this text.";
  }
  const count = `${String(lines.length)} matching ${lines.length === 1 ? "line" : "lines"}`;
  return match === null ? count : `${String(match + 1)} of ${count}`;
}

/**
 * The tools of an output, in the bar of the drawer: where it stands, Find, Wrap, and Follow. An output
 * that is a `snapshot` is read again with Refresh, and has no end to follow. `onCopyLogs` copies the command that reads
 * the same output in a terminal.
 */
export function OutputTools({
  output,
  reading,
  snapshot,
  onCopyLogs,
}: {
  output: OutputView;
  reading: OutputReading;
  snapshot: boolean;
  onCopyLogs: () => void;
}) {
  return (
    <>
      {output.status === "failed" ? null : (
        <p role="status" className="caption output-status">
          {output.status === "snapshot" && output.at !== null
            ? `Snapshot at ${formatMoment(output.at, output.at)}`
            : WORDS[output.status === "snapshot" ? "connecting" : output.status]}
        </p>
      )}
      {snapshot ? (
        <button type="button" className="button" onClick={output.refresh}>
          Refresh
        </button>
      ) : null}
      <button type="button" className="button" aria-expanded={reading.finding} onClick={reading.toggleFind}>
        Find
      </button>
      <button type="button" className="button" onClick={reading.toggleWrap}>
        {reading.wrap ? "No Wrap" : "Wrap"}
      </button>
      {snapshot ? null : (
        <button
          type="button"
          className="button"
          aria-pressed={reading.following}
          onClick={() => {
            reading.setFollowing(!reading.following);
          }}
        >
          Follow
        </button>
      )}
      <button type="button" className="button" onClick={onCopyLogs}>
        Copy Logs Command
      </button>
    </>
  );
}

/**
 * The field of Find and how many lines hold its text, on a line of their own above the output: the bar has no room for
 * them beside the name of the item in a narrow window. Nothing is drawn until Find is asked for.
 */
export function OutputFind({ reading }: { reading: OutputReading }) {
  if (!reading.finding) {
    return null;
  }
  return (
    <div className="output-search">
      <input
        ref={reading.field}
        type="search"
        className="output-find"
        aria-label="Find in output"
        placeholder="Find"
        autoFocus
        value={reading.query}
        onChange={(event) => {
          reading.search(event.target.value);
        }}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            reading.step(event.shiftKey);
          }
        }}
      />
      {reading.query === "" ? null : <p className="caption">{matches(reading)}</p>}
    </div>
  );
}

/** Whether the reader sits at the end of the output, so that new lines keep it there. */
function atEnd(element: HTMLElement): boolean {
  return element.scrollHeight - element.scrollTop - element.clientHeight < 8;
}

/** The lines of an output in the box they scroll in. `open` says whether the drawer shows them. */
export function OutputLines({ reading, open }: { reading: OutputReading; open: boolean }) {
  const { lines, wrap, following, setFollowing, target } = reading;
  const pane = useRef<HTMLPreElement>(null);
  const latest = useRef(following);
  // While Following, the end is followed again whenever it moves: new lines, Wrap folding or unfolding them, the drawer
  // that opens, and the box changing size, which the edge of the drawer does.
  useLayoutEffect(() => {
    const element = pane.current;
    latest.current = following;
    if (element !== null && following) {
      element.scrollTop = element.scrollHeight;
    }
  }, [lines, wrap, following, open]);
  useEffect(() => {
    const element = pane.current;
    // jsdom has no ResizeObserver, the window always has one.
    if (element === null || typeof ResizeObserver === "undefined") {
      return undefined;
    }
    const observer = new ResizeObserver(() => {
      if (latest.current) {
        element.scrollTop = element.scrollHeight;
      }
    });
    observer.observe(element);
    return () => {
      observer.disconnect();
    };
  }, []);
  useLayoutEffect(() => {
    if (target !== null) {
      pane.current?.querySelector('[aria-current="true"]')?.scrollIntoView({ block: "nearest" });
    }
  }, [target]);
  return (
    <div className="output-box">
      <pre
        ref={pane}
        role="log"
        aria-label="Output"
        className={wrap ? "output mono wrap" : "output mono"}
        onScroll={(event) => {
          setFollowing(atEnd(event.currentTarget));
        }}
      >
        {lines.map((line, index) => (
          <OutputLine
            key={line.id}
            line={line}
            last={index === lines.length - 1}
            current={line.id === target?.id}
          />
        ))}
      </pre>
    </div>
  );
}

/** One line, drawn again only when it changed. The output is untrusted text and is only ever drawn as text. */
const OutputLine = memo(function OutputLine({
  line,
  last,
  current,
}: {
  line: Line;
  last: boolean;
  /** Whether Enter in Find went to this line. */
  current: boolean;
}) {
  return (
    <>
      <span className={line.note ? "line note" : "line"} aria-current={current ? "true" : undefined}>
        {line.spans.map((span, index) => (
          <span
            // A line is rewritten as a whole, its runs have no identity of their own.
            key={index}
            className={[span.colour === null ? "" : `fg-${span.colour}`, span.bold ? "bold" : ""]
              .filter((name) => name !== "")
              .join(" ")}
          >
            {span.text}
          </span>
        ))}
      </span>
      {last ? null : "\n"}
    </>
  );
});

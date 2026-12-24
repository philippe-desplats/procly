import type { CSSProperties, ReactNode } from "react";

import { FactIcon, type FactIconName } from "./FactIcon";
import { basename, worktreeTooltip } from "./labels";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { RemovedMark } from "./Rows";
import { openWorktree, type OpenWith } from "./settings";
import { TitleBar } from "./TitleBar";
import { useOpening } from "./useOpening";

/** The width of a character of the monospace face of the facts, of the icon with its gap, and the most a path keeps. */
const MONO_ADVANCE = 7.3;
const ICON = 17;
const LONGEST_FLOOR = 320;

/**
 * One fact of the header. An icon stands for its name, which a screen reader still reads. A `path` cut short loses its
 * start, and keeps the folder it ends with.
 */
function Fact({
  name,
  icon,
  value,
  path = false,
}: {
  name: string;
  icon?: FactIconName;
  value: string;
  path?: boolean;
}) {
  return (
    <div className={path ? "worktree-fact worktree-path" : "worktree-fact"}>
      <dt className={icon === undefined ? undefined : "visually-hidden"}>{name}</dt>
      <dd title={value}>
        {icon === undefined ? null : <FactIcon icon={icon} />}
        {/* The line of a path runs from the right, which its own slashes must not follow. */}
        <span className="worktree-value mono">{path ? <bdi dir="ltr">{value}</bdi> : value}</span>
      </dd>
    </div>
  );
}

/** A button of the header, with the keys its item of the native menu answers to. */
function OpenButton({ label, keys, onOpen }: { label: string; keys: string; onOpen: () => void }) {
  return (
    <button type="button" className="button" aria-keyshortcuts={`Meta+${keys}`} onClick={onOpen}>
      {label}
      <kbd aria-hidden="true">{`⌘${keys}`}</kbd>
    </button>
  );
}

/**
 * The title line of a Worktree: its folder as the name, its branch, its path and its slug under it, then the actions
 * on it, and at the end what every title line says about the answer it shows. The folder names the Worktree here as in
 * the sidebar. A Removed Worktree has no folder to open and nothing to release from, so it offers its Orphans instead.
 */
export function WorktreeHeader({
  worktree,
  controls,
  onNeedEditor,
  onRelease,
  onShowOrphans,
  filterable,
}: {
  worktree: WorktreeStatus;
  /** Whether something runs in the Worktree, which the filter of the title line narrows. */
  filterable: boolean;
  /** The end of the title line: when the answer was read, and Refresh. */
  controls: ReactNode;
  onNeedEditor: () => void;
  onRelease: () => void;
  onShowOrphans: () => void;
}) {
  const { error, run } = useOpening(onNeedEditor);
  const open = (target: OpenWith) => (): void => {
    run(openWorktree(worktree.path, target));
  };
  const branch = worktree.branch ?? "";
  // The room the path keeps: its folder and the ellipsis before it, after the icon. A longer folder is cut as well.
  const pathFloor = Math.min(
    ICON + Math.ceil((basename(worktree.path).length + 1) * MONO_ADVANCE),
    LONGEST_FLOOR,
  );
  return (
    <>
      <TitleBar
        title={basename(worktree.path)}
        className="worktree-bar"
        filterable={filterable}
        tooltip={worktreeTooltip(worktree)}
        beside={
          <>
            {worktree.main ? <span className="mark">Main worktree</span> : null}
            <RemovedMark worktree={worktree} />
          </>
        }
        facts={
          <dl
            className="worktree-facts"
            style={{ "--path-floor": `${String(pathFloor)}px` } as CSSProperties}
          >
            {/*
              The Daemon sends no branch for a Worktree git no longer lists, so there is nothing to say of one. A
              detached HEAD has none either: its name is written, since an icon beside "none" says nothing.
            */}
            {branch === "" && !worktree.listed ? null : branch === "" ? (
              <Fact name="Branch" value="none" />
            ) : (
              <Fact name="Branch" icon="branch" value={branch} />
            )}
            <Fact name="Path" icon="folder" value={worktree.path} path />
            <Fact name="slug" value={worktree.slug} />
          </dl>
        }
        actions={
          worktree.listed ? (
            <>
              <OpenButton label="Open in Editor" keys="E" onOpen={open("editor")} />
              <OpenButton label="Open in Terminal" keys="T" onOpen={open("terminal")} />
              <button type="button" className="button" onClick={onRelease}>
                Release…
              </button>
            </>
          ) : (
            <button type="button" className="button" onClick={onShowOrphans}>
              Show Orphans
            </button>
          )
        }
      >
        {controls}
      </TitleBar>
      {error === null ? null : (
        <p role="alert" className="error">
          {error}
        </p>
      )}
    </>
  );
}

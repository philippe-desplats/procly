import type { ReactNode } from "react";

import { FactIcon, type FactIconName } from "./FactIcon";
import { basename, worktreeTooltip } from "./labels";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { RemovedMark } from "./Rows";
import { openWorktree, type OpenWith } from "./settings";
import { TitleBar } from "./TitleBar";
import { useOpening } from "./useOpening";

/** One fact of the header. An icon stands for its name, which a screen reader still reads. */
function Fact({ name, icon, value }: { name: string; icon?: FactIconName; value: string }) {
  return (
    <div className="worktree-fact">
      <dt className={icon === undefined ? undefined : "visually-hidden"}>{name}</dt>
      <dd title={value}>
        {icon === undefined ? null : <FactIcon icon={icon} />}
        <span className="worktree-value mono">{value}</span>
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
          <dl className="worktree-facts">
            {/* A detached HEAD has no branch: its name is written, since an icon beside "none" says nothing. */}
            {branch === "" ? (
              <Fact name="Branch" value="none" />
            ) : (
              <Fact name="Branch" icon="branch" value={branch} />
            )}
            <Fact name="Path" icon="folder" value={worktree.path} />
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

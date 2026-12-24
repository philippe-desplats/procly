import { useRef, type ReactNode } from "react";

import { FilterField } from "./FilterField";
import { useClearance } from "./useClearance";

/**
 * The line a screen opens with: its title, and what the screen says about itself at the other end, such as when the
 * last answer was read and the button that asks for another. The title keeps the width of its words: when the line is
 * too narrow for everything, the filter of the screen gives way first, down to its least width, then what follows the
 * title goes down to a line of its own rather than cutting it, the filter and the controls together.
 */
export function TitleBar({
  title,
  tooltip,
  beside,
  under,
  facts,
  actions,
  filterable = false,
  className,
  children,
}: {
  title: string;
  /** The tooltip of the title, for a title that has more names than the one shown. */
  tooltip?: string;
  /** What follows the title on its line, quietly: the mark of a removed Worktree, the legend of the Main worktree. */
  beside?: ReactNode;
  /** A quiet line under the title, cut with an ellipsis, such as when the checks ran. */
  under?: string;
  /** The facts under the title, such as the branch and the path of a Worktree, which wrap. */
  facts?: ReactNode;
  /** The buttons that act on what the screen shows, between the title and the controls. */
  actions?: ReactNode;
  /** Whether the screen lists items to filter, which puts the field of the filter beside the controls. */
  filterable?: boolean;
  className?: string;
  /** The controls at the end of the line: when the answer was read, and Refresh. */
  children?: ReactNode;
}) {
  const bar = useRef<HTMLElement>(null);
  useClearance(bar);
  const controls = children === undefined ? null : <div className="title-controls">{children}</div>;
  const classes = ["title-bar", ...(className === undefined ? [] : [className])];
  return (
    <header ref={bar} className={[...classes, ...(filterable ? ["filterable"] : [])].join(" ")}>
      <div className="title-block" title={tooltip}>
        <div className="title-line">
          <h2 className="title">{title}</h2>
          {beside}
        </div>
        {under === undefined ? null : <p className="title-under">{under}</p>}
        {facts}
      </div>
      {actions === undefined ? null : <div className="title-actions">{actions}</div>}
      {filterable ? (
        <div className="title-end">
          <FilterField />
          {controls}
        </div>
      ) : (
        controls
      )}
    </header>
  );
}

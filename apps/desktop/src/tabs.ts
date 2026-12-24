import { useCallback, useState } from "react";

import type { FailureKey, NeedsYou } from "./daemon";
import { basename, repositoryLabel, worktreeLabel } from "./labels";
import { failureKey, sameFailure } from "./needs-you";
import type { StatusReport } from "./protocol/StatusReport";
import { resolve, sameSelection, targetOfLine, type Selected, type Selection } from "./selection";

/** A tab of the Output drawer: the item it holds, as the last answer reports it, and what its label says. */
export interface OutputTab {
  selection: Selection;
  item: Selected;
  pinned: boolean;
  /** Whether its item is a failure that Needs you still lists, which is one not marked as Seen. */
  unseen: boolean;
  /** The Service, the command of the Job or the Foreign process. */
  name: string;
  /** The Worktree, or the directory of a Job outside Repositories, told apart from the other tabs of the same name. */
  where: string;
  /** The end of `where` that stays on screen when the label is cut, nothing when no other tab has the name. */
  tail: string;
}

export interface OutputTabsControl {
  /** The pinned tabs in the order they were pinned, then the preview tab when the item picked is not one of them. */
  shown: (report: StatusReport, selection: Selection | null) => OutputTab[];
  pin: (selection: Selection) => void;
  close: (selection: Selection) => void;
}

/**
 * The tabs of the Output drawer, which the window keeps in its memory from one screen to another. `answer` is the last
 * Status, `null` while none is on show. A failure of Needs you, which is an unseen one, pins itself, unless the
 * developer closed its tab: a Service that fails again is another failure. A pinned tab whose item the answer no longer
 * reports is dropped.
 */
export function useOutputTabs(
  answer: { report: StatusReport; needsYou: NeedsYou[] } | null,
): OutputTabsControl {
  const [pinned, setPinned] = useState<Selection[]>([]);
  const [closed, setClosed] = useState<FailureKey[]>([]);
  if (answer !== null) {
    const reported = pinned.filter((kept) => resolve(kept, answer.report) !== null);
    const failed = answer.needsYou
      .filter((line) => {
        const key = failureKey(line);
        return key !== null && !closed.some((known) => sameFailure(known, key));
      })
      .map(targetOfLine)
      .filter((target) => resolve(target, answer.report) !== null)
      .filter((target) => !reported.some((kept) => sameSelection(kept, target)));
    // Kept while rendering, as React advises for state that follows a prop.
    if (failed.length > 0 || reported.length !== pinned.length) {
      setPinned([...reported, ...failed]);
    }
  }
  const pin = useCallback((selection: Selection) => {
    setPinned((current) =>
      current.some((other) => sameSelection(other, selection)) ? current : [...current, selection],
    );
  }, []);
  const close = (selection: Selection): void => {
    setPinned((current) => current.filter((other) => !sameSelection(other, selection)));
    const failures = (answer?.needsYou ?? [])
      .filter((line) => sameSelection(targetOfLine(line), selection))
      .flatMap((line) => failureKey(line) ?? []);
    setClosed((current) => [...current, ...failures]);
  };
  const shown = (report: StatusReport, selection: Selection | null): OutputTab[] => {
    const preview =
      selection === null || pinned.some((kept) => sameSelection(kept, selection))
        ? []
        : [{ selection, pinned: false }];
    const tabs = [...pinned.map((kept) => ({ selection: kept, pinned: true })), ...preview];
    const unseen = (answer?.needsYou ?? []).filter((line) => failureKey(line) !== null).map(targetOfLine);
    return withTails(
      toldApart(
        report,
        tabs.flatMap((tab) => {
          const item = resolve(tab.selection, report);
          if (item === null) {
            return [];
          }
          const failed = unseen.some((target) => sameSelection(target, tab.selection));
          return [{ ...tab, item, unseen: failed, name: nameOf(item), where: whereOf(item), tail: "" }];
        }),
      ),
    );
  };
  return { shown, pin, close };
}

/** What a tab is named after. */
function nameOf(item: Selected): string {
  switch (item.kind) {
    case "service":
      return item.service.service;
    case "compose":
      return item.container.service;
    case "job":
      return item.job.command;
    case "foreign":
      return item.process.kind === "process" ? item.process.command : item.process.name;
    default: {
      const unhandled: never = item;
      throw new Error(`unhandled selection: ${JSON.stringify(unhandled)}`);
    }
  }
}

/** The directory the item runs in: its Worktree, or that of a Job started outside any Repository. */
function directoryOf(item: Selected): string {
  if (item.worktree !== null) {
    return item.worktree.path;
  }
  return item.kind === "job" ? item.job.cwd : "";
}

function whereOf(item: Selected): string {
  return item.worktree === null ? basename(directoryOf(item)) : worktreeLabel(item.worktree);
}

/** The Repository of a Worktree, nothing for a directory outside them. */
function repositoryOf(report: StatusReport, directory: string): string | null {
  const repository = report.repositories.find((candidate) =>
    candidate.worktrees.some((worktree) => worktree.path === directory),
  );
  return repository === undefined ? null : repositoryLabel(repository.git_common_dir);
}

/** How long a word 2 places start with can be and still stay whole in the end that is kept. */
const WHOLE_WORD = 6;

/** How many characters `a` and `b` start with in common. */
function shared(a: string, b: string): number {
  let length = 0;
  while (length < a.length && a[length] === b[length]) {
    length += 1;
  }
  return length;
}

/**
 * A tab is too narrow for 2 long branches, and those of one Repository often start alike: each tab of a name that
 * another one has keeps the end of its `where`, from the word where it parts from the one it shares the most with.
 */
function withTails(tabs: OutputTab[]): OutputTab[] {
  return tabs.map((tab) => {
    const others = tabs.filter((other) => other.name === tab.name && other.where !== tab.where);
    if (others.length === 0) {
      return tab;
    }
    const common = tab.where.slice(0, Math.max(...others.map((other) => shared(tab.where, other.where))));
    const word = common.search(/[^\s/(._-]*$/);
    return { ...tab, tail: tab.where.slice(common.length - word > WHOLE_WORD ? common.length : word) };
  });
}

/**
 * 2 tabs that would read the same while they run in 2 directories add the name of their Repository, such as the `main`
 * Worktree of 2 of them, and their directory when that does not tell them apart either.
 */
function toldApart(report: StatusReport, tabs: OutputTab[]): OutputTab[] {
  return tabs.map((tab) => {
    const directory = directoryOf(tab.item);
    const twins = tabs.filter(
      (other) =>
        other.name === tab.name && other.where === tab.where && directoryOf(other.item) !== directory,
    );
    if (twins.length === 0) {
      return tab;
    }
    const repository = repositoryOf(report, directory);
    const shared = twins.some((other) => repositoryOf(report, directoryOf(other.item)) === repository);
    return {
      ...tab,
      where: `${tab.where} (${repository === null || shared ? directory : repository})`,
    };
  });
}

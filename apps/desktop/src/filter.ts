import { createContext, useContext, type RefObject } from "react";

import { basename } from "./labels";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { foreignName } from "./Rows";

/** The filter of the screen on show: what its field holds and what that does to the lists. */
export interface FilterControl {
  /** What the field holds. */
  text: string;
  /** What the items are matched against, empty while no filter is on. */
  query: string;
  field: RefObject<HTMLInputElement | null>;
  write: (text: string) => void;
  /** Where the focus was when it entered the field, which it goes back to. */
  cameFrom: (element: Element | null) => void;
  /** Clears the filter and gives the focus back to where it was, or to the picked item. */
  leave: () => void;
  /** Goes from the field to the list: picks the picked item, or else the first one shown, and gives it the focus. */
  enterList: () => void;
}

export const FilterContext = createContext<FilterControl>({
  text: "",
  query: "",
  field: { current: null },
  write: () => undefined,
  cameFrom: () => undefined,
  leave: () => undefined,
  enterList: () => undefined,
});

export function useFilter(): FilterControl {
  return useContext(FilterContext);
}

/**
 * Whether an item stays on a filtered screen: the text is part of its name, of the folder of its Worktree, which names
 * the Worktree on its group, or of one of its ports, with or without the colon. Never its kind.
 */
export function matchesFilter(
  query: string,
  name: string,
  worktree: string | null,
  ports: number[],
): boolean {
  const wanted = query.toLowerCase();
  const fields = [
    name,
    worktree === null ? "" : basename(worktree),
    ...ports.map((port) => `:${String(port)}`),
  ];
  return fields.some((field) => field.toLowerCase().includes(wanted));
}

/** The items of a Worktree a filter keeps, by kind, with how many that is out of how many it has. */
export function matchingItems(worktree: WorktreeStatus, query: string) {
  const keeps = (name: string, ports: (number | null)[]): boolean =>
    matchesFilter(
      query,
      name,
      worktree.path,
      ports.filter((port) => port !== null),
    );
  const all = {
    services: worktree.services,
    containers: worktree.containers ?? [],
    jobs: worktree.jobs,
    foreign: worktree.foreign ?? [],
  };
  const services = all.services.filter((service) => keeps(service.service, [service.port]));
  const containers = all.containers.filter((container) => keeps(container.service, [container.port]));
  const jobs = all.jobs.filter((job) => keeps(job.command, []));
  const foreign = all.foreign.filter((process) => keeps(foreignName(process), process.ports));
  return {
    services,
    containers,
    jobs,
    foreign,
    shown: services.length + containers.length + jobs.length + foreign.length,
    total: all.services.length + all.containers.length + all.jobs.length + all.foreign.length,
  };
}

/** "1 of 4": what a group header says while a filter is on. */
export function matchedCount(shown: number, total: number): string {
  return `${String(shown)} of ${String(total)}`;
}

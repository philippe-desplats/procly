import type { StatusReport } from "./protocol/StatusReport";

/** "1 Job", "2 Jobs": how the Overview words a count. */
export function counted(count: number, one: string, many: string): string {
  return `${String(count)} ${count === 1 ? one : many}`;
}

/**
 * What the title bar of the Overview counts: the Services, the Isolated Compose services included, the Jobs, those
 * outside any Repository included, the Foreign processes, and the Worktrees git still lists, with their Repositories.
 */
export function overviewSummary(report: StatusReport): string {
  const worktrees = report.repositories.flatMap((repository) => repository.worktrees);
  const sum = (count: (worktree: (typeof worktrees)[number]) => number): number =>
    worktrees.reduce((total, worktree) => total + count(worktree), 0);
  const services = sum((worktree) => worktree.services.length + (worktree.containers ?? []).length);
  const jobs = sum((worktree) => worktree.jobs.length) + report.jobs_outside_repositories.length;
  const foreign = sum((worktree) => (worktree.foreign ?? []).length);
  const listed = worktrees.filter((worktree) => worktree.listed).length;
  return [
    counted(services, "Service", "Services"),
    counted(jobs, "Job", "Jobs"),
    counted(foreign, "Foreign process", "Foreign processes"),
    `${counted(listed, "Worktree", "Worktrees")} in ${counted(report.repositories.length, "Repository", "Repositories")}`,
  ].join(" · ");
}

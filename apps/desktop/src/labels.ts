import type { RepositoryStatus } from "./protocol/RepositoryStatus";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";

/** The last segment of a path, which names a Worktree that has no branch to name it. */
export function basename(path: string): string {
  const segments = path.split("/").filter((segment) => segment !== "");
  return segments.at(-1) ?? path;
}

type Named = Pick<WorktreeStatus, "path" | "slug" | "branch">;

/**
 * What the drawer header calls a Worktree: its branch, or the basename of its path when it has none. Nothing marks a
 * detached `HEAD`. The bars name it by `worktreeName`.
 */
export function worktreeLabel(worktree: Named): string {
  const branch = worktree.branch ?? "";
  return branch === "" ? basename(worktree.path) : branch;
}

/** The 3 names a Worktree goes by, each with what it is, as the tooltip and the Output drawer list them. */
export function worktreeNames(worktree: Named): [name: string, value: string][] {
  const branch = worktree.branch ?? "";
  return [
    ["Branch", branch === "" ? "none" : branch],
    ["Folder", basename(worktree.path)],
    ["Slug", worktree.slug],
  ];
}

/** What the tooltip of a Worktree shows: the 3 names it goes by. */
export function worktreeTooltip(worktree: Named): string {
  return worktreeNames(worktree)
    .map(([name, value]) => `${name}: ${value}`)
    .join("\n");
}

/**
 * What the bars of the window call the Worktree at `path`: its folder, as the sidebar and its title line do, then its
 * Repository when another Worktree has a folder of the same name, or its path when their Repositories read the same
 * too. Nothing when no Worktree of the status is there.
 */
export function worktreeName(repositories: RepositoryStatus[], path: string): string | null {
  const all = repositories.flatMap((repository) =>
    repository.worktrees.map((worktree) => ({
      path: worktree.path,
      repository: repositoryLabel(repository.git_common_dir),
    })),
  );
  const found = all.find((worktree) => worktree.path === path);
  if (found === undefined) {
    return null;
  }
  const folder = basename(path);
  const twins = all.filter((worktree) => worktree.path !== path && basename(worktree.path) === folder);
  if (twins.length === 0) {
    return folder;
  }
  const shared = twins.some((twin) => twin.repository === found.repository);
  return `${folder} (${shared ? path : found.repository})`;
}

/** "3 need you", "1 needs you":how many lines of Needs you there are, as the sidebar and the Actions panel say it. */
export function needsYouCount(count: number): string {
  return `${count} ${count === 1 ? "needs" : "need"} you`;
}

/** A Repository is named after the directory that holds its `.git`. */
export function repositoryLabel(gitCommonDir: string): string {
  const segments = gitCommonDir.split("/").filter((segment) => segment !== "");
  return segments.at(-1) === ".git" ? (segments.at(-2) ?? gitCommonDir) : (segments.at(-1) ?? gitCommonDir);
}

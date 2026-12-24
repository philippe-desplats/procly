import { describe, expect, it } from "vitest";

import { worktreeLabel, worktreeName, worktreeTooltip } from "./labels";
import type { RepositoryStatus } from "./protocol/RepositoryStatus";

describe("the label of a Worktree", () => {
  it("is its branch", () => {
    expect(worktreeLabel({ path: "/p/work/acme/web-fix", slug: "web_fix", branch: "fix/login" })).toBe(
      "fix/login",
    );
  });

  it("falls back to the basename of its path, without a detached marker, when there is no branch", () => {
    const detached = { path: "/p/work/acme/web-fix/", slug: "web_fix" };

    expect(worktreeLabel({ ...detached, branch: null })).toBe("web-fix");
    expect(worktreeLabel(detached)).toBe("web-fix");
    expect(worktreeLabel({ ...detached, branch: "" })).toBe("web-fix");
    expect(worktreeLabel({ ...detached, branch: null })).not.toMatch(/detached/i);
  });

  it("shows the branch, the basename and the slug in its tooltip", () => {
    const tooltip = worktreeTooltip({ path: "/p/work/acme/web-fix", slug: "web_fix", branch: "fix/login" });

    expect(tooltip).toBe("Branch: fix/login\nFolder: web-fix\nSlug: web_fix");
  });

  it("says there is no branch in its tooltip rather than leaving the line out", () => {
    expect(worktreeTooltip({ path: "/p/work/acme/web", slug: "web" })).toBe(
      "Branch: none\nFolder: web\nSlug: web",
    );
  });
});

describe("the name of a Worktree in the bars", () => {
  const repository = (name: string, ...paths: string[]): RepositoryStatus => ({
    git_common_dir: `/p/work/${name}/.git`,
    worktrees: paths.map((path) => ({
      path,
      slug: "slug",
      main: true,
      listed: true,
      services: [],
      jobs: [],
    })),
  });

  it("is its folder", () => {
    const all = [repository("acme", "/p/work/acme", "/p/work/acme-fix")];

    expect(worktreeName(all, "/p/work/acme-fix")).toBe("acme-fix");
  });

  it("adds its Repository when a Worktree of another one has a folder of the same name", () => {
    const all = [repository("acme", "/p/a/web"), repository("globex", "/p/g/web")];

    expect(worktreeName(all, "/p/a/web")).toBe("web (acme)");
    expect(worktreeName(all, "/p/g/web")).toBe("web (globex)");
  });

  it("is nothing for a directory that is no Worktree of the status", () => {
    expect(worktreeName([repository("acme", "/p/work/acme")], "/p/tmp/scratch")).toBeNull();
  });
});

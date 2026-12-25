import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it } from "vitest";

import { App } from "./App";
import { createDaemonStore, type FailureKey, type NeedsYou, type Update } from "./daemon";
import recorded from "./fixtures/status-sidebar.json";
import type { Response } from "./protocol/Response";

/** 10 Worktrees of 2 Repositories, 2 of them Removed. */
const many = recorded as Response as Response & { response: "status" };

const AT = Date.UTC(2026, 10, 5, 19, 35, 0);

/** `web` of `web-checkout` ended with code 1. */
const WEB_FAILURE: NeedsYou = {
  kind: "service",
  worktree: "/p/work/acme/web-checkout",
  service: "web",
  started_at: 1793820682000,
  end: { kind: "exited", code: 1 },
};

/** The answer where the Job of `web-checkout` ended with code 2. */
function typecheckEnded(): Response {
  return {
    ...many,
    repositories: many.repositories.map((repository) => ({
      ...repository,
      worktrees: repository.worktrees.map((worktree) => ({
        ...worktree,
        jobs: worktree.jobs.map((job) => ({
          ...job,
          state: "ended" as const,
          end: { kind: "exited" as const, code: 2 },
        })),
      })),
    })),
  };
}

/** `web` of `web-search` ended with code 1. */
const SEARCH_FAILURE: NeedsYou = { ...WEB_FAILURE, worktree: "/p/work/acme/web-search" };

/** The answer with no Foreign process in the Worktree whose folder is `folder`. */
function withoutForeign(folder: string): Response {
  return {
    ...many,
    repositories: many.repositories.map((repository) => ({
      ...repository,
      worktrees: repository.worktrees.map((worktree) =>
        worktree.path === `/p/work/acme/${folder}` ? { ...worktree, foreign: [] } : worktree,
      ),
    })),
  };
}

/**
 * The answer cut after its first `count` Worktrees: the 6 of the first Repository, one of them Removed, then those of
 * the second.
 */
function first(count: number): Response {
  let left = count;
  return {
    ...many,
    repositories: many.repositories.flatMap((repository) => {
      const worktrees = repository.worktrees.slice(0, Math.max(0, left));
      left -= worktrees.length;
      return worktrees.length === 0 ? [] : [{ ...repository, worktrees }];
    }),
  };
}

/** Plays the Rust side: the poller has already answered, and nothing else answers. */
function poller(response: Response, needsYou: NeedsYou[] = [], seen: FailureKey[] = []): void {
  mockIPC(
    (command) => {
      if (command === "last_update") {
        return { at_ms: AT, response, needs_you: needsYou, seen } satisfies Update;
      }
      return Promise.reject(new Error(`unexpected command ${command}`));
    },
    { shouldMockEvents: true },
  );
}

/** Renders the window on `response` and gives the sidebar once it lists the Worktrees. */
async function sidebar(
  response: Response = many,
  needsYou: NeedsYou[] = [],
  seen: FailureKey[] = [],
): Promise<HTMLElement> {
  poller(response, needsYou, seen);
  render(<App store={createDaemonStore()} />);
  const nav = screen.getByRole("navigation", { name: "Worktrees" });
  // The queries collapse the line breaks of a tooltip into spaces.
  await within(nav).findByTitle(/Folder: web-checkout /);
  return nav;
}

/** The entry of the Worktree whose folder is `folder`, found by the tooltip that names it. */
function entry(nav: HTMLElement, folder: string): HTMLElement {
  return within(nav).getByTitle(new RegExp(`Folder: ${folder} `));
}

afterEach(() => {
  cleanup();
  clearMocks();
});

describe("the scroll of the sidebar", () => {
  it("keeps the drag region and the footer out of the box that scrolls the entries", async () => {
    const nav = await sidebar();

    const scrolled = nav.querySelector(".sidebar-scroll") as HTMLElement;
    expect(scrolled).toContainElement(within(nav).getByRole("button", { name: /^Overview/ }));
    expect(scrolled).toContainElement(entry(nav, "api-export"));
    expect(scrolled).not.toContainElement(nav.querySelector<HTMLElement>("[data-tauri-drag-region]"));
    expect(scrolled).not.toContainElement(within(nav).getByRole("button", { name: /^Settings/ }));
  });
});

describe("a sidebar of 7 Worktrees or more", () => {
  it("leaves the branches out and folds the Removed Worktrees of each Repository under their count", async () => {
    const nav = await sidebar();

    expect(within(nav).queryByText("feat/checkout")).toBeNull();
    expect(within(nav).queryByText("Main worktree")).toBeNull();
    expect(within(nav).queryByTitle(/Folder: web-old /)).toBeNull();
    expect(within(nav).queryByTitle(/Folder: api-gone /)).toBeNull();
    const folds = within(nav).getAllByRole("button", { name: /^\d+ Removed in / });
    expect(folds.map((fold) => fold.getAttribute("aria-expanded"))).toEqual(["false", "false"]);
  });

  it("names the Repository of each fold, after the count it shows", async () => {
    const nav = await sidebar();

    expect(within(nav).getByRole("button", { name: "1 Removed in web" })).toHaveTextContent(/^1 Removed$/);
    expect(within(nav).getByRole("button", { name: "1 Removed in api" })).toHaveTextContent(/^1 Removed$/);
  });

  it("opens the fold of one Repository on a press, and closes it on the next", async () => {
    const nav = await sidebar();
    const fold = within(nav).getByRole("button", { name: "1 Removed in web" });

    fireEvent.click(fold);

    expect(fold).toHaveAttribute("aria-expanded", "true");
    expect(entry(nav, "web-old")).toHaveAccessibleName("web-old, Removed, site stopped");
    expect(within(nav).queryByTitle(/Folder: api-gone /)).toBeNull();

    fireEvent.click(fold);

    expect(within(nav).queryByTitle(/Folder: web-old /)).toBeNull();
  });

  it("shows a Removed Worktree that is open in the center, whatever its fold says", async () => {
    const nav = await sidebar();

    await act(async () => {
      await emit("open-failure", { kind: "worktree", worktree: "/p/work/acme/web-old" });
    });

    expect(entry(nav, "web-old")).toHaveAttribute("aria-current", "true");
    expect(within(nav).getByRole("button", { name: "1 Removed in web" })).toHaveAttribute(
      "aria-expanded",
      "true",
    );
    expect(within(nav).getByRole("button", { name: "1 Removed in api" })).toHaveAttribute(
      "aria-expanded",
      "false",
    );
  });

  it("never folds away a Removed Worktree that needs the developer, after a failure or a Foreign process", async () => {
    const failed: NeedsYou = { ...WEB_FAILURE, worktree: "/p/work/acme/web-old", service: "site" };
    const foreign: NeedsYou = {
      kind: "foreign",
      worktree: "/p/work/acme/api-gone",
      process: { kind: "process", pid: 4343, command: "node worker.js", ports: [3001] },
    };

    const nav = await sidebar(many, [failed, foreign]);

    expect(entry(nav, "web-old")).toHaveAccessibleName(
      "web-old, Removed, site stopped. Needs you: site exited 1",
    );
    expect(entry(nav, "api-gone")).toHaveAccessibleName(
      "api-gone, Removed. Needs you: a process outside Procly",
    );
    // Nothing is left to fold.
    expect(within(nav).queryByRole("button", { name: /^\d+ Removed in / })).toBeNull();
  });

  it("starts at 7, the Removed ones counted", async () => {
    const nav = await sidebar(first(7));

    expect(within(nav).queryByText("feat/checkout")).toBeNull();
    expect(within(nav).getByRole("button", { name: "1 Removed in web" })).toBeVisible();
  });

  it("is not compact at 6, which draws the branches and the Removed ones in place", async () => {
    const nav = await sidebar(first(6));

    expect(within(nav).getByText("feat/checkout")).toBeVisible();
    expect(entry(nav, "web-old")).toBeVisible();
    expect(within(nav).queryByRole("button", { name: /^\d+ Removed in / })).toBeNull();
  });
});

describe("a Worktree of the sidebar", () => {
  it("gives its whole reason in the tooltip of its line, which is cut, and reads it once", async () => {
    const long: NeedsYou = {
      kind: "job",
      worktree: "/p/work/acme/web-checkout",
      id: "a1b2c3d4",
      command: "cargo test --workspace --locked -- --test-threads 1 --nocapture some_very_long_test_name",
      end: { kind: "exited", code: 101 },
    };

    const nav = await sidebar(many, [long]);

    const checkout = entry(nav, "web-checkout");
    expect(within(checkout).getByTitle(`Needs you: ${long.command} exited 101`)).toBeInTheDocument();
    // The name says the reason, so the description, which the tooltip of the entry is, does not say it again.
    expect(checkout).toHaveAccessibleName(new RegExp(`Needs you: ${long.command} exited 101$`));
    expect(checkout).toHaveAttribute(
      "title",
      "Branch: feat/checkout\nFolder: web-checkout\nSlug: web_checkout",
    );
    expect(entry(nav, "web-login")).toHaveAttribute(
      "title",
      "Branch: feat/login\nFolder: web-login\nSlug: web_login",
    );
  });

  it("counts beside its reason the other lines of Needs you it has", async () => {
    const line = (worktree: string, id: string): NeedsYou => ({
      kind: "job",
      worktree,
      id,
      command: "bun test",
      end: { kind: "exited", code: 1 },
    });

    const nav = await sidebar(many, [
      line("/p/work/acme/web-checkout", "a1"),
      line("/p/work/acme/web-checkout", "a2"),
      line("/p/work/acme/web-login", "b1"),
    ]);

    const checkout = entry(nav, "web-checkout");
    expect(checkout.querySelector(".row-reason-more")).toHaveTextContent("+1");
    expect(checkout).toHaveAccessibleName(
      expect.stringContaining("Needs you: bun test exited 1, and 1 more"),
    );
    expect(entry(nav, "web-login").querySelector(".row-reason-more")).toBeNull();
    expect(entry(nav, "web-login")).toHaveAccessibleName(expect.not.stringContaining("more"));
  });

  it("shows one glyph per Service, Compose service and Job, each with a tooltip saying its state", async () => {
    const checkout = entry(await sidebar(), "web-checkout");

    const glyphs = [...checkout.querySelectorAll("[data-glyph]")].map((glyph) => [
      glyph.parentElement?.getAttribute("title"),
      glyph.getAttribute("data-glyph"),
    ]);
    expect(glyphs).toEqual([
      ["web, exited 1", "ended"],
      ["api, healthy", "healthy"],
      ["postgres, running", "healthy"],
      ["bun run typecheck, running", "job"],
    ]);
  });

  it("draws the end of a Job Rust lists as a failure, and as routine the end it does not list", async () => {
    const job: NeedsYou = {
      kind: "job",
      worktree: "/p/work/acme/web-checkout",
      id: "a1b2c3d4",
      command: "bun run typecheck",
      end: { kind: "exited", code: 2 },
    };
    const glyphOf = (nav: HTMLElement, title: string): string | null | undefined =>
      within(entry(nav, "web-checkout"))
        .getByTitle(title)
        .querySelector("[data-glyph]")
        ?.getAttribute("data-glyph");

    expect(glyphOf(await sidebar(typecheckEnded(), [job]), "bun run typecheck, exited 2")).toBe("failure");
    cleanup();
    clearMocks();

    const nav = await sidebar(typecheckEnded());
    expect(glyphOf(nav, "bun run typecheck, exited 2")).toBe("ended");
    // `web` ended too, and Needs you does not list it either.
    expect(glyphOf(nav, "web, exited 1")).toBe("ended");
  });

  it("draws 5 items as 5 glyphs", async () => {
    const five = withoutForeign("web-search");

    const search = entry(await sidebar(five), "web-search");

    expect(search.querySelectorAll("[data-glyph]")).toHaveLength(5);
  });

  it("gives way past 5 items to a count per state, failures first, and keeps every state in its name", async () => {
    const search = entry(await sidebar(many, [SEARCH_FAILURE]), "web-search");

    const summary = "1 failed, 2 busy or foreign, 2 ok, 1 ended";
    expect(within(search).getByText(summary)).toHaveAttribute("title", summary);
    // The only glyph left is the one of the reason line.
    expect(search.querySelectorAll("[data-glyph]")).toHaveLength(1);
    expect(search).toHaveAccessibleName(
      "web-search, web exited 1, api healthy, site healthy, docs stopped, worker restarting, node server.js started outside Procly. Needs you: web exited 1",
    );
  });

  it("keeps the shape of a Seen failure without its red, says it was seen, and counts it as ended", async () => {
    const seen: FailureKey = {
      kind: "service",
      worktree: "/p/work/acme/web-checkout",
      service: "web",
      started_at: 1793820682000,
    };

    const checkout = entry(await sidebar(many, [], [seen]), "web-checkout");

    const glyph = within(checkout).getByTitle("web, exited 1, seen");
    expect(glyph).toHaveClass("tone-muted");
    expect(glyph.querySelector("[data-glyph]")).toHaveAttribute("data-glyph", "failure");
    expect(checkout).toHaveAccessibleName(/^web-checkout, web exited 1, seen, api healthy,/);
  });

  it("counts a Seen failure as ended in the summary, not as running", async () => {
    const seen: FailureKey = {
      kind: "service",
      worktree: "/p/work/acme/web-search",
      service: "web",
      started_at: 1793820682000,
    };

    const search = entry(await sidebar(many, [], [seen]), "web-search");

    expect(within(search).getByText("2 busy or foreign, 2 ok, 2 ended")).toBeVisible();
  });

  it("shows its name, the folder, and under it its branch", async () => {
    const checkout = entry(await sidebar(first(6)), "web-checkout");

    expect(within(checkout).getByText("web-checkout")).toBeVisible();
    expect(within(checkout).getByText("feat/checkout")).toBeVisible();
  });

  it("lists the states of its items in its accessible name, then why it needs the developer", async () => {
    const nav = await sidebar(many, [WEB_FAILURE]);

    expect(entry(nav, "web-checkout")).toHaveAccessibleName(
      "web-checkout, web exited 1, api healthy, postgres running, bun run typecheck running. Needs you: web exited 1",
    );
  });

  it("says in its accessible name that it is the Main worktree, or that Git no longer lists it", async () => {
    // 6 Worktrees, under the compact mode, so that the Removed one is drawn in place.
    const nav = await sidebar(first(6));

    expect(entry(nav, "web")).toHaveAccessibleName("web, Main worktree, api healthy");
    expect(entry(nav, "web-old")).toHaveAccessibleName("web-old, Removed, site stopped");
  });
});

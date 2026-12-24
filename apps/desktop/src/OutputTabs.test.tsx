import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { createDaemonStore, type NeedsYou, type Update } from "./daemon";
import recorded from "./fixtures/status-overview.json";
import { MENU_CHOICE } from "./menu";
import type { Response } from "./protocol/Response";
import type { ServiceStatus } from "./protocol/ServiceStatus";
import type { StatusReport } from "./protocol/StatusReport";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";

const AT = 1_793_907_200_000;
const LOGIN = "/p/work/acme/web-login";

type Status = StatusReport & { response: "status" };

/** 3 Repositories, 6 Worktrees: `api` runs in web/main and failed in web-login. */
const overview = recorded as unknown as Status;

function answered(report: Status = overview, needsYou: NeedsYou[] = []): Update {
  return { at_ms: AT, response: report as Response, needs_you: needsYou, seen: [] };
}

/** The recorded answer, changed by `change`. */
function changed(change: (status: Status) => void): Status {
  const copy = structuredClone(overview);
  change(copy);
  return copy;
}

function worktreeAt(status: Status, path: string): WorktreeStatus {
  const found = status.repositories
    .flatMap((repository) => repository.worktrees)
    .find((worktree) => worktree.path === path);
  if (found === undefined) {
    throw new Error(`the recorded answer has no Worktree at ${path}`);
  }
  return found;
}

/** A Service `api` that runs, for a Worktree that has none. */
const API: ServiceStatus = {
  service: "api",
  port: 18799,
  reattached: false,
  restartable: true,
  started_at: AT,
  state: "healthy",
};

/** What the window asked of Rust since `open`, by the name of each command. */
let asked: string[] = [];

/** Plays the Rust side, which keeps the window following whatever it asks. */
function rust(last: Update): void {
  asked = [];
  mockIPC(
    (command) => {
      asked.push(command);
      switch (command) {
        case "last_update":
          return last;
        case "follow_logs":
          return new Promise<void>(() => undefined);
        case "service_logs":
          return { response: "logs", output: "" };
        case "refresh":
        case "stop_follow":
        case "set_menu_context":
          return undefined;
        default:
          return Promise.reject(new Error(`unexpected command ${command}`));
      }
    },
    { shouldMockEvents: true },
  );
}

async function open(last: Update = answered()): Promise<HTMLElement> {
  rust(last);
  render(<App store={createDaemonStore()} />);
  return await screen.findByRole("region", { name: "Overview" });
}

function drawer(): HTMLElement {
  return screen.getByRole("region", { name: "Output" });
}

function tabs(): HTMLElement[] {
  return within(drawer()).queryAllByRole("tab");
}

/** The label of each tab, in the order they are drawn. */
const labels = (): string[] => tabs().map((tab) => tab.textContent);

/**
 * What picks `name` in the Worktree whose folder is `folder`, the `nth` of that folder name: a line of Needs you or a
 * row, which says its folder itself, or a tile of the Overview, under the head of its group.
 */
function row(name: string, folder: string, nth = 0): HTMLElement {
  const found = within(screen.getByRole("main"))
    .getAllByRole("button", { name: new RegExp(`^${name}`) })
    .filter((button) => {
      const where =
        button.querySelector(".item-where") ??
        button.closest(".tile-group")?.querySelector(".tile-group-name");
      // The first text of a column of a row is the folder, which a Removed mark may follow.
      return where?.firstChild?.textContent === folder;
    });
  expect(found.length).toBeGreaterThan(nth);
  return found[nth] as HTMLElement;
}

/** A double click as a browser sends it: the click that picks, then the second one and `dblclick`. */
function doubleClick(element: HTMLElement | undefined): void {
  const target = element as HTMLElement;
  fireEvent.click(target);
  fireEvent.click(target);
  fireEvent.doubleClick(target);
}

/** Opens web/main. Every Repository has a `main` Worktree, the tooltip of the sidebar tells them apart by folder. */
function openMain(): void {
  const sidebar = screen.getByRole("navigation", { name: "Worktrees" });
  fireEvent.click(within(sidebar).getByTitle(/Folder: web Slug: web$/));
}

/** Opens web-login, the Worktree of the long branch. */
function openLogin(): void {
  const sidebar = screen.getByRole("navigation", { name: "Worktrees" });
  fireEvent.click(within(sidebar).getByTitle(/Folder: web-login /));
}

/** The center, apart from the sidebar, whose entries name the items of their Worktree too. */
const center = () => within(screen.getByRole("main"));

async function tick(update: Update): Promise<void> {
  await act(async () => {
    await emit("daemon-update", update);
  });
}

afterEach(() => {
  cleanup();
  clearMocks();
});

describe("the preview tab", () => {
  it("is the only tab, and each click replaces it with the item picked", async () => {
    await open();
    expect(tabs()).toEqual([]);

    fireEvent.click(row("api", "web"));
    expect(labels()).toEqual(["api · web"]);
    expect(tabs()[0]).toHaveAttribute("aria-selected", "true");
    expect(tabs()[0]).toHaveAttribute("title", "api · web, preview, double click to keep it open");

    fireEvent.click(row("worker", "web"));

    expect(labels()).toEqual(["worker · web"]);
    expect(tabs()[0]).toHaveAttribute("aria-selected", "true");
  });
});

describe("a pinned tab", () => {
  it("is made by a double click on an item, and survives every click after it", async () => {
    await open();

    doubleClick(row("api", "web"));
    expect(labels()).toEqual(["api · web"]);
    expect(tabs()[0]).toHaveAttribute("title", "api · web");

    fireEvent.click(row("worker", "web"));
    expect(labels()).toEqual(["api · web", "worker · web"]);
    fireEvent.click(row("site", "docs-preview"));
    fireEvent.click(row("site", "docs-old"));

    expect(labels()).toEqual(["api · web", "site · docs-old"]);
    expect(tabs()[0]).toHaveAttribute("aria-selected", "false");
    expect(tabs()[1]).toHaveAttribute("aria-selected", "true");

    // The pinned item picked again is its own tab, and no preview is left beside it.
    fireEvent.click(row("api", "web"));
    expect(labels()).toEqual(["api · web"]);
    expect(tabs()[0]).toHaveAttribute("aria-selected", "true");
  });

  it("is made once, however many times its item is double clicked", async () => {
    await open();

    doubleClick(row("api", "web"));
    doubleClick(row("api", "web"));

    expect(labels()).toEqual(["api · web"]);
  });

  it("is made by the pin button of the preview tab, which then closes it", async () => {
    await open();
    fireEvent.click(row("api", "web"));

    fireEvent.click(within(drawer()).getByRole("button", { name: "Keep api · web open" }));

    expect(tabs()[0]).toHaveAttribute("title", "api · web");
    expect(within(drawer()).queryByRole("button", { name: /^Keep / })).toBeNull();
    fireEvent.click(row("worker", "web"));
    expect(labels()).toEqual(["api · web", "worker · web"]);

    fireEvent.click(within(drawer()).getByRole("button", { name: "Close api · web" }));

    expect(labels()).toEqual(["worker · web"]);
  });

  it("is made by a double click on the preview tab", async () => {
    await open();
    fireEvent.click(row("api", "web"));

    doubleClick(tabs()[0]);
    fireEvent.click(row("worker", "web"));

    expect(labels()).toEqual(["api · web", "worker · web"]);
  });

  it("becomes the preview tab again when it is closed while its item is picked and it is the only one", async () => {
    await open();
    doubleClick(row("api", "web"));

    fireEvent.click(within(drawer()).getByRole("button", { name: "Close api · web" }));

    expect(labels()).toEqual(["api · web"]);
    expect(tabs()[0]).toHaveAttribute("title", "api · web, preview, double click to keep it open");
  });

  it("leaves the pick to the tab before it when the active one is closed", async () => {
    await open();
    doubleClick(row("api", "web"));
    doubleClick(row("worker", "web"));

    fireEvent.click(within(drawer()).getByRole("button", { name: "Close worker · web" }));

    expect(labels()).toEqual(["api · web"]);
    expect(tabs()[0]).toHaveAttribute("aria-selected", "true");
    expect(row("api", "web")).toHaveAttribute("aria-pressed", "true");
  });

  it("leaves the pick to the tab before the middle one, and to the one after the first", async () => {
    await open();
    doubleClick(row("api", "web"));
    doubleClick(row("worker", "web"));
    doubleClick(row("site", "docs-preview"));

    fireEvent.click(tabs()[1] as HTMLElement);
    fireEvent.click(within(drawer()).getByRole("button", { name: "Close worker · web" }));
    expect(row("api", "web")).toHaveAttribute("aria-pressed", "true");

    fireEvent.click(within(drawer()).getByRole("button", { name: "Close api · web" }));
    expect(row("site", "docs-preview")).toHaveAttribute("aria-pressed", "true");
  });

  it("keeps the pick when another tab is closed", async () => {
    await open();
    doubleClick(row("api", "web"));
    doubleClick(row("worker", "web"));
    fireEvent.click(row("site", "docs-preview"));

    fireEvent.click(within(drawer()).getByRole("button", { name: "Close worker · web" }));

    expect(row("site", "docs-preview")).toHaveAttribute("aria-pressed", "true");
    expect(labels()).toEqual(["api · web", "site · docs-preview"]);
  });
});

/** The `api` of web-login, which exited with code 1, as a line of Needs you. */
const LOGIN_FAILURE: NeedsYou = {
  kind: "service",
  worktree: LOGIN,
  service: "api",
  started_at: 1_793_820_682_000,
  end: { kind: "exited", code: 1 },
};

const LOGIN_TAB = "api · web-login";

describe("closing a tab from the keyboard", () => {
  it("leaves the focus on the tab before it, not nowhere", async () => {
    await open();
    doubleClick(row("api", "web"));
    doubleClick(row("worker", "web"));
    doubleClick(row("site", "docs-preview"));
    fireEvent.click(row("api", "web"));
    const button = within(drawer()).getByRole("button", { name: "Close worker · web" });
    button.focus();

    fireEvent.click(button);

    expect(tabs()[0]).toHaveFocus();
  });
});

describe("an unseen failure", () => {
  it("has a pinned tab of its own without anything being picked", async () => {
    await open(answered(overview, [LOGIN_FAILURE]));

    expect(labels()).toEqual([LOGIN_TAB]);
    expect(tabs()[0]).toHaveAttribute("title", LOGIN_TAB);
    expect(tabs()[0]).toHaveAttribute("aria-selected", "false");
    expect(within(drawer()).getByRole("button", { name: `Close ${LOGIN_TAB}` })).toBeInTheDocument();
  });

  it("gets one when it happens while another item is read, and keeps it", async () => {
    await open();
    fireEvent.click(row("worker", "web"));

    await tick(answered(overview, [LOGIN_FAILURE]));
    expect(labels()).toEqual([LOGIN_TAB, "worker · web"]);

    // Marked as Seen, it leaves Needs you and keeps its tab.
    await tick(answered(overview, []));
    expect(labels()).toEqual([LOGIN_TAB, "worker · web"]);
  });

  it("is told apart from the same Service of another Worktree by its label", async () => {
    await open(answered(overview, [LOGIN_FAILURE]));

    fireEvent.click(row("api", "web"));

    expect(labels()).toEqual([LOGIN_TAB, "api · web"]);
  });

  it("stays closed once the developer closed its tab, until the Service fails again", async () => {
    await open(answered(overview, [LOGIN_FAILURE]));

    fireEvent.click(within(drawer()).getByRole("button", { name: `Close ${LOGIN_TAB}` }));
    await tick(answered(overview, [LOGIN_FAILURE]));
    expect(tabs()).toEqual([]);

    const again = changed((status) => {
      const service = worktreeAt(status, LOGIN).services[0];
      if (service !== undefined) {
        service.started_at += 60_000;
      }
    });
    await tick(answered(again, [{ ...LOGIN_FAILURE, started_at: LOGIN_FAILURE.started_at + 60_000 }]));

    expect(labels()).toEqual([LOGIN_TAB]);
  });
});

describe("the other items a tab holds", () => {
  const webMain = "/p/work/acme/web";
  const NODE = { kind: "process" as const, pid: 4812, command: "node server.js", ports: [3000] };
  const SHELL = { id: "o-1", command: "npx serve", cwd: "/tmp/demo" };

  it("pins nothing for a Foreign process of Needs you, which is no failure", async () => {
    const foreign = changed((status) => {
      worktreeAt(status, webMain).foreign = [NODE];
    });

    await open(answered(foreign, [{ kind: "foreign", worktree: webMain, process: NODE }]));

    expect(tabs()).toEqual([]);
    // The line of Needs you comes before the tile.
    fireEvent.click(center().getAllByRole("button", { name: /node server\.js/ })[0] as HTMLElement);
    expect(labels()).toEqual(["node server.js · web"]);
  });

  it("counts a pinned Foreign process of Needs you as no unseen failure behind +N", async () => {
    const foreign = changed((status) => {
      worktreeAt(status, webMain).foreign = [NODE];
    });
    await open(answered(foreign, [{ kind: "foreign", worktree: webMain, process: NODE }]));
    doubleClick(center().getAllByRole("button", { name: /node server\.js/ })[0]);
    doubleClick(row("api", "web"));
    vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(46 + 138);

    fireEvent(window, new Event("resize"));

    expect(within(drawer()).getByRole("button", { name: "1 more tab" })).toBeInTheDocument();
    vi.restoreAllMocks();
  });

  it("pins a failed Job, and stays on the Overview, which lists it in Needs you", async () => {
    const ended = { id: "j-7", command: "make test", cwd: webMain };
    const end = { kind: "exited" as const, code: 2 };
    const withJob = changed((status) => {
      worktreeAt(status, webMain).jobs = [{ ...ended, state: "ended", end }];
    });
    await open(answered(withJob, [{ kind: "job", worktree: webMain, id: "j-7", command: "make test", end }]));
    expect(labels()).toEqual(["make test · web"]);

    fireEvent.click(tabs()[0] as HTMLElement);

    expect(screen.getByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(tabs()[0]).toHaveAttribute("aria-selected", "true");
  });

  it("names the folder of a Job outside Repositories, and goes to the screen that lists it", async () => {
    const outside = changed((status) => {
      status.jobs_outside_repositories = [{ ...SHELL, state: "running" }];
    });
    await open(answered(outside));
    fireEvent.click(screen.getByRole("button", { name: "1 Job" }));
    doubleClick(await center().findByRole("button", { name: /npx serve/ }));
    expect(labels()).toEqual(["npx serve · demo"]);
    openMain();
    doubleClick(center().getByRole("button", { name: /^api/ }));

    fireEvent.click(tabs()[0] as HTMLElement);
    const screenOfJobs = center().getByRole("region", { name: "Outside Repositories" });
    expect(within(screenOfJobs).getByRole("button", { name: /npx serve/ })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    // From there, a tab of a Worktree goes back to it, since that screen does not list its item.
    fireEvent.click(tabs()[1] as HTMLElement);
    expect(within(screen.getByRole("main")).getByRole("heading", { name: "web" })).toBeInTheDocument();
  });

  it("holds an Isolated Compose service, which the Overview lists", async () => {
    const compose = changed((status) => {
      worktreeAt(status, webMain).containers = [
        { service: "db", project: "web-main", compose: "postgres", port: 24002 },
      ];
    });
    await open(answered(compose));
    doubleClick(row("db", "web"));
    fireEvent.click(row("api", "web"));

    fireEvent.click(tabs()[0] as HTMLElement);

    expect(screen.getByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(labels()).toEqual(["db · web"]);
  });
});

describe("the label of a tab", () => {
  it("gives their directory to 2 Jobs outside Repositories that read the same", async () => {
    const twins = changed((status) => {
      status.jobs_outside_repositories = ["/tmp/a/demo", "/tmp/b/demo"].map((cwd) => ({
        id: cwd,
        command: "npx serve",
        cwd,
        state: "running" as const,
      }));
    });
    await open(answered(twins));
    fireEvent.click(screen.getByRole("button", { name: "2 Jobs" }));

    const [first, second] = await screen.findAllByRole("button", { name: /npx serve/ });
    doubleClick(first);
    fireEvent.click(second as HTMLElement);

    expect(labels()).toEqual(["npx serve · demo (/tmp/a/demo)", "npx serve · demo (/tmp/b/demo)"]);
  });

  it("tells a Job outside Repositories from one of a Worktree that reads the same", async () => {
    const webMain = "/p/work/acme/web";
    const job = { id: "j-1", command: "make watch", cwd: webMain, state: "running" as const };
    const both = changed((status) => {
      worktreeAt(status, webMain).jobs = [job];
      status.jobs_outside_repositories = [{ ...job, id: "o-1", cwd: "/tmp/web" }];
    });
    await open(answered(both));
    fireEvent.click(screen.getByRole("button", { name: "1 Job" }));
    doubleClick(await center().findByRole("button", { name: /make watch/ }));
    openMain();

    fireEvent.click(await center().findByRole("button", { name: /make watch/ }));

    // The Worktree keeps the name the bottom bar gives it, the directory outside is the one written whole.
    expect(labels()).toEqual(["make watch · web (/tmp/web)", "make watch · web"]);
  });

  it("adds nothing to 2 Jobs of the same command in the same Worktree", async () => {
    const webMain = "/p/work/acme/web";
    const twice = changed((status) => {
      worktreeAt(status, webMain).jobs = ["j-1", "j-2"].map((id) => ({
        id,
        command: "make watch",
        cwd: webMain,
        state: "running" as const,
      }));
    });
    await open(answered(twice));
    openMain();

    const [first, second] = await center().findAllByRole("button", { name: /make watch/ });
    doubleClick(first);
    fireEvent.click(second as HTMLElement);

    expect(labels()).toEqual(["make watch · web", "make watch · web"]);
  });

  it("names the Repository when 2 of them have a Worktree of the same folder", async () => {
    const twice = changed((status) => {
      const other = worktreeAt(status, "/p/work/acme/docs");
      other.path = "/p/work/acme/docs/web";
      other.services = [API];
    });
    await open(answered(twice));

    doubleClick(row("api", "web"));
    fireEvent.click(row("api", "web", 1));

    expect(labels()).toEqual(["api · web (web)", "api · web (docs)"]);
  });

  it("gives the path of the Worktree when their Repositories have the same name too", async () => {
    const twins = changed((status) => {
      const docs = status.repositories[1];
      if (docs !== undefined) {
        docs.git_common_dir = "/p/other/web/.git";
      }
      const other = worktreeAt(status, "/p/work/acme/docs");
      other.path = "/p/other/web";
      other.services = [API];
    });
    await open(answered(twins));

    doubleClick(row("api", "web"));
    fireEvent.click(row("api", "web", 1));

    expect(labels()).toEqual(["api · web (/p/work/acme/web)", "api · web (/p/other/web)"]);
  });
});

describe("a label cut short", () => {
  /** What stays of each label when it is cut: the end of where it runs, which no other tab of its name shares. */
  const kept = (): (string | null)[] =>
    tabs().map((tab) => tab.querySelector(".drawer-tab-tail")?.textContent ?? null);

  async function openFolders(...folders: string[]): Promise<void> {
    const paths = ["/p/work/acme/web", LOGIN, "/p/work/acme/docs"];
    const named = changed((status) => {
      folders.forEach((folder, index) => {
        const worktree = worktreeAt(status, paths[index] as string);
        worktree.path = `/p/work/acme/${folder}`;
        worktree.services = [API];
      });
    });
    await open(answered(named));
    for (const folder of folders) {
      doubleClick(row("api", folder));
    }
  }

  it("keeps the end that tells 2 folders of the same Service apart", async () => {
    await openFolders("web-checkout-shipping", "web-checkout-payment");

    expect(kept()).toEqual(["shipping", "payment"]);
    expect(labels()).toEqual(["api · web-checkout-shipping", "api · web-checkout-payment"]);
    expect(tabs()[0]).toHaveAttribute("title", "api · web-checkout-shipping");
  });

  it("compares each folder with the one it shares the most with", async () => {
    await openFolders("web-checkout-shipping", "web-checkout-payment", "web-search");

    expect(kept()).toEqual(["shipping", "payment", "search"]);
  });

  it("cuts where the folders part when no word ends near there", async () => {
    await openFolders("web-checkoutshipping", "web-checkoutpayment");

    expect(kept()).toEqual(["shipping", "payment"]);
  });

  it("keeps the whole word that differs rather than its last letters", async () => {
    await openFolders("release-2026-01", "release-2026-02");

    expect(kept()).toEqual(["01", "02"]);
  });

  it("caps a long name, such as a command, so that where it runs stays in the tab", async () => {
    const long = changed((status) => {
      worktreeAt(status, "/p/work/acme/web").jobs = [
        {
          id: "j-long",
          command: "bun run test --coverage --watch",
          cwd: "/p/work/acme/web",
          state: "running",
        },
      ];
    });
    await open(answered(long));
    openMain();

    fireEvent.click(await center().findByRole("button", { name: /bun run test/ }));

    expect(tabs()[0]?.querySelector(".drawer-tab-name")).toHaveClass("drawer-tab-long");
  });

  it("keeps the folder that tells apart 2 Repositories of the same name", async () => {
    const clients = changed((status) => {
      const [web, docs] = status.repositories;
      if (web !== undefined && docs !== undefined) {
        web.git_common_dir = "/p/work/clients/acme/web/.git";
        docs.git_common_dir = "/p/work/clients/globex/web/.git";
        worktreeAt(status, "/p/work/acme/web").path = "/p/work/clients/acme/web";
        const other = worktreeAt(status, "/p/work/acme/docs");
        other.path = "/p/work/clients/globex/web";
        other.services = [API];
      }
    });
    await open(answered(clients));

    doubleClick(row("api", "web"));
    doubleClick(row("api", "web", 1));

    expect(kept()).toEqual(["acme/web)", "globex/web)"]);
    expect(tabs()[1]).toHaveAttribute("title", "api · web (/p/work/clients/globex/web)");
  });

  it("cuts nothing from a tab whose name no other one has", async () => {
    await open();

    doubleClick(row("api", "web"));
    fireEvent.click(row("site", "docs-preview"));

    expect(kept()).toEqual(["", ""]);
    expect(tabs()[0]?.querySelector(".drawer-tab-name")).not.toHaveClass("drawer-tab-twin");
  });

  it("limits a name that 2 tabs have, so that where they run keeps room", async () => {
    await openFolders("web-checkout-shipping", "web-checkout-payment");

    for (const tab of tabs()) {
      expect(tab.querySelector(".drawer-tab-name")).toHaveClass("drawer-tab-twin");
    }
  });
});

describe("a tab picked", () => {
  const webMain = "/p/work/acme/web";

  /** web/main also runs a Job. */
  const withJob = (): Status =>
    changed((status) => {
      worktreeAt(status, webMain).jobs = [
        { id: "a1b2c3d4", command: "make watch", cwd: webMain, state: "running" },
      ];
    });

  it("picks its item and stays on the screen that lists it", async () => {
    await open();
    doubleClick(row("api", "web"));
    fireEvent.click(row("worker", "web"));

    fireEvent.click(tabs()[0] as HTMLElement);

    expect(screen.getByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(row("api", "web")).toHaveAttribute("aria-pressed", "true");
    expect(labels()).toEqual(["api · web"]);
  });

  it("keeps the filter that hides its item, and the bar offers nothing on it", async () => {
    await open();
    // The other button of the bar opens the Actions panel.
    const primary = (): HTMLElement | null =>
      within(screen.getByRole("contentinfo", { name: "Action bar" }))
        .queryAllByRole("button")
        .find((button) => button.getAttribute("aria-keyshortcuts") === "Enter") ?? null;
    doubleClick(row("api", "web"));
    fireEvent.click(row("worker", "web"));
    const field = screen.getByRole<HTMLInputElement>("textbox", { name: "Filter this screen" });
    fireEvent.change(field, { target: { value: "worker" } });

    fireEvent.click(tabs()[0] as HTMLElement);

    expect(field.value).toBe("worker");
    expect(tabs()[0]).toHaveAttribute("aria-selected", "true");
    expect(center().queryByRole("button", { name: /^api/ })).not.toBeInTheDocument();
    expect(primary()).not.toBeInTheDocument();

    // The same pick offers its action once the screen draws it again.
    fireEvent.change(field, { target: { value: "" } });
    expect(primary()).toBeInTheDocument();
  });

  it("goes to the Worktree of its item when the screen on show does not list it", async () => {
    await open(answered(withJob()));
    doubleClick(row("api", "web"));
    openLogin();

    fireEvent.click(tabs()[0] as HTMLElement);

    // A Worktree screen is titled by its folder.
    expect(center().getByRole("heading", { name: "web" })).toBeInTheDocument();
    expect(center().getByRole("button", { name: /^api/ })).toHaveAttribute("aria-pressed", "true");
    expect(labels()).toEqual(["api · web"]);
  });

  it("stays on the Overview for a Job, which it lists as a tile", async () => {
    await open(answered(withJob()));
    openMain();
    doubleClick(await center().findByRole("button", { name: /make watch/ }));
    fireEvent.click(screen.getByRole("button", { name: /^Overview/ }));

    fireEvent.click(tabs()[0] as HTMLElement);

    expect(screen.getByRole("region", { name: "Overview" })).toBeInTheDocument();
    expect(center().getByRole("button", { name: /make watch/ })).toHaveAttribute("aria-pressed", "true");
  });

  it("goes to the Worktree of a Job from the screen of another Worktree", async () => {
    await open(answered(withJob()));
    openMain();
    doubleClick(await center().findByRole("button", { name: /make watch/ }));
    openLogin();

    fireEvent.click(tabs()[0] as HTMLElement);

    expect(center().getByRole("heading", { name: "web" })).toBeInTheDocument();
    expect(center().getByRole("button", { name: /make watch/ })).toHaveAttribute("aria-pressed", "true");
  });
});

describe("the tools of the bar", () => {
  /** Each button of the tools: its accessible name, its tooltip and the text it draws. */
  const tools = (): [string | null, string, string][] =>
    [...drawer().querySelectorAll<HTMLElement>(".drawer-tools button")].map((button) => [
      button.getAttribute("aria-label"),
      button.title,
      button.textContent,
    ]);

  const icon = (name: string, title = name): [string, string, string] => [name, title, ""];

  it("are icons, each with its name for a screen reader and in a tooltip", async () => {
    await open();

    fireEvent.click(row("api", "web"));

    expect(tools()).toEqual([
      icon("Find"),
      icon("Wrap"),
      icon("Follow"),
      icon("Copy Logs Command"),
      icon("Show Output", "Show Output ⌘J"),
    ]);
  });

  it("add Refresh in place of Follow for a Compose service, and say when Wrap is on", async () => {
    const compose = changed((status) => {
      worktreeAt(status, "/p/work/acme/web").containers = [
        { service: "db", project: "web-main", compose: "postgres", port: 24002 },
      ];
    });
    await open(answered(compose));
    fireEvent.click(row("db", "web"));

    fireEvent.click(within(drawer()).getByRole("button", { name: "Show Output" }));
    fireEvent.click(within(drawer()).getByRole("button", { name: "Wrap" }));

    expect(tools()).toEqual([
      icon("Refresh"),
      icon("Find"),
      icon("No Wrap"),
      icon("Copy Logs Command"),
      icon("Hide Output", "Hide Output ⌘J"),
    ]);
    expect(within(drawer()).getByRole("button", { name: "No Wrap" })).toHaveAttribute("data-on", "true");
  });
});

describe("the tabs past the width of the bar", () => {
  /** The width jsdom gives the strip of tabs, which lays nothing out: 0 until a test sets one. */
  let width = 0;

  beforeEach(() => {
    width = 0;
    vi.spyOn(Element.prototype, "clientWidth", "get").mockImplementation(() => width);
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  function resize(next: number): void {
    width = next;
    fireEvent(window, new Event("resize"));
  }

  /** 3 pinned tabs, the last one picked. */
  async function open3(): Promise<void> {
    await open();
    doubleClick(row("api", "web"));
    doubleClick(row("worker", "web"));
    doubleClick(row("site", "docs-preview"));
  }

  const more = (): HTMLElement | null => within(drawer()).queryByRole("button", { name: /more tabs?(,|$)/ });

  it("all show while they fit, each at its least width of 136 px", async () => {
    await open3();

    resize(3 * 138);

    expect(tabs()).toHaveLength(3);
    expect(more()).toBeNull();
  });

  it("go into the +N menu, and the tab picked stays in the bar", async () => {
    await open3();

    resize(3 * 138 - 1);

    expect(labels()).toEqual(["api · web", "site · docs-preview"]);
    expect(more()).toHaveTextContent("+1");
    expect(more()).toHaveAccessibleName("1 more tab");
    expect(more()).toHaveAttribute("aria-expanded", "false");

    resize(46 + 138);

    expect(labels()).toEqual(["site · docs-preview"]);
    expect(more()).toHaveTextContent("+2");
    expect(more()).toHaveAccessibleName("2 more tabs");
  });

  it("keep room for +N itself, which takes the place a second tab would have had", async () => {
    await open3();

    resize(2 * 138 + 10);

    expect(tabs()).toHaveLength(1);
    expect(more()).toHaveTextContent("+2");
  });

  it("leave no menu under the Actions panel, which gives +N the focus back", async () => {
    await open3();
    resize(46 + 138);
    fireEvent.click(more() as HTMLElement);
    expect(within(drawer()).getByRole("menu")).toBeInTheDocument();

    await act(() => emit(MENU_CHOICE, "actions"));

    expect(within(drawer()).queryByRole("menu")).not.toBeInTheDocument();
    fireEvent.keyDown(screen.getByRole("combobox"), { key: "Escape" });
    expect(more()).toHaveFocus();
  });

  it("are picked from the menu, which then holds what left the bar", async () => {
    await open3();
    resize(46 + 2 * 138);

    fireEvent.click(more() as HTMLElement);

    expect(more()).toHaveAttribute("aria-expanded", "true");
    const menu = within(drawer()).getByRole("menu");
    const entries = within(menu).getAllByRole("menuitem");
    expect(entries.map((entry) => entry.textContent)).toEqual(["worker · web"]);
    expect(entries[0]).toHaveFocus();

    fireEvent.click(entries[0] as HTMLElement);

    expect(within(drawer()).queryByRole("menu")).toBeNull();
    expect(labels()).toEqual(["api · web", "worker · web"]);
    expect(tabs()[1]).toHaveAttribute("aria-selected", "true");
    expect(row("worker", "web")).toHaveAttribute("aria-pressed", "true");
  });

  it("leave the menu on Escape with the focus back on +N, and on a press outside it", async () => {
    await open3();
    resize(46 + 138);
    const button = more() as HTMLElement;

    fireEvent.click(button);
    fireEvent.keyDown(within(drawer()).getByRole("menu"), { key: "Escape" });
    expect(within(drawer()).queryByRole("menu")).toBeNull();
    expect(button).toHaveFocus();

    fireEvent.click(button);
    // A press on an entry is not one outside: the entry is still there for the click that follows.
    fireEvent.pointerDown(within(drawer()).getAllByRole("menuitem")[0] as HTMLElement);
    expect(within(drawer()).getByRole("menu")).toBeInTheDocument();
    fireEvent.pointerDown(document.body);
    expect(within(drawer()).queryByRole("menu")).toBeNull();

    fireEvent.click(button);
    fireEvent.click(button);
    expect(within(drawer()).queryByRole("menu")).toBeNull();
  });

  it.each([
    ["on an entry of the menu", (): void => undefined],
    // Tab leaves the menu open behind it, so the Escape has to reach it from anywhere.
    [
      "gone from it",
      (): void => {
        row("worker", "web").focus();
      },
    ],
  ])("close the menu before a filter takes an Escape, with the focus %s", async (_, move) => {
    await open3();
    resize(46 + 138);
    const field = screen.getByRole<HTMLInputElement>("textbox", { name: "Filter this screen" });
    fireEvent.change(field, { target: { value: "worker" } });
    fireEvent.click(more() as HTMLElement);
    move();
    const escape = (): void => {
      fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    };

    escape();

    expect(within(drawer()).queryByRole("menu")).not.toBeInTheDocument();
    expect(field.value).toBe("worker");

    escape();

    expect(field.value).toBe("");
  });

  it("leave an Escape to a sheet opened over the menu, which stays for the next one", async () => {
    await open3();
    resize(46 + 138);
    openMain();
    fireEvent.click(more() as HTMLElement);
    // A key that presses Release… opens the sheet with no press outside the menu.
    fireEvent.click(center().getByRole("button", { name: "Release…" }));
    const sheet = await screen.findByRole("dialog");
    // What a webview does between 2 listeners of a key: the sheet is no longer a dialog of the page.
    sheet.addEventListener("keydown", () => {
      sheet.removeAttribute("role");
    });

    fireEvent.keyDown(within(sheet).getByRole("button", { name: "Cancel" }), { key: "Escape" });

    expect(sheet).not.toBeInTheDocument();
    expect(within(drawer()).getByRole("menu")).toBeInTheDocument();
  });

  /** Opens the Find field of the output on show, which a Tab reaches with the menu still open behind it. */
  function findField(): HTMLElement {
    fireEvent.click(within(drawer()).getByRole("button", { name: "Show Output" }));
    fireEvent.click(within(drawer()).getByRole("button", { name: "Find" }));
    const find = within(drawer()).getByRole("searchbox", { name: "Find in output" });
    find.focus();
    return find;
  }

  it("keep the field of Find whole on the Escape that closes the menu", async () => {
    await open3();
    resize(46 + 138);
    const find = findField();
    fireEvent.click(more() as HTMLElement);
    find.focus();

    // `false` when the window keeps the key, whose default action empties a search field in a webview.
    expect(fireEvent.keyDown(find, { key: "Escape" })).toBe(false);

    expect(within(drawer()).queryByRole("menu")).not.toBeInTheDocument();
  });

  it("leave the next Escape alone once the menu is closed", async () => {
    await open3();
    resize(46 + 138);
    fireEvent.click(more() as HTMLElement);
    fireEvent.keyDown(within(drawer()).getByRole("menu"), { key: "Escape" });
    const find = findField();

    expect(fireEvent.keyDown(find, { key: "Escape" })).toBe(true);

    expect(find).toHaveFocus();
  });

  it("let the menu, then the filter take an Escape", async () => {
    await open3();
    resize(46 + 138);
    const field = screen.getByRole<HTMLInputElement>("textbox", { name: "Filter this screen" });
    fireEvent.change(field, { target: { value: "worker" } });
    fireEvent.click(more() as HTMLElement);
    const escape = (): void => {
      fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Escape" });
    };

    escape();

    expect(within(drawer()).queryByRole("menu")).not.toBeInTheDocument();
    expect(field.value).toBe("worker");

    escape();

    expect(field.value).toBe("");
  });

  it("mark +N while it holds an unseen failure", async () => {
    await open(answered(overview, [LOGIN_FAILURE]));
    doubleClick(row("worker", "web"));
    doubleClick(row("site", "docs-preview"));
    const mark = (): Element | null | undefined => more()?.querySelector('[data-glyph="failure"]');

    resize(46 + 138);

    expect(labels()).toEqual(["site · docs-preview"]);
    expect(more()).toHaveAccessibleName("2 more tabs, 1 with an unseen failure");
    expect(more()).toHaveAttribute("title", "2 more tabs, 1 with an unseen failure");
    expect(mark()).not.toBeNull();

    // Marked as Seen, it is one more tab among the others.
    await tick(answered(overview, []));
    expect(more()).toHaveAccessibleName("2 more tabs");
    expect(mark()).toBeNull();
  });

  it("leave +N unmarked while the unseen failure is in the bar", async () => {
    await open(answered(overview, [LOGIN_FAILURE]));
    doubleClick(row("worker", "web"));
    doubleClick(row("site", "docs-preview"));

    resize(46 + 2 * 138);

    expect(labels()).toEqual([LOGIN_TAB, "site · docs-preview"]);
    expect(more()).toHaveAccessibleName("1 more tab");
  });

  /** Closes a tab as the keyboard does: the focus is on its cross, which is then pressed. */
  function closeFromKeyboard(label: string): void {
    const cross = within(drawer()).getByRole("button", { name: `Close ${label}` });
    act(() => {
      cross.focus();
    });
    fireEvent.click(cross);
  }

  it("give the focus to the tab that takes the place of the only one in the bar, once closed", async () => {
    await open3();
    resize(46 + 138);

    closeFromKeyboard("site · docs-preview");

    expect(labels()).toEqual(["worker · web"]);
    expect(tabs()[0]).toHaveFocus();
  });

  it("give it to the next one when nothing is picked", async () => {
    await open3();
    const sidebar = screen.getByRole("navigation", { name: "Worktrees" });
    fireEvent.click(within(sidebar).getByRole("button", { name: /^Overview/ }));
    resize(46 + 138);
    expect(labels()).toEqual(["api · web"]);

    closeFromKeyboard("api · web");

    expect(labels()).toEqual(["worker · web"]);
    expect(tabs()[0]).toHaveFocus();

    // Given once: the next answer does not take the focus back from where the developer went.
    const show = within(drawer()).getByRole("button", { name: "Show Output" });
    act(() => {
      show.focus();
    });
    await tick(answered(overview, [LOGIN_FAILURE]));
    expect(show).toHaveFocus();
  });

  it("move the focus between the entries of the menu with the arrows", async () => {
    await open3();
    resize(46 + 138);
    fireEvent.click(more() as HTMLElement);
    const menu = within(drawer()).getByRole("menu");
    const [first, second] = within(menu).getAllByRole("menuitem");

    fireEvent.keyDown(menu, { key: "ArrowDown" });
    expect(second).toHaveFocus();
    fireEvent.keyDown(menu, { key: "ArrowDown" });
    expect(first).toHaveFocus();
    fireEvent.keyDown(menu, { key: "ArrowUp" });
    expect(second).toHaveFocus();
  });
});

describe("a pinned tab whose item the Daemon no longer reports", () => {
  it("is dropped, and does not come back with a later item of the same name", async () => {
    await open();
    doubleClick(row("worker", "web"));
    doubleClick(row("api", "web"));

    const without = changed((status) => {
      const main = worktreeAt(status, "/p/work/acme/web");
      main.services = main.services.filter((service) => service.service !== "worker");
    });
    expect(labels()).toEqual(["worker · web", "api · web"]);
    await tick(answered(without));
    expect(labels()).toEqual(["api · web"]);

    await tick(answered());
    expect(labels()).toEqual(["api · web"]);
  });
});

describe("a double click on a tile the drawer would cover", () => {
  /** The smallest window, 960 by 480, where the drawer that opens is 200 px high, over the bottom bar of 36 px. */
  const WINDOW = 480;
  const BOTTOM_BAR = 36;
  interface Box {
    left: number;
    top: number;
    width: number;
    height: number;
  }
  const box = (left: number, top: number, width: number, height: number): Box => ({
    left,
    top,
    width,
    height,
  });
  /**
   * The pickers of the recorded Overview with its failure, as Chromium and WebKit lay them out in that window: the line
   * of Needs you, then the tiles, `api` of web-login, `api` and `worker` of web/main side by side, and 2 `site`.
   */
  const RECORDED = [
    box(267, 93, 410, 19),
    box(253, 161, 218, 71),
    box(253, 274, 218, 72),
    box(481, 274, 218, 72),
    box(253, 389, 218, 71),
    box(253, 503, 218, 71),
  ];
  const [LINE, LOGIN_API, MAIN_API, WORKER] = [0, 1, 2, 3];
  let boxes = RECORDED;
  /** How far the list has scrolled up. */
  let scrolled = 0;
  /** How much of each tile sits under its button, where several port pills take a line of their own. */
  let underButton = 0;

  const pickers = (): Element[] => [...screen.getByRole("main").querySelectorAll("[data-picker]")];
  /** The top edge of the drawer, from the height the app gives it, else that of its bar alone. */
  const drawerTop = (): number => WINDOW - BOTTOM_BAR - (Number.parseFloat(drawer().style.height) || 38);
  const bottomOf = (index: number): number => pickers()[index]?.getBoundingClientRect().bottom ?? 0;
  /** Draws the picker `index` with its top edge at `top`, the others staying as recorded. */
  const moved = (index: number, top: number): Box[] =>
    RECORDED.map((known, other) => (other === index ? { ...known, top } : known));
  /** The point a click lands on: the middle of the picker `index`, at `y` when it is given. */
  function at(index: number, y?: number): { x: number; y: number } {
    const known = boxes[index] as Box;
    return { x: known.left + known.width / 2, y: y ?? known.top + Math.floor(known.height / 2) };
  }

  beforeEach(() => {
    boxes = RECORDED;
    scrolled = 0;
    underButton = 0;
    vi.stubGlobal("innerHeight", WINDOW);
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function rect(this: Element) {
      // A whole tile or row holds its button, and what sits under it.
      const whole = this.matches("li");
      const known = boxes[pickers().indexOf(whole ? (this.querySelector("[data-picker]") ?? this) : this)];
      const top = (known?.top ?? 0) - scrolled;
      return { top, bottom: top + (known?.height ?? 0) + (whole ? underButton : 0) } as DOMRect;
    });
    // As the window does for the nearest edge: the list scrolls until the picker is just above the drawer.
    vi.spyOn(Element.prototype, "scrollIntoView").mockImplementation(function scroll(this: Element) {
      scrolled += Math.max(0, this.getBoundingClientRect().bottom - drawerTop());
    });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  async function openFailing(report: Status = overview): Promise<void> {
    await open(answered(report, [LOGIN_FAILURE]));
    vi.useFakeTimers();
  }

  function wait(milliseconds: number): void {
    act(() => {
      vi.advanceTimersByTime(milliseconds);
    });
  }

  /**
   * What the window shows at a point: the drawer covers the list from its top edge, which its handle reaches 4 px
   * over. Anywhere in the drawer counts as the Stop of its header, the worst thing a stray click can hit.
   */
  function under({ x, y }: { x: number; y: number }): HTMLElement {
    const top = drawerTop();
    if (y >= top - 4 && y < top + 3) {
      return within(drawer()).getByRole("separator", { name: "Resize Output" });
    }
    if (y >= top) {
      // A failed Service has a Restart in that place.
      return within(drawer()).getByRole("button", { name: /^(Stop|Restart) / });
    }
    const found = pickers().find((_, index) => {
      const known = boxes[index] as Box;
      const down = y + scrolled - known.top;
      return x >= known.left && x < known.left + known.width && down >= 0 && down < known.height;
    });
    expect(found).toBeDefined();
    return found as HTMLElement;
  }

  /** The `detail`th click of a sequence, on whatever is drawn at this point when it comes. */
  function press(point: { x: number; y: number }, detail: number, on?: HTMLElement): HTMLElement {
    const target = on ?? under(point);
    const event = { detail, clientX: point.x, clientY: point.y };
    fireEvent.mouseDown(target, event);
    fireEvent.mouseUp(target, event);
    fireEvent.click(target, event);
    return target;
  }

  /** 2 clicks at the same place, `between` ms apart, as the webview sends them: it answers what each one reached. */
  function doubleClickAt(point: { x: number; y: number }, between: number): [HTMLElement, HTMLElement] {
    const first = press(point, 1);
    wait(between);
    const second = press(point, 2);
    fireEvent.doubleClick(second, { detail: 2 });
    return [first, second];
  }

  const PREVIEW = "preview, double click to keep it open";
  const titles = (): (string | null)[] => tabs().map((tab) => tab.getAttribute("title"));
  const SHUT = WINDOW - BOTTOM_BAR - 38;
  const OPEN = WINDOW - BOTTOM_BAR - 200;

  it("opens at once on a tile it covers, and keeps the tile in view", async () => {
    await openFailing();

    press(at(MAIN_API), 1);

    expect(drawerTop()).toBe(OPEN);
    expect(bottomOf(MAIN_API)).toBe(drawerTop());
  });

  it("pins the tile double clicked, whose 2nd click lands on the drawer and does nothing", async () => {
    await openFailing();

    const [first, second] = doubleClickAt(at(MAIN_API), 100);

    expect(first).toBe(pickers()[MAIN_API]);
    expect(second).not.toBe(first);
    expect(titles()).toContain("api · web");
    expect(titles()).not.toContain(`api · web, ${PREVIEW}`);
    expect(asked).toContain("last_update");
    expect(asked.filter((command) => command === "stop_service" || command === "restart_service")).toEqual(
      [],
    );
  });

  it("lets a click that comes back to the same place within 1 s reach nothing of the drawer", async () => {
    await openFailing();

    press(at(WORKER), 1);
    wait(999);
    const second = press(at(WORKER), 1);

    expect(second).toHaveAccessibleName("Stop worker");
    expect(asked).not.toContain("stop_service");

    // The one after it is its own.
    press(at(WORKER), 1);
    expect(asked).toContain("stop_service");
  });

  it("takes a click at the same place for its own after 1 s", async () => {
    await openFailing();

    press(at(WORKER), 1);
    wait(1000);
    press(at(WORKER), 1);

    expect(asked).toContain("stop_service");
  });

  it("holds nothing that comes back to the same place outside the drawer", async () => {
    await openFailing();
    const refresh = within(screen.getByRole("main")).getByRole("button", { name: "Refresh" });

    press(at(WORKER), 1);
    press(at(WORKER), 1, refresh);

    expect(asked).toContain("refresh");
  });

  it("takes a click elsewhere in the drawer for its own at once", async () => {
    await openFailing();

    press(at(WORKER), 1);
    const stop = under(at(WORKER));
    press({ x: at(WORKER).x + 6, y: at(WORKER).y }, 1, stop);

    expect(asked).toContain("stop_service");
  });

  it("starts no resize on the handle with the 2nd press of a double click", async () => {
    boxes = moved(MAIN_API, 207);
    await openFailing();
    const point = at(MAIN_API);
    press(point, 1);
    const handle = under(point);
    expect(handle).toHaveAccessibleName("Resize Output");
    handle.setPointerCapture = () => undefined;

    fireEvent.pointerDown(handle, { button: 0, clientX: point.x, clientY: point.y });
    fireEvent.pointerMove(handle, { clientX: point.x, clientY: point.y - 3 });

    expect(drawerTop()).toBe(OPEN);
  });

  it("resizes from a press on the handle away from the place of the pick", async () => {
    await openFailing();
    press(at(LOGIN_API), 1);
    const handle = within(drawer()).getByRole("separator", { name: "Resize Output" });
    handle.setPointerCapture = () => undefined;

    fireEvent.pointerDown(handle, { button: 0, clientX: at(LOGIN_API).x, clientY: OPEN });
    fireEvent.pointerMove(handle, { clientX: at(LOGIN_API).x, clientY: OPEN - 3 });

    expect(drawerTop()).toBe(OPEN - 3);
  });

  it("lets the 2nd click of a double click on Show output reach no button of the drawer", async () => {
    await openFailing();
    const point = { x: 600, y: 300 };
    const show = within(screen.getByRole("main")).getByRole("button", { name: "Show output, api" });

    press(point, 1, show);
    const mark = within(drawer()).getByRole("button", { name: "Mark as Seen" });
    press(point, 2, mark);
    fireEvent.doubleClick(mark, { detail: 2 });

    expect(asked).toContain("last_update");
    expect(asked).not.toContain("mark_seen");
    // A click of its own marks the failure.
    press(point, 1, mark);
    expect(asked).toContain("mark_seen");
  });

  it("brings the whole tile above the drawer, what sits under its button included", async () => {
    underButton = 24;
    await openFailing();

    press(at(MAIN_API), 1);

    expect(bottomOf(MAIN_API) + underButton).toBe(drawerTop());
  });

  it("stays open when a tile it covers in part is picked", async () => {
    // `api` of web/main straddles the top edge of the open drawer.
    boxes = moved(MAIN_API, 215);
    await openFailing();
    press(at(LOGIN_API), 1);

    expect(press(at(MAIN_API, 236), 1)).toBe(pickers()[MAIN_API]);

    expect(drawerTop()).toBe(OPEN);
  });

  it("opens at once on a tile it does not cover", async () => {
    await openFailing();

    press(at(LOGIN_API), 1);

    expect(drawerTop()).toBe(OPEN);
    expect(scrolled).toBe(0);
  });

  it("opens on a tile picked from the keyboard, and keeps it in view", async () => {
    await openFailing();

    fireEvent.click(pickers()[MAIN_API] as Element);

    expect(drawerTop()).toBe(OPEN);
    expect(bottomOf(MAIN_API)).toBe(drawerTop());
  });

  it("opens at once on a right-clicked tile, and keeps it in view", async () => {
    await openFailing();

    fireEvent.contextMenu(pickers()[MAIN_API] as Element);

    expect(drawerTop()).toBe(OPEN);
    expect(bottomOf(MAIN_API)).toBe(drawerTop());
  });

  it("leaves the list where the developer scrolled it when the drawer is hidden and shown again", async () => {
    await openFailing();
    press(at(MAIN_API), 1);
    fireEvent.click(within(drawer()).getByRole("button", { name: "Hide Output" }));
    scrolled = 0;

    fireEvent.click(within(drawer()).getByRole("button", { name: "Show Output" }));

    expect(scrolled).toBe(0);
  });

  it("never reaches Stop when the system allows longer than 1 s between the 2 clicks", async () => {
    // `worker`, a Service that runs, on a tile drawn where the Stop of the drawer lands on it.
    await openFailing();

    const [first, second] = doubleClickAt(at(WORKER), 1500);

    expect(first).toBe(pickers()[WORKER]);
    expect(second).toHaveAccessibleName("Stop worker");
    expect(asked).toContain("last_update");
    expect(asked).not.toContain("stop_service");
    expect(titles()).toContain("worker · web");

    // The same button answers a click of its own.
    fireEvent.mouseDown(second, { detail: 1 });
    fireEvent.click(second, { detail: 1 });
    expect(asked).toContain("stop_service");
  });

  it("holds the same for a line of Needs you", async () => {
    boxes = moved(LINE, 300);
    await openFailing(
      changed((status) => {
        for (const service of worktreeAt(status, LOGIN).services) {
          service.restartable = true;
        }
      }),
    );

    const [first, second] = doubleClickAt(at(LINE), 1500);

    expect(first).toBe(pickers()[LINE]);
    expect(second).toHaveAccessibleName("Restart api");
    expect(asked).not.toContain("restart_service");
    expect(titles()).toContain("api · web-login");

    // The same button answers a click of its own.
    fireEvent.mouseDown(second, { detail: 1 });
    fireEvent.click(second, { detail: 1 });
    expect(asked).toContain("restart_service");
  });

  it("never reaches the handle, which would close the drawer", async () => {
    // A tile whose middle is under the place where the handle is drawn once the drawer is open.
    boxes = moved(MAIN_API, 207);
    await openFailing();

    const [first, second] = doubleClickAt(at(MAIN_API), 700);

    expect(first).toBe(pickers()[MAIN_API]);
    expect(second).toHaveAccessibleName("Resize Output");
    expect(drawerTop()).toBe(OPEN);
  });

  it("leaves a double click on the handle itself to close the drawer", async () => {
    await openFailing();
    press(at(LOGIN_API), 1);

    doubleClickAt({ x: at(LOGIN_API).x, y: drawerTop() }, 100);

    expect(drawerTop()).toBe(SHUT);
  });
});

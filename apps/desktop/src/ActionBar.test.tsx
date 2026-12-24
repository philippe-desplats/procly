import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it } from "vitest";

import { App } from "./App";
import { createDaemonStore, type FailureKey, type NeedsYou, type Update } from "./daemon";
import machine from "./fixtures/doctor.json";
import reworded from "./fixtures/doctor-daemon-reworded.json";
import drift from "./fixtures/doctor-release-drift.json";
import gc from "./fixtures/gc.json";
import recorded from "./fixtures/status-tiles.json";
import type { Response } from "./protocol/Response";
import type { StatusReport } from "./protocol/StatusReport";

/** 4 Worktrees with a Service in every state, a Compose service, a Job, and a Foreign process. */
const tiled = recorded as unknown as StatusReport & { response: "status" };

/** When the poller read the answer. */
const AT = Date.UTC(2026, 10, 5, 19, 35, 0);

function answered(
  response: Response = tiled,
  attention: { needsYou?: NeedsYou[]; seen?: FailureKey[] } = {},
): Update {
  return { at_ms: AT, response, needs_you: attention.needsYou ?? [], seen: attention.seen ?? [] };
}

/** A command the window sent, with what it sent along. */
interface Sent {
  command: string;
  args: unknown;
}

/**
 * Plays the Rust side: `last` is what the poller has already answered, `handlers` answer a command of their own, and
 * every command the window sends is kept.
 */
function rust(last: Update | null, handlers: Record<string, (args: unknown) => unknown> = {}): Sent[] {
  const sent: Sent[] = [];
  mockIPC(
    (command, args) => {
      sent.push({ command, args });
      const handler = handlers[command];
      if (handler !== undefined) {
        return handler(args);
      }
      switch (command) {
        case "last_update":
          return last;
        case "doctor":
          return machine;
        case "list_orphans":
          return gc;
        case "refresh":
        case "stop_follow":
        case "set_menu_context":
          return undefined;
        // The drawer follows what is picked: it waits for output that never comes.
        case "follow_logs":
          return new Promise<void>(() => undefined);
        default:
          return Promise.reject(new Error(`unexpected command ${command}`));
      }
    },
    { shouldMockEvents: true },
  );
  return sent;
}

async function tick(update: Update): Promise<void> {
  await act(async () => {
    await emit("daemon-update", update);
  });
}

const bar = (): HTMLElement => screen.getByRole("contentinfo", { name: "Action bar" });
const sidebar = (): HTMLElement => screen.getByRole("navigation", { name: "Worktrees" });

/** Picks the tile named `name` in the group of the Worktree whose folder is `folder`, on the Overview. */
async function pick(folder: string, name: string): Promise<HTMLElement> {
  const overview = await screen.findByRole("region", { name: "Overview" });
  const heading = within(overview).getByRole("heading", { name: folder, level: 3 });
  const group = within(heading.closest("section") as HTMLElement);
  const picker = group.getByText(name, { selector: ".tile-name" }).closest("button") as HTMLElement;
  fireEvent.click(picker);
  return picker;
}

/** What the bar names Enter does, `null` when it names nothing. */
const primary = (): HTMLElement | null =>
  // The bar also holds the button of the Actions panel, which Enter does not run.
  within(bar())
    .queryAllByRole("button")
    .find((button) => button.getAttribute("aria-keyshortcuts") === "Enter") ?? null;

/** A copy of the recorded answer that `change` has altered. */
function altered(change: (worktrees: StatusReport["repositories"][number]["worktrees"]) => void): Response {
  const answer = structuredClone(tiled);
  change(answer.repositories.flatMap((repository) => repository.worktrees));
  return answer;
}

/** The `build` Job of the `web-login` Worktree ended with a code 3, which Rust lists in Needs you until it is Seen. */
const failedBuild = altered((worktrees) => {
  const job = worktrees[1]?.jobs[0];
  if (job?.state === "ended") {
    job.end = { kind: "exited", code: 3 };
  }
});
const buildFailure: NeedsYou = {
  kind: "job",
  worktree: "/p/work/acme/web-login",
  id: "e5f6a7b8",
  command: "bun run build",
  end: { kind: "exited", code: 3 },
};

/** The `api` Service of the `web-login` Worktree, which ended with a code 1, and the `site` one of `web-old`. */
const apiKey: FailureKey = {
  kind: "service",
  worktree: "/p/work/acme/web-login",
  service: "api",
  started_at: 1_793_820_682_000,
};
const siteKey: FailureKey = {
  kind: "service",
  worktree: "/p/work/acme/web-old",
  service: "site",
  started_at: 1_793_907_000_000,
};
const apiFailure: NeedsYou = { ...apiKey, end: { kind: "exited", code: 1 } };
const siteFailure: NeedsYou = { ...siteKey, end: { kind: "exited", code: 1 } };

/** The answer in which `site`, which the app cannot restart, ended with a code 1 rather than on a stop. */
const failedSite = altered((worktrees) => {
  const site = worktrees[2]?.services[0];
  if (site?.state === "ended") {
    site.end = { kind: "exited", code: 1 };
  }
});

/** A failure of `api` that is Seen: still a failure, and the drawer does not open by itself for it. */
const SEEN_API = { seen: [apiKey] };

/** A change of one Service of the recorded answer, which `state` replaces the state of. */
function inState(worktree: number, service: number, state: object): Response {
  return altered((worktrees) => {
    const changed = worktrees[worktree]?.services[service];
    if (changed !== undefined) {
      Object.assign(changed, state);
    }
  });
}

afterEach(() => {
  cleanup();
  clearMocks();
});

describe("the primary action the bar names for the selection", () => {
  it.each([
    ["web", "api", "Open localhost:18731", "a healthy Service that listens"],
    ["web-login", "api", "Restart", "a failed Service the Daemon can restart"],
    ["web", "cron", "Copy Up Command", "a Service that never started"],
    ["web-old", "site", "Copy Restart Command", "a failed Service the app cannot restart"],
    ["web", "db", "Copy port 24050", "a Compose service with a port"],
    ["web", "node server.js", "Copy kill 4242", "a Foreign process"],
  ])("names, for %s %s, %s: %s", async (folder, name, action) => {
    rust(answered(failedSite, { needsYou: [apiFailure, siteFailure] }));
    render(<App store={createDaemonStore()} />);

    await pick(folder, name);

    expect(primary()).toHaveAccessibleName(action);
    expect(primary()).toHaveTextContent(`${action}↵`);
    expect(primary()).toHaveAttribute("aria-keyshortcuts", "Enter");
    // What Enter acts on is named beside it, with its Worktree.
    expect(within(bar()).getByTitle(`${name} · ${folder}`)).toHaveTextContent(`${name} · ${folder}`);
  });

  it("shows the Enter hint only where Enter runs the action", async () => {
    rust(answered(tiled, SEEN_API));
    render(<App store={createDaemonStore()} />);
    const picked = await pick("web-login", "api");
    const run = (): HTMLElement => within(bar()).getByRole("button", { name: "Restart" });
    const focus = (element: HTMLElement): void => {
      act(() => element.focus());
    };
    const drawer = screen.getByRole("region", { name: "Output" });
    fireEvent.click(within(drawer).getByRole("button", { name: "Show Output" }));
    fireEvent.click(within(drawer).getByRole("button", { name: "Find" }));

    for (const elsewhere of [
      within(drawer).getByRole("searchbox", { name: "Find in output" }),
      screen.getByRole("textbox", { name: "Filter this screen" }),
      within(drawer).getByRole("tab", { selected: true }),
    ]) {
      focus(elsewhere);
      expect(run(), elsewhere.outerHTML).toHaveTextContent(/^Restart$/);
      expect(run()).not.toHaveAttribute("aria-keyshortcuts");
    }
    for (const here of [picked, run()]) {
      focus(here);
      expect(run(), here.outerHTML).toHaveTextContent("Restart↵");
      expect(run()).toHaveAttribute("aria-keyshortcuts", "Enter");
    }
    const field = screen.getByRole("textbox", { name: "Filter this screen" });
    focus(field);
    // Back on nothing, Enter is for the action again.
    act(() => field.blur());
    expect(run()).toHaveTextContent("Restart↵");
  });

  it("names the Worktree beside the item, which tells 2 Services of one name apart", async () => {
    rust(answered(tiled, SEEN_API));
    render(<App store={createDaemonStore()} />);

    await pick("web", "api");
    expect(within(bar()).getByTitle("api · web")).toBeVisible();

    await pick("web-login", "api");
    expect(within(bar()).getByTitle("api · web-login")).toBeVisible();
  });

  it("names the Repository of a folder that 2 Worktrees share, in the bar as on its tab", async () => {
    const answer = structuredClone(tiled);
    const other = answer.repositories[1];
    const [main] = other?.worktrees ?? [];
    if (other === undefined || main === undefined) {
      throw new Error("the answer holds 2 Repositories");
    }
    other.git_common_dir = "/p/work/globex/web/.git";
    main.path = "/p/work/globex/web";
    main.services = [
      { service: "api", port: 18800, reattached: false, started_at: 1, state: "healthy", restartable: true },
    ];
    rust(answered(answer));
    render(<App store={createDaemonStore()} />);

    const overview = await screen.findByRole("region", { name: "Overview" });
    const [, second] = within(overview).getAllByRole("heading", { name: "web", level: 3 }).slice(-2);
    const group = within(second?.closest("section") as HTMLElement);
    fireEvent.click(group.getByText("api", { selector: ".tile-name" }).closest("button") as HTMLElement);

    // Both Repositories read `web`, so the path tells them apart.
    expect(within(bar()).getByTitle("api · web (/p/work/globex/web)")).toBeVisible();
    expect(screen.getByRole("tab", { selected: true })).toHaveAttribute(
      "title",
      expect.stringContaining("api · web (/p/work/globex/web)"),
    );
  });

  it("names the directory of a Job started outside any Repository", async () => {
    const answer = structuredClone(tiled);
    Object.assign(answer.jobs_outside_repositories[0] ?? {}, {
      state: "ended",
      end: { kind: "exited", code: 2 },
    });
    const failure: NeedsYou = {
      kind: "job",
      worktree: null,
      id: "c0ffee01",
      command: "make watch",
      end: { kind: "exited", code: 2 },
    };
    rust(answered(answer, { needsYou: [failure] }));
    render(<App store={createDaemonStore()} />);

    await pick("Outside Repositories", "make watch");

    expect(within(bar()).getByTitle("make watch · /p/tmp/scratch")).toBeVisible();
  });

  it("names Restart, not Mark as Seen, for a Service whose failure is not Seen", async () => {
    rust(answered(tiled, { needsYou: [apiFailure] }));
    render(<App store={createDaemonStore()} />);

    await pick("web-login", "api");

    const drawer = screen.getByRole("region", { name: "Output" });
    expect(within(drawer).getByRole("button", { name: "Mark as Seen" })).toBeInTheDocument();
    expect(primary()).toHaveAccessibleName("Restart");
  });

  it.each([
    ["a healthy Service that listens nowhere", "web", "worker", inState(0, 1, { state: "healthy" })],
    ["a starting Service that listens nowhere", "web", "worker", inState(0, 1, { state: "starting" })],
    ["a restarting Service", "web", "worker", tiled],
    ["a Service that has not become healthy yet", "web", "api", inState(0, 0, { state: "starting" })],
    ["a restarting Service that has a port", "web", "api", inState(0, 0, { state: "restarting" })],
    [
      "a Service that ended with a code 0",
      "web-login",
      "api",
      inState(1, 0, { end: { kind: "exited", code: 0 } }),
    ],
    ["a Service that was stopped", "web-login", "api", inState(1, 0, { end: { kind: "stopped" } })],
    ["a stopped Service the app cannot restart", "web-old", "site", tiled],
  ])("names nothing for %s, and Enter sends nothing", async (_case, folder, name, response) => {
    const sent = rust(answered(response), RESTARTED);
    render(<App store={createDaemonStore()} />);

    await pick(folder, name);
    const notPrevented = await enter();

    expect(primary()).not.toBeInTheDocument();
    expect(notPrevented).toBe(true);
    expect(actions(sent)).toEqual([]);
  });

  it("names Mark as Seen for a Job whose failure is not Seen", async () => {
    rust(answered(failedBuild, { needsYou: [buildFailure] }));
    render(<App store={createDaemonStore()} />);

    await pick("web-login", "bun run build");

    expect(primary()).toHaveAccessibleName("Mark as Seen");
  });

  it("names nothing for a Job whose failure is Seen", async () => {
    rust(answered(failedBuild, { seen: [{ kind: "job", id: "e5f6a7b8" }] }));
    render(<App store={createDaemonStore()} />);

    await pick("web-login", "bun run build");

    expect(primary()).not.toBeInTheDocument();
  });

  it.each([
    ["web", "bun test --watch", "a running Job"],
    ["web-login", "bun run build", "a Job that ended on its own"],
  ])("names nothing for %s %s, %s", async (folder, name) => {
    rust(answered());
    render(<App store={createDaemonStore()} />);

    await pick(folder, name);

    expect(primary()).not.toBeInTheDocument();
  });

  it("names nothing while nothing is selected, on the Overview as on a Worktree", async () => {
    rust(answered());
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("region", { name: "Overview" });
    expect(primary()).not.toBeInTheDocument();

    await pick("web", "api");
    fireEvent.click(within(sidebar()).getByTitle(/Folder: web-login/));

    expect(primary()).not.toBeInTheDocument();
  });

  it("names nothing for a Compose service without a port, nor for a Foreign container", async () => {
    rust(
      answered(
        altered(([web]) => {
          if (web !== undefined) {
            web.containers = [{ service: "db", project: "acme-web", compose: "postgres", port: null }];
            web.foreign = [
              { kind: "container", name: "old-redis", project: "old", service: "redis", ports: [] },
            ];
          }
        }),
      ),
    );
    render(<App store={createDaemonStore()} />);

    await pick("web", "db");
    expect(primary()).not.toBeInTheDocument();
    await pick("web", "old-redis");
    expect(primary()).not.toBeInTheDocument();
  });

  it("goes with the selection when the Daemon stops reporting it", async () => {
    rust(answered(tiled, SEEN_API));
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "api");
    expect(primary()).toHaveAccessibleName("Restart");

    await tick(
      answered(
        altered((worktrees) => worktrees[1]?.services.splice(0)),
        SEEN_API,
      ),
    );

    expect(primary()).not.toBeInTheDocument();
  });
});

/** A clipboard that keeps what is written to it. */
function clipboard(): string[] {
  const written: string[] = [];
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: (text: string) => {
        written.push(text);
        return Promise.resolve();
      },
    },
  });
  return written;
}

/** The toast over the window, empty while there is none. */
const toast = (): HTMLElement => document.querySelector(".toast-region") as HTMLElement;

/** Presses Enter on what has the focus, or on nothing, and lets what it starts run. */
async function enter(
  target: Element = document.body,
  held: Partial<KeyboardEventInit> = {},
): Promise<boolean> {
  let notPrevented = true;
  await act(async () => {
    notPrevented = fireEvent.keyDown(target, { key: "Enter", ...held });
    await Promise.resolve();
  });
  return notPrevented;
}

/** The commands that act on something, among all the window sent. */
function actions(sent: Sent[]): Sent[] {
  const acting = ["restart_service", "stop_service", "open_localhost", "mark_seen"];
  return sent.filter(({ command }) => acting.includes(command));
}

const RESTARTED = { restart_service: () => ({ response: "up", services: [] }) };

const RESTART_API = {
  command: "restart_service",
  args: { service: "api", cwd: "/p/work/acme/web-login" },
};

describe("Enter", () => {
  it("restarts the Service through the command of the Restart button", async () => {
    const sent = rust(answered(tiled, SEEN_API), RESTARTED);
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "api");

    await enter();

    expect(actions(sent)).toEqual([RESTART_API]);
  });

  it("shows why a Restart was refused as the button does, in the drawer it opens", async () => {
    rust(answered(tiled, SEEN_API), {
      restart_service: () => ({ response: "error", message: "port 18742 is taken" }),
    });
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "api");

    await enter();

    const drawer = screen.getByRole("region", { name: "Output" });
    expect(await within(drawer).findByRole("alert")).toHaveTextContent("port 18742 is taken");
    expect(within(drawer).getByRole("button", { name: "Hide Output" })).toBeInTheDocument();
  });

  it("restarts once while a Restart is under way, its button disabled", async () => {
    const sent = rust(answered(tiled, SEEN_API), { restart_service: () => new Promise(() => undefined) });
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "api");

    await enter();
    await enter();

    expect(actions(sent)).toEqual([RESTART_API]);
    expect(primary()).toBeDisabled();
  });

  it("runs the same action as a click on the button of the bar", async () => {
    const sent = rust(answered(tiled, SEEN_API), RESTARTED);
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "api");

    await act(async () => {
      fireEvent.click(primary() as HTMLElement);
      await Promise.resolve();
    });

    expect(actions(sent)).toEqual([RESTART_API]);
  });

  it("opens the address of a healthy Service", async () => {
    const sent = rust(answered(), { open_localhost: () => undefined });
    render(<App store={createDaemonStore()} />);
    await pick("web", "api");

    await enter();

    expect(actions(sent)).toEqual([{ command: "open_localhost", args: { url: "http://localhost:18731" } }]);
  });

  it("shows why the address could not be opened as the button does, in the drawer it opens", async () => {
    rust(answered(), {
      open_localhost: () => Promise.reject({ kind: "task", message: "no browser answered" }),
    });
    render(<App store={createDaemonStore()} />);
    await pick("web", "api");

    await enter();

    const drawer = screen.getByRole("region", { name: "Output" });
    expect(await within(drawer).findByRole("alert")).toHaveTextContent("no browser answered");
    expect(within(drawer).getByRole("button", { name: "Hide Output" })).toBeInTheDocument();
  });

  it.each([
    ["web", "node server.js", "kill 4242", "Copied kill 4242"],
    ["web", "cron", "(cd /p/work/acme/web && procly up cron)", "Copied the up command"],
    ["web-old", "site", "(cd /p/work/acme/web-old && procly restart site)", "Copied the restart command"],
    ["web", "db", "24050", "Copied port 24050"],
  ])("on %s %s copies %s and says so, sending nothing to the Daemon", async (folder, name, text, said) => {
    const written = clipboard();
    const sent = rust(answered(failedSite, { seen: [siteKey] }));
    render(<App store={createDaemonStore()} />);
    await pick(folder, name);

    await enter();

    expect(written).toEqual([text]);
    expect(toast()).toHaveTextContent(said);
    expect(toast().querySelector(".toast .fact-icon")).toHaveAttribute("data-icon", "check");
    expect(actions(sent)).toEqual([]);
  });

  it("marks the failure of a Job as Seen", async () => {
    const sent = rust(answered(failedBuild, { needsYou: [buildFailure] }), { mark_seen: () => undefined });
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "bun run build");

    await enter();

    expect(actions(sent)).toEqual([{ command: "mark_seen", args: { key: { kind: "job", id: "e5f6a7b8" } } }]);
  });

  it("runs the action from the picked tile, which holds the focus after the arrows", async () => {
    const sent = rust(answered(tiled, SEEN_API), RESTARTED);
    render(<App store={createDaemonStore()} />);
    const picked = await pick("web-login", "api");

    const notPrevented = await enter(picked);

    expect(notPrevented).toBe(false);
    expect(actions(sent)).toEqual([RESTART_API]);
  });

  it("runs nothing from the resize handle of the drawer, which holds the focus after a drag", async () => {
    const sent = rust(answered(tiled, SEEN_API), RESTARTED);
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "api");

    const notPrevented = await enter(screen.getByRole("separator", { name: "Resize Output" }));

    expect(notPrevented).toBe(true);
    expect(actions(sent)).toEqual([]);
  });

  it("leaves Enter to any other control, to a field, and to a held or repeated key", async () => {
    const sent = rust(answered(tiled, SEEN_API), RESTARTED);
    render(<App store={createDaemonStore()} />);
    const other = await pick("web", "worker");
    await pick("web-login", "api");
    const drawer = screen.getByRole("region", { name: "Output" });
    fireEvent.click(within(drawer).getByRole("button", { name: "Show Output" }));
    fireEvent.click(within(drawer).getByRole("button", { name: "Find" }));
    // A toggle that stays pressed is no picked row or tile.
    const follow = within(drawer).getByRole("button", { name: "Follow" });
    expect(follow).toHaveAttribute("aria-pressed", "true");
    const fields = ["textarea", "select", "a"].map((tag) => {
      const element = document.body.appendChild(document.createElement(tag));
      element.setAttribute("href", "#");
      return element;
    });

    for (const control of [
      other,
      follow,
      screen.getByRole("button", { name: "Refresh" }),
      within(sidebar()).getByRole("button", { name: /^Settings/ }),
      ...fields,
    ]) {
      expect(await enter(control)).toBe(true);
    }
    // The field of Find takes Enter for its next match.
    await enter(within(drawer).getByRole("searchbox", { name: "Find in output" }));
    for (const field of fields) {
      field.remove();
    }
    for (const held of [{ metaKey: true }, { ctrlKey: true }, { shiftKey: true }, { altKey: true }]) {
      await enter(document.body, held);
    }
    await enter(document.body, { repeat: true });
    for (const key of [" ", "r", "Tab"]) {
      fireEvent.keyDown(document.body, { key });
    }
    // The letter started the filter, which hides the picked item and the action with it.
    fireEvent.keyDown(screen.getByRole("textbox", { name: "Filter this screen" }), { key: "Escape" });

    expect(actions(sent)).toEqual([]);
    // The same window does run the action on a bare Enter.
    await enter();
    expect(actions(sent)).toEqual([RESTART_API]);
  });

  it("is left to a sheet while one is open", async () => {
    const sent = rust(answered(tiled, SEEN_API), {
      ...RESTARTED,
      release_preview: () => new Promise(() => undefined),
    });
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "api");
    const sheet = document.createElement("div");
    sheet.setAttribute("role", "dialog");
    document.body.append(sheet);

    await enter();
    expect(actions(sent)).toEqual([]);

    sheet.remove();
    await enter();
    expect(actions(sent)).toEqual([RESTART_API]);
  });

  it("copies the prompt of the Doctor screen and says so", async () => {
    const written = clipboard();
    rust(answered());
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await within(sidebar()).findByRole("button", { name: /^Doctor/ }));
    await within(bar()).findByRole("button", { name: "Copy the prompt" });

    await enter();

    expect(written).toEqual([machine.prompt]);
    expect(toast()).toHaveTextContent("Copied the prompt");
  });

  it("names nothing on the Doctor screen when there is no prompt to copy", async () => {
    rust(answered(), { doctor: () => ({ ...machine, prompt: null }) });
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await within(sidebar()).findByRole("button", { name: /^Doctor/ }));
    await screen.findByRole("region", { name: "Doctor" });

    expect(primary()).not.toBeInTheDocument();
  });

  it("looks again once on the Orphans screen, which handles the key itself", async () => {
    const sent = rust(answered());
    const scans = (): number => sent.filter(({ command }) => command === "list_orphans").length;
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await within(sidebar()).findByRole("button", { name: /^Orphans/ }));
    await screen.findByRole("button", { name: /^Delete .+…$/ });
    expect(primary()).toHaveAccessibleName("Look Again");
    // The scan of the launch, then the one of the screen.
    expect(scans()).toBe(2);

    await enter();
    expect(scans()).toBe(3);

    await act(async () => {
      fireEvent.click(primary() as HTMLElement);
      await Promise.resolve();
    });
    expect(scans()).toBe(4);
  });

  it("keeps the hint on the Orphans screen where Enter looks again", async () => {
    rust(answered());
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await within(sidebar()).findByRole("button", { name: /^Orphans/ }));
    const remove = await screen.findByRole("button", { name: /^Delete .+…$/ });
    const focus = (element: HTMLElement): void => {
      act(() => element.focus());
    };

    focus(screen.getByRole("button", { name: "Check all" }));
    expect(primary()).not.toBeInTheDocument();

    focus(remove);
    expect(primary()).toHaveAccessibleName("Look Again");
  });

  const silent: Update = {
    at_ms: AT + 2_000,
    failure: { kind: "connection", message: "lost the connection to the daemon on /p/state/procly.sock" },
    needs_you: [],
    seen: [],
  };

  it("holds the action while the Daemon does not answer, and says so", async () => {
    const sent = rust(answered(tiled, SEEN_API), RESTARTED);
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "api");

    await tick(silent);
    await enter();

    expect(within(bar()).getByText("Actions wait for the Daemon")).toBeVisible();
    expect(primary()).not.toBeInTheDocument();
    expect(within(bar()).queryByRole("button", { name: "Restart" })).not.toBeInTheDocument();
    expect(actions(sent)).toEqual([]);

    await tick({ ...answered(tiled, SEEN_API), at_ms: AT + 4_000 });
    expect(within(bar()).queryByText("Actions wait for the Daemon")).not.toBeInTheDocument();
    await enter();
    expect(actions(sent)).toEqual([RESTART_API]);
  });

  it("holds the Enter of the Orphans screen while the Daemon does not answer", async () => {
    const sent = rust(answered());
    const scans = (): number => sent.filter(({ command }) => command === "list_orphans").length;
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await within(sidebar()).findByRole("button", { name: /^Orphans/ }));
    await screen.findByRole("button", { name: /^Delete .+…$/ });

    await tick(silent);
    const before = scans();
    await enter();

    expect(scans()).toBe(before);
  });

  it("starts a Daemon that stopped running, and restarts nothing that was picked before", async () => {
    const sent = rust(answered(tiled, SEEN_API), {
      ...RESTARTED,
      start_daemon: () => new Promise(() => undefined),
    });
    render(<App store={createDaemonStore()} />);
    await pick("web-login", "api");
    expect(primary()).toHaveAccessibleName("Restart");

    await tick({
      at_ms: AT + 2000,
      failure: { kind: "unreachable", message: "the daemon did not answer on /p/state/procly.sock" },
      needs_you: [],
      seen: [],
    });
    await screen.findByRole("heading", { name: "The Daemon is not running" });
    await enter();
    await enter();

    expect(screen.queryByRole("contentinfo")).not.toBeInTheDocument();
    expect(actions(sent)).toEqual([]);
    expect(sent.filter(({ command }) => command === "start_daemon")).toHaveLength(1);
  });

  it("does nothing while nothing is selected", async () => {
    const sent = rust(answered(), RESTARTED);
    render(<App store={createDaemonStore()} />);
    await screen.findByRole("region", { name: "Overview" });

    const notPrevented = await enter();

    expect(notPrevented).toBe(true);
    expect(actions(sent)).toEqual([]);
  });
});

describe("the Daemon status of the bottom bar", () => {
  it("names the version the Daemon runs and when the last Status was read, which the sidebar no longer says", async () => {
    rust(answered());

    render(<App store={createDaemonStore()} />);

    expect(await within(bar()).findByText("Daemon 0.5.0")).toBeVisible();
    expect(within(bar()).getByText("Status read at 19:35:00")).toBeVisible();
    expect(sidebar()).not.toHaveTextContent(/Daemon|Status read|updated at/);
    expect(screen.getAllByText(/^Daemon \d/)).toHaveLength(1);
  });

  it.each<[string, object, string]>([
    ["is another release than this app", drift, "Daemon 0.4.0"],
    ["is not named by the message of the daemon check", reworded, "Daemon 0.5.0"],
  ])("takes the version from the field of the run when it %s", async (_case, run, words) => {
    rust(answered(), { doctor: () => run });

    render(<App store={createDaemonStore()} />);

    expect(await within(bar()).findByText(words)).toBeVisible();
  });

  it("leaves the version out while doctor has named none", async () => {
    rust(answered(), { doctor: () => new Promise(() => undefined) });

    render(<App store={createDaemonStore()} />);

    expect(await within(bar()).findByText("Daemon")).toBeVisible();
    expect(within(bar()).getByText("Status read at 19:35:00")).toBeVisible();
  });

  it("says the Daemon answers with a quiet glyph", async () => {
    rust(answered());

    render(<App store={createDaemonStore()} />);

    await within(bar()).findByText("Daemon 0.5.0");
    expect(bar().querySelector('[data-glyph="healthy"]')).not.toBeNull();
  });

  it("drops the glyph on a failed tick, as on one a stopping Daemon leaves unanswered, until the next Status", async () => {
    rust(answered());
    render(<App store={createDaemonStore()} />);
    await within(bar()).findByText("Daemon 0.5.0");
    const glyph = (): Element | null => bar().querySelector('[data-glyph="healthy"]');

    await tick({
      at_ms: AT + 2_000,
      failure: { kind: "no_response", message: "the daemon closed the connection without answering" },
      needs_you: [],
      seen: [],
    });

    // The version and the time of the last Status stay, so their words alone do not say that the Daemon answers.
    expect(glyph()).toBeNull();
    expect(within(bar()).getByText("Daemon 0.5.0")).toBeVisible();
    expect(within(bar()).getByText("Status read at 19:35:00")).toBeVisible();

    await tick({ ...answered(), at_ms: AT + 4_000 });

    expect(glyph()).not.toBeNull();
    expect(within(bar()).getByText("Status read at 19:35:04")).toBeVisible();
  });

  it("follows the poller: a later Status moves the time it was read", async () => {
    rust(answered());
    render(<App store={createDaemonStore()} />);
    await within(bar()).findByText("Status read at 19:35:00");

    await tick({ ...answered(), at_ms: AT + 2_000 });

    expect(within(bar()).getByText("Status read at 19:35:02")).toBeVisible();
  });

  it("names no Daemon before the first answer", () => {
    rust(null);

    render(<App store={createDaemonStore()} />);

    expect(bar()).not.toHaveTextContent(/Daemon|Status read/);
  });
});

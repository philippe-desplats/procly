import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { createDaemonStore, type Update } from "./daemon";
import checkStates from "./fixtures/doctor-worktree-states.json";
import recorded from "./fixtures/status-tiles.json";
import { PortPill } from "./PortPill";
import type { Response } from "./protocol/Response";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { tileParts } from "./test-rows";

const AT = Date.UTC(2026, 10, 5, 19, 35, 0);
const PATH = "/p/work/acme/web-fix";

/**
 * A Worktree holding every kind of line the screen draws: Services (one of them a Group row, which the protocol does
 * not tell from the others, and one that ended), an Isolated Compose service, 2 Foreign processes and 2 Jobs. A
 * Service a Group covers has no row of its own, since only the Group is spawned.
 */
const scene: Response = {
  response: "status",
  repositories: [
    {
      git_common_dir: "/p/work/acme/web/.git",
      worktrees: [
        {
          path: PATH,
          slug: "web_fix",
          main: false,
          branch: "web-fix",
          listed: true,
          services: [
            {
              service: "web",
              port: 18731,
              reattached: false,
              started_at: AT - 60_000,
              restartable: true,
              state: "healthy",
            },
            {
              service: "api",
              port: 18732,
              reattached: true,
              started_at: AT - 90_000,
              restartable: false,
              state: "healthy",
            },
            {
              service: "old",
              port: null,
              reattached: false,
              started_at: AT - 120_000,
              restartable: true,
              state: "ended",
              end: { kind: "exited", code: 3 },
            },
            {
              service: "dev",
              port: 18733,
              reattached: false,
              started_at: AT - 30_000,
              restartable: true,
              state: "healthy",
            },
          ],
          jobs: [
            { id: "ea79fa81", command: "sleep 61", cwd: PATH, state: "running" },
            {
              id: "a4e2ea77",
              command: "sh -c 'exit 3'",
              cwd: PATH,
              state: "ended",
              end: { kind: "exited", code: 3 },
            },
          ],
          foreign: [
            { kind: "process", pid: 4812, command: "node server.js", ports: [3000] },
            { kind: "container", name: "legacy-db", project: "legacy", service: "db", ports: [5432] },
          ],
          containers: [{ service: "cache", project: "web_fix", compose: "redis", port: 18740 }],
        },
      ],
    },
  ],
  jobs_outside_repositories: [
    { id: "c0ffee01", command: "make watch", cwd: "/p/tmp/scratch", state: "running" },
  ],
};

interface Call {
  command: string;
  args: unknown;
}

/** Plays the Rust side: `answers` says what each action returns, every command the window sends is kept. */
function app(answers: Record<string, () => unknown> = {}, response: Response = scene): Call[] {
  const calls: Call[] = [];
  const update: Update = { at_ms: AT, response, needs_you: [], seen: [] };
  mockIPC(
    (command, args) => {
      calls.push({ command, args });
      if (command === "last_update") {
        return update;
      }
      if (command === "refresh" || command === "stop_follow") {
        return undefined;
      }
      // The drawer follows what is picked: it waits for output that never comes, and reads a Compose service once.
      if (command === "follow_logs") {
        return new Promise<void>(() => undefined);
      }
      if (command === "service_logs") {
        return { response: "logs", output: "" };
      }
      const answer = answers[command];
      return answer === undefined ? Promise.reject(new Error(`unexpected command ${command}`)) : answer();
    },
    { shouldMockEvents: true },
  );
  return calls;
}

async function openWorktree(): Promise<HTMLElement> {
  render(<App store={createDaemonStore()} />);
  fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
  const center = screen.getByRole("main");
  await within(center).findByRole("heading", { name: "Services" });
  fireEvent.click(screen.getByRole("button", { name: "Show Output" }));
  return center;
}

function drawer(): HTMLElement {
  return screen.getByRole("region", { name: "Output" });
}

/** Picks the row of `center` that starts with `name`, which puts it in the drawer with its actions. */
function pick(center: HTMLElement, name: string): HTMLElement {
  fireEvent.click(within(center).getByRole("button", { name: new RegExp(`^${name}`) }));
  return drawer();
}

function written(): string[] {
  const texts: string[] = [];
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: (text: string) => {
        texts.push(text);
        return Promise.resolve();
      },
    },
  });
  return texts;
}

/** What `tileParts` reads of a tile. */
function tile(glyph: string, name: string, kind: string, meta: string, fact: string, ports: string[]) {
  return { glyph, name, kind, meta, fact, ports };
}

const down = (): unknown => ({ response: "down", stopped: ["web"], released: [] });
const up = (): unknown => ({
  response: "up",
  service: "web",
  outcome: "started",
  port: 18731,
  url: null,
  ports: {},
  via: null,
  needs: [],
  urls: {},
  warnings: [],
});

describe("the Worktree screen", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
    vi.restoreAllMocks();
  });

  it("lists what runs in the Worktree: Services, Isolated Compose services, Foreign processes and Jobs", async () => {
    app();

    const center = await openWorktree();

    expect(within(center).getByRole("heading", { name: "Foreign processes" })).toBeInTheDocument();
    expect(within(center).getByText("node server.js")).toBeInTheDocument();
    expect(within(center).getByText("legacy-db")).toBeInTheDocument();
    // An Isolated Compose service is listed with the Services, and says it is Isolated beside its name.
    expect(within(center).queryByRole("heading", { name: "Isolated Compose services" })).toBeNull();
    const cache = within(center).getByText("cache").closest("li");
    expect(cache).toHaveTextContent("Compose · Isolated · running");
    expect(cache?.closest("section")).toBe(within(center).getByText("web").closest("section"));
    expect(within(center).getByRole("heading", { name: "Jobs" })).toBeInTheDocument();
    expect(within(center).getByText("sleep 61")).toBeInTheDocument();
    for (const service of ["web", "api", "old", "dev"]) {
      expect(within(center).getByText(service)).toBeInTheDocument();
    }
  });

  it("draws a tile for every item: Foreign processes first, then Services and Compose services, then Jobs", async () => {
    app();

    const center = await openWorktree();

    const tiles = within(center).getAllByRole("listitem");
    expect(tiles.map(tileParts)).toEqual([
      tile("foreign", "node server.js", "Foreign process", "", "pid 4812", ["3000"]),
      tile("foreign", "legacy-db", "Foreign process", "", "legacy / db", ["5432"]),
      tile("healthy", "web", "Process · healthy", "up 1 min", "started 19:34", ["18731"]),
      tile("healthy", "api", "Process · healthy", "up 1 min", "started 19:33", ["18732"]),
      tile("ended", "old", "Process · exited 3", "started 19:33", "", []),
      tile("healthy", "dev", "Process · healthy", "up 30 s", "started 19:34", ["18733"]),
      tile("healthy", "cache", "Compose · Isolated · running", "", "Lease 18740", ["18740"]),
      tile("job", "sleep 61", "Job · running", "", "ea79fa81", []),
      tile("ended", "sh -c 'exit 3'", "Job · exited 3", "", "a4e2ea77", []),
    ]);
  });

  it("heads each section with what it holds, and leaves the Checks after them", async () => {
    app();

    const center = await openWorktree();

    const headed = (name: string): HTMLElement =>
      within(center).getByRole("heading", { name }).closest("section") as HTMLElement;
    expect(
      within(center)
        .getAllByRole("heading", { level: 3 })
        .map((heading) => heading.textContent),
    ).toEqual(["Foreign processes", "Services", "Jobs", "Checks"]);
    expect(headed("Foreign processes")).toHaveTextContent("2Procly never stops a process it did not start");
    expect(headed("Services")).toHaveTextContent("5, Compose services included");
    expect(headed("Jobs")).toHaveTextContent("Jobs2");
    expect(within(headed("Services")).getAllByRole("listitem")).toHaveLength(5);
    expect(within(headed("Jobs")).getAllByRole("listitem")).toHaveLength(2);
    expect(within(headed("Foreign processes")).getAllByRole("listitem")).toHaveLength(2);
  });

  it("moves across the tiles with the arrow keys, picking each", async () => {
    app();
    const center = await openWorktree();
    const tiles = within(center)
      .getAllByRole("listitem")
      .map((item) => item.querySelector("button") as HTMLButtonElement);
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
      return new DOMRect(tiles.indexOf(this as HTMLButtonElement) * 200, 0, 190, 60);
    });
    const web = within(center).getByRole("button", { name: /^web/ });
    web.focus();
    fireEvent.click(web);

    fireEvent.keyDown(web, { key: "ArrowRight" });

    const api = within(center).getByRole("button", { name: /^api/ });
    expect(document.activeElement).toBe(api);
    expect(api).toHaveAttribute("aria-pressed", "true");
  });

  it("draws a port as the same pill on a Worktree tile as anywhere else, and never as the text :port", async () => {
    app();
    const center = await openWorktree();

    const pill = within(center)
      .getAllByRole("listitem")
      .flatMap((row) => Array.from(row.querySelectorAll(".port")))
      .find((port) => port.textContent === "18731");
    // The one shared component draws it, so the tile holds exactly the markup the component draws.
    const { container } = render(<PortPill port={18731} />);
    expect(pill?.outerHTML).toBe(container.innerHTML);
    expect(within(center).queryByText(/^:\d+$/)).not.toBeInTheDocument();
  });

  it("picks a Foreign process for the drawer, which gives the kill command to copy and no Stop", async () => {
    app();
    const texts = written();

    const center = await openWorktree();
    const row = within(center).getByText("node server.js").closest("button");
    expect(row).not.toBeNull();
    expect(row).toHaveAttribute("aria-pressed", "false");
    fireEvent.click(row as HTMLElement);

    expect(row).toHaveAttribute("aria-pressed", "true");
    const panel = within(drawer());
    expect(panel.getByRole("heading", { name: "node server.js" })).toBeInTheDocument();
    expect(panel.getByText("Foreign process in web-fix")).toBeInTheDocument();
    expect(panel.getByText("started outside Procly")).toBeInTheDocument();
    expect(panel.getByText(/Procly never stops a process it did not start/)).toBeInTheDocument();
    expect(panel.getByText("3000")).toHaveClass("port");
    expect(panel.getByText("Process").nextElementSibling).toHaveTextContent("node server.js, pid 4812");
    expect(panel.getByText("Stop it yourself")).toBeInTheDocument();
    expect(panel.queryByRole("button", { name: /^Stop/ })).not.toBeInTheDocument();
    expect(panel.queryByRole("button", { name: /^Restart/ })).not.toBeInTheDocument();

    const box = panel.getByText("kill 4812").closest(".copybox");
    expect(box).not.toBeNull();
    fireEvent.click(within(box as HTMLElement).getByRole("button", { name: /^Copy/ }));
    expect(texts).toEqual(["kill 4812"]);
  });

  it("explains a Foreign process with the sentence, then its facts, then the copy box", async () => {
    app();

    const center = await openWorktree();
    fireEvent.click(within(center).getByText("node server.js").closest("button") as HTMLElement);

    const panel = within(drawer());
    const port = panel.getByText("Port");
    const process = panel.getByText("Process");
    const sentence = panel.getByText(/Procly never stops a process it did not start/);
    const label = panel.getByText("Stop it yourself");
    /** Whether `first` comes before `second` in the document. */
    const before = (first: HTMLElement, second: HTMLElement): boolean =>
      (first.compareDocumentPosition(second) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;
    expect(before(port, process)).toBe(true);
    expect(before(sentence, port)).toBe(true);
    expect(before(process, label)).toBe(true);
    // The mockup has no Next line, and none of the facts of the Worktree.
    expect(panel.queryByText("Next")).not.toBeInTheDocument();
    for (const fact of ["Worktree", "Branch", "Folder", "Slug"]) {
      expect(panel.queryByText(fact)).not.toBeInTheDocument();
    }
    for (const name of ["Open in Editor", "Open in Terminal", "Reveal in Finder"]) {
      expect(panel.queryByRole("button", { name })).not.toBeInTheDocument();
    }
  });

  it("words a Foreign process as the mockup does: often an agent the Guard did not steer", async () => {
    app();

    const center = await openWorktree();
    fireEvent.click(within(center).getByText("node server.js").closest("button") as HTMLElement);

    expect(
      within(drawer()).getByText(
        "Started outside Procly in this Worktree, often an agent the Guard did not steer. Procly never stops a process it did not start.",
      ),
    ).toBeInTheDocument();
  });

  it("titles a Foreign process with its command line and where it is, apart from its facts", async () => {
    app();

    const center = await openWorktree();
    fireEvent.click(within(center).getByText("node server.js").closest("button") as HTMLElement);

    const panel = within(drawer());
    const block = panel.getByRole("heading", { name: "node server.js" }).closest("header");
    expect(block).not.toBeNull();
    expect(within(block as HTMLElement).getByText("Foreign process in web-fix")).toBeInTheDocument();
    expect(within(block as HTMLElement).queryByText("Process")).not.toBeInTheDocument();
  });

  it("keeps the Process value of a Foreign process in one element that never wraps, and gives it whole as a tooltip", async () => {
    app();

    const center = await openWorktree();
    fireEvent.click(within(center).getByText("node server.js").closest("button") as HTMLElement);

    const value = within(drawer()).getByText("Process").nextElementSibling;
    expect(value).toHaveTextContent("node server.js, pid 4812");
    expect(value).toHaveClass("facts-line");
    expect(value).toHaveAttribute("title", "node server.js, pid 4812");
  });

  it("draws no Lease in the drawer of a Foreign process, the protocol returns none", async () => {
    app();

    const center = await openWorktree();
    fireEvent.click(within(center).getByText("node server.js").closest("button") as HTMLElement);

    expect(within(drawer()).queryByText(/\blease/i)).not.toBeInTheDocument();
  });

  it("picks a Foreign container too, which has no pid and so no kill command", async () => {
    const calls = app();

    const center = await openWorktree();
    fireEvent.click(within(center).getByText("legacy-db").closest("button") as HTMLElement);

    const panel = within(drawer());
    expect(panel.getByRole("heading", { name: "legacy-db" })).toBeInTheDocument();
    expect(panel.getByText("started outside Procly")).toBeInTheDocument();
    expect(panel.getByText("Foreign container in web-fix")).toBeInTheDocument();
    expect(panel.getByText("5432")).toHaveClass("port");
    expect(panel.getByText("Compose").nextElementSibling).toHaveTextContent("project legacy, service db");
    expect(panel.queryByText(/kill/)).not.toBeInTheDocument();
    expect(panel.queryByRole("button", { name: /^Stop/ })).not.toBeInTheDocument();
    // Nothing is followed: a Foreign process has no output of Procly's.
    expect(calls.map((call) => call.command)).not.toContain("follow_logs");
    expect(calls.map((call) => call.command)).not.toContain("service_logs");
  });

  it("draws no Logical resource, and a Lease only as the fact of the tile that holds its port", async () => {
    app();

    const center = await openWorktree();

    // The word, not the Release button of the screen. `web`, healthy, says when it started rather than its Lease.
    expect(
      within(center)
        .getAllByText(/\blease\b/i)
        .map((found) => found.textContent),
    ).toEqual(["Lease 18740"]);
    expect(within(center).queryByText(/logical/i)).not.toBeInTheDocument();
  });

  it("offers no section for what the Worktree does not have", async () => {
    const bare: Response = {
      ...(scene as Extract<Response, { response: "status" }>),
      repositories: [
        {
          git_common_dir: "/p/work/acme/web/.git",
          worktrees: [
            {
              path: PATH,
              slug: "web_fix",
              main: false,
              branch: "web-fix",
              listed: true,
              services: [
                {
                  service: "web",
                  port: 18731,
                  reattached: false,
                  started_at: AT,
                  restartable: true,
                  state: "healthy",
                },
              ],
              jobs: [],
            },
          ],
        },
      ],
    };
    app({}, bare);

    const center = await openWorktree();

    expect(within(center).queryByRole("heading", { name: "Foreign processes" })).not.toBeInTheDocument();
    expect(
      within(center).queryByRole("heading", { name: "Isolated Compose services" }),
    ).not.toBeInTheDocument();
    expect(within(center).queryByRole("heading", { name: "Jobs" })).not.toBeInTheDocument();
  });

  it("stops a running Service with the Worktree as directory, with no confirmation sheet", async () => {
    const calls = app({ stop_service: down });

    const center = await openWorktree();
    fireEvent.click(within(pick(center, "web")).getByRole("button", { name: "Stop web" }));

    await waitFor(() => {
      expect(calls.filter((call) => call.command === "stop_service")).toEqual([
        { command: "stop_service", args: { service: "web", cwd: PATH } },
      ]);
    });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    // The next tick of the poller shows the effect, and Refresh asks for it at once.
    await waitFor(() => {
      expect(calls.map((call) => call.command)).toContain("refresh");
    });
  });

  it("stops an Isolated Compose service like a Service", async () => {
    const calls = app({ stop_service: down });

    const center = await openWorktree();
    fireEvent.click(within(pick(center, "cache")).getByRole("button", { name: "Stop cache" }));

    await waitFor(() => {
      expect(calls).toContainEqual({ command: "stop_service", args: { service: "cache", cwd: PATH } });
    });
  });

  it("never draws a Stop in red, and has no Stop All and no Stop of a Job", async () => {
    app();

    const center = await openWorktree();

    // The center only picks, the drawer holds the actions of what is picked.
    expect(within(center).queryByRole("button", { name: /^Stop / })).not.toBeInTheDocument();
    const stop = within(pick(center, "web")).getByRole("button", { name: "Stop web" });
    expect(stop.className).not.toMatch(/danger|destructive|fail|red/);
    expect(screen.queryByRole("button", { name: /stop all/i })).not.toBeInTheDocument();
    const stopsOf = (row: string): (string | null)[] =>
      within(pick(center, row))
        .queryAllByRole("button", { name: /^Stop / })
        .map((button) => button.getAttribute("aria-label"));
    expect(stopsOf("api")).toEqual(["Stop api"]);
    expect(stopsOf("dev")).toEqual(["Stop dev"]);
    expect(stopsOf("cache")).toEqual(["Stop cache"]);
    // `old` ended, so it has nothing to stop, and a Job has no Stop at all.
    expect(stopsOf("old")).toEqual([]);
    fireEvent.click(within(center).getByRole("button", { name: /sleep 61/ }));
    expect(within(drawer()).queryByRole("button", { name: /^Stop / })).not.toBeInTheDocument();
  });

  it("restarts a Service whose environment the Daemon holds", async () => {
    const calls = app({ restart_service: up });

    const center = await openWorktree();
    fireEvent.click(within(pick(center, "web")).getByRole("button", { name: "Restart web" }));

    await waitFor(() => {
      expect(calls).toContainEqual({ command: "restart_service", args: { service: "web", cwd: PATH } });
    });
    await waitFor(() => {
      expect(calls.map((call) => call.command)).toContain("refresh");
    });
  });

  it("restarts a Service that ended, since the Daemon keeps its environment", async () => {
    app();

    const center = await openWorktree();
    const panel = within(pick(center, "old"));

    expect(panel.getByRole("button", { name: "Restart old" })).toBeEnabled();
    expect(panel.queryByRole("button", { name: "Stop old" })).not.toBeInTheDocument();
  });

  it("offers the command to copy, and no Restart, for a Service the Daemon holds no environment for", async () => {
    const calls = app();

    const center = await openWorktree();
    const panel = within(pick(center, "api"));

    expect(panel.queryByRole("button", { name: "Restart api" })).not.toBeInTheDocument();
    expect(panel.getByText(`(cd ${PATH} && procly restart api)`)).toBeInTheDocument();
    expect(calls.map((call) => call.command)).not.toContain("restart_service");
  });

  it("draws a declared Service that never ran muted, with no Stop and as no failure, and offers its up command", async () => {
    const [repository] = scene.response === "status" ? scene.repositories : [];
    const [worktree] = repository?.worktrees ?? [];
    if (scene.response !== "status" || repository === undefined || worktree === undefined) {
      throw new Error("the scene is a status of 1 Worktree");
    }
    const stopped = {
      service: "worker",
      port: null,
      reattached: false,
      started_at: 0,
      restartable: false,
      state: "stopped",
    } as const;
    const calls = app(
      {},
      {
        ...scene,
        repositories: [
          { ...repository, worktrees: [{ ...worktree, services: [...worktree.services, stopped] }] },
        ],
      },
    );

    const center = await openWorktree();
    const item = within(center)
      .getAllByRole("listitem")
      .find((each) => tileParts(each).name === "worker");
    expect(item && tileParts(item)).toEqual(
      tile("ended", "worker", "Process · stopped", "never started", "", []),
    );
    expect(item?.querySelector(".word")).toHaveClass("tone-ended");
    expect(item?.querySelector(".tone-fail")).toBeNull();

    const panel = within(pick(center, "worker"));
    expect(panel.getByText("Declared, never started.")).toBeInTheDocument();
    expect(panel.queryByRole("button", { name: "Stop worker" })).not.toBeInTheDocument();
    expect(panel.queryByRole("button", { name: "Restart worker" })).not.toBeInTheDocument();
    expect(panel.getByText(`(cd ${PATH} && procly up worker)`)).toBeInTheDocument();
    expect(panel.queryByText("Started")).not.toBeInTheDocument();
    expect(calls.map((call) => call.command)).not.toContain("stop_service");
  });

  it("offers the command to copy for an Isolated Compose service, whose environment the status does not tell", async () => {
    app();

    const center = await openWorktree();
    const panel = within(pick(center, "cache"));

    expect(panel.queryByRole("button", { name: "Restart cache" })).not.toBeInTheDocument();
    expect(panel.getByText(`(cd ${PATH} && procly restart cache)`)).toBeInTheDocument();
  });

  it("puts Stop and Restart on the row of a Group, the only row a Group's Services have", async () => {
    app();

    const center = await openWorktree();
    const panel = within(pick(center, "dev"));

    // The Group runs one process for the Services it covers, and `down` refuses a covered Service with 125, so the
    // status holds a row for the Group and none for what it covers.
    expect(panel.getByRole("button", { name: "Stop dev" })).toBeEnabled();
    expect(panel.getByRole("button", { name: "Restart dev" })).toBeEnabled();
    expect(within(center).queryByText("frontend")).not.toBeInTheDocument();
  });

  it("copies exactly the text a copy box shows", async () => {
    app();
    const texts = written();

    const center = await openWorktree();
    const box = within(pick(center, "api"))
      .getByText(`(cd ${PATH} && procly restart api)`)
      .closest(".copybox");
    expect(box).not.toBeNull();
    fireEvent.click(within(box as HTMLElement).getByRole("button", { name: /^Copy/ }));

    expect(texts).toEqual([`(cd ${PATH} && procly restart api)`]);
  });

  it("quotes a path the shell would split, in what it shows and in what it copies", async () => {
    const spaced: Response = JSON.parse(
      JSON.stringify(scene).replaceAll(PATH, "/p/work/acme/web fix"),
    ) as Response;
    app({}, spaced);
    const texts = written();

    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web fix/ }));
    const center = screen.getByRole("main");
    await within(center).findByRole("heading", { name: "Services" });
    fireEvent.click(screen.getByRole("button", { name: "Show Output" }));
    const shown = `(cd '/p/work/acme/web fix' && procly restart api)`;
    const box = (await within(pick(center, "api")).findByText(shown)).closest(".copybox");
    fireEvent.click(within(box as HTMLElement).getByRole("button", { name: /^Copy/ }));

    expect(texts).toEqual([shown]);
  });

  it("shows why a Restart failed, next to the Service, and sends no Up", async () => {
    const calls = app({
      restart_service: () => ({ response: "error", message: "web has no environment to restart with" }),
    });

    const center = await openWorktree();
    const panel = within(pick(center, "web"));
    fireEvent.click(panel.getByRole("button", { name: "Restart web" }));

    expect(await panel.findByRole("alert")).toHaveTextContent("web has no environment to restart with");
    expect(calls.map((call) => call.command)).not.toContain("up");
  });

  it("shows a Service that did not become healthy after a Restart", async () => {
    app({
      restart_service: () => ({
        response: "unhealthy",
        service: "web",
        outcome: "started",
        end: { kind: "exited", code: 1 },
        output: "boom",
        needed_by: null,
      }),
    });

    const center = await openWorktree();
    const panel = within(pick(center, "web"));
    fireEvent.click(panel.getByRole("button", { name: "Restart web" }));

    expect(await panel.findByRole("alert")).toHaveTextContent("web did not become healthy: exited 1");
  });

  it("shows a command that could not reach the Daemon", async () => {
    app({ stop_service: () => Promise.reject({ kind: "unreachable", message: "no Daemon answered" }) });

    const center = await openWorktree();
    const panel = within(pick(center, "web"));
    fireEvent.click(panel.getByRole("button", { name: "Stop web" }));

    expect(await panel.findByRole("alert")).toHaveTextContent("no Daemon answered");
  });
});

describe("an empty Worktree", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  async function openEmpty(overrides: Partial<WorktreeStatus> = {}): Promise<HTMLElement> {
    app({}, emptied(overrides));
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    const center = screen.getByRole("main");
    await within(center).findByRole("heading", { level: 2, name: "web-fix" });
    return center;
  }

  it("says nothing runs in it, and how its Services and Jobs get there", async () => {
    const center = await openEmpty();

    const title = within(center).getByRole("heading", { name: "Nothing runs in this Worktree." });
    expect(title.parentElement).toHaveTextContent(
      "Its Services and Jobs appear here once an agent or you start them with procly up.",
    );
    expect(within(center).queryByRole("heading", { name: /Services|Jobs|Foreign/ })).not.toBeInTheDocument();
  });

  it("says nothing of a branch for a Removed one, which the Daemon sends none for", async () => {
    const center = await openEmpty({ listed: false, branch: null });

    const title = within(center).getByRole("heading", { level: 2, name: "web-fix" });
    const header = within(title.closest("header") as HTMLElement);
    expect(header.queryByText("Branch", { selector: "dt" })).not.toBeInTheDocument();
    expect(header.getByText("slug", { selector: "dt" })).toBeInTheDocument();
  });

  it("says where what a Removed one left behind waits", async () => {
    const center = await openEmpty({ listed: false });

    const title = within(center).getByRole("heading", { name: "Nothing runs in this Worktree." });
    expect(title.parentElement).toHaveTextContent(
      "Git no longer lists it. What it left behind, Leases, databases and volumes, waits in Orphans.",
    );
    expect(title.parentElement).not.toHaveTextContent("procly up");
  });

  it.each([
    ["a Foreign process", { foreign: [{ kind: "process", pid: 1, command: "node x", ports: [] }] }],
    [
      "an Isolated Compose service",
      { containers: [{ service: "c", project: "p", compose: "r", port: null }] },
    ],
  ] satisfies [string, Partial<WorktreeStatus>][])("is not one that holds %s", async (_name, overrides) => {
    const center = await openEmpty(overrides);

    expect(within(center).queryByText("Nothing runs in this Worktree.")).not.toBeInTheDocument();
  });
});

describe("the Checks of a Worktree", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  async function openChecks(
    response: Response = scene,
    doctor: () => unknown = () => checkStates,
  ): Promise<[HTMLElement, Call[]]> {
    const calls = app({ doctor }, response);
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    return [await screen.findByRole("region", { name: "Doctor checks" }), calls];
  }

  /** The runs of doctor from the directory of the Worktree. */
  const runs = (calls: Call[]): Call[] =>
    calls.filter((call) => call.command === "doctor" && (call.args as { cwd: string | null }).cwd === PATH);

  it("lists the failed checks first, then the warnings, then what passed, each problem with its fix", async () => {
    const [checks] = await openChecks();
    await within(checks).findByText("worktrunk_hooks");

    const rows = within(checks).getAllByRole("listitem");
    expect(rows.map((row) => row.dataset.check)).toEqual([
      "worktrunk_hooks",
      "guard",
      "configuration",
      "portless",
    ]);
    expect(rows.map((row) => row.querySelector(".copybox code")?.textContent)).toEqual([
      `(cd ${PATH} && procly worktree hooks)`,
      `(cd ${PATH} && procly agent install)`,
      undefined,
      undefined,
    ]);
  });

  it("is headed Checks, with how many failed and warn, what it checks and when it ran", async () => {
    const [checks] = await openChecks();
    await within(checks).findByText("worktrunk_hooks");

    expect(within(checks).getByRole("heading", { name: "Checks" })).toBeInTheDocument();
    expect(within(checks).getByText("1 failed, 1 warning")).toBeInTheDocument();
    expect(checks).toHaveTextContent(/configuration, Guard and Worktrunk hooks, at \d\d:\d\d/);
  });

  it.each([
    ["warning", "1 warning"],
    ["failed", "1 failed"],
  ])("counts no zero beside the only %s check", async (status, spoken) => {
    const [checks] = await openChecks(scene, () => ({
      ...checkStates,
      checks: checkStates.checks.filter((check) => check.status === status),
    }));

    expect(await within(checks).findByText(spoken)).toBeInTheDocument();
    expect(within(checks).queryByText("0")).not.toBeInTheDocument();
  });

  it("counts no problem when every check passed or was skipped", async () => {
    const [checks] = await openChecks(scene, () => ({
      ...checkStates,
      checks: checkStates.checks.filter((check) => check.status === "passed"),
    }));
    await within(checks).findByText("configuration");

    expect(checks).not.toHaveTextContent(/failed|warning/);
  });

  it("runs doctor from the Worktree again on Check Again", async () => {
    const [checks, calls] = await openChecks();
    await within(checks).findByText("worktrunk_hooks");
    expect(runs(calls)).toHaveLength(1);

    fireEvent.click(within(checks).getByRole("button", { name: "Check Again" }));

    await waitFor(() => {
      expect(runs(calls)).toHaveLength(2);
    });
  });

  it("says quietly why a Removed Worktree has no check, and offers no Check Again", async () => {
    const message = `${PATH} is not a directory, doctor has nothing to check there`;
    const [checks] = await openChecks(emptied({ listed: false }), () =>
      Promise.reject({ kind: "doctor", message }),
    );

    expect(await within(checks).findByText(message)).toBeInTheDocument();
    expect(within(checks).queryByRole("alert")).not.toBeInTheDocument();
    expect(within(checks).queryByRole("button", { name: "Check Again" })).not.toBeInTheDocument();
  });

  it("says why doctor could not check a listed Worktree as an error", async () => {
    const [checks] = await openChecks(scene, () =>
      Promise.reject({ kind: "doctor", message: "procly crashed" }),
    );

    expect(await within(checks).findByRole("alert")).toHaveTextContent("procly crashed");
    expect(within(checks).getByRole("button", { name: "Check Again" })).toBeInTheDocument();
  });
});

describe("the screens on the recorded answer", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  /** Opens the first sidebar entry named `name` of the recorded answer. */
  async function open(name: RegExp): Promise<HTMLElement> {
    app({ doctor: () => checkStates }, recorded as Response);
    render(<App store={createDaemonStore()} />);
    const [entry] = await screen.findAllByRole("button", { name });
    fireEvent.click(entry as HTMLElement);
    return screen.getByRole("main");
  }

  const named = (center: HTMLElement, section: string): string[] =>
    within(within(center).getByRole("region", { name: section }))
      .getAllByRole("listitem")
      .map((item) => tileParts(item).name);

  it("draws the main Worktree as tiles in their sections, then its Checks", async () => {
    const center = await open(/^web, Main worktree/);
    await within(center).findByRole("heading", { level: 2, name: "web" });

    expect(named(center, "Foreign processes")).toEqual(["node server.js"]);
    expect(named(center, "Services")).toEqual(["api", "worker", "cron", "db"]);
    expect(named(center, "Jobs")).toEqual(["bun test --watch"]);
    expect(within(center).getByRole("region", { name: "Doctor checks" })).toBeInTheDocument();
  });

  it("marks the Worktree git no longer lists as Removed, with what it still holds as tiles", async () => {
    const center = await open(/^web-old/);
    const title = await within(center).findByRole("heading", { level: 2, name: "web-old" });
    const header = within(title.closest("header") as HTMLElement);

    expect(header.getByText("Removed")).toBeInTheDocument();
    expect(header.getByRole("button", { name: "Show Orphans" })).toBeInTheDocument();
    expect(named(center, "Services")).toEqual(["site"]);
  });

  it("draws the Job outside any Repository as a tile under its directory", async () => {
    const center = await open(/^\d+ Jobs?$/);

    const list = await within(center).findByRole("list", { name: "/p/tmp/scratch" });
    expect(within(list).getAllByRole("listitem").map(tileParts)).toEqual([
      tile("job", "make watch", "Job · running", "", "c0ffee01", []),
    ]);
  });
});

describe("the Outside Repositories screen", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  it("lists the Jobs started outside any Repository, apart from the Worktrees", async () => {
    app();
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: /^\d+ Jobs?$/ }));

    const center = screen.getByRole("main");
    expect(await within(center).findByRole("heading", { name: "Outside Repositories" })).toBeInTheDocument();
    expect(within(center).getByText("make watch")).toBeInTheDocument();
    expect(within(center).getByText("/p/tmp/scratch")).toBeInTheDocument();
    expect(within(center).queryByRole("button", { name: /stop/i })).not.toBeInTheDocument();
  });

  it("draws its Jobs as tiles with their id, grouped under the directory each started in", async () => {
    const status = scene as Extract<Response, { response: "status" }>;
    app(
      {},
      {
        ...status,
        jobs_outside_repositories: [
          { id: "c0ffee01", command: "make watch", cwd: "/p/tmp/scratch", state: "running" },
          { id: "d00df00d", command: "npx serve", cwd: "/p/tmp/site", state: "running" },
          {
            id: "beefcafe",
            command: "make docs",
            cwd: "/p/tmp/scratch",
            state: "ended",
            end: { kind: "exited", code: 2 },
          },
        ],
      },
    );
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: /^\d+ Jobs?$/ }));

    const center = screen.getByRole("main");
    await within(center).findByText("make watch");
    const jobs = within(center).getByRole("region", { name: "Jobs" });
    expect(jobs).toHaveTextContent("Jobs3");
    const under = (directory: string): unknown[] =>
      within(within(jobs).getByRole("list", { name: directory }))
        .getAllByRole("listitem")
        .map(tileParts);
    expect(under("/p/tmp/scratch")).toEqual([
      tile("job", "make watch", "Job · running", "", "c0ffee01", []),
      tile("ended", "make docs", "Job · exited 2", "", "beefcafe", []),
    ]);
    expect(under("/p/tmp/site")).toEqual([tile("job", "npx serve", "Job · running", "", "d00df00d", [])]);
    expect(within(jobs).getAllByRole("list")).toHaveLength(2);
  });

  it("moves across its tiles with the arrow keys, from one directory to the next", async () => {
    const status = scene as Extract<Response, { response: "status" }>;
    app(
      {},
      {
        ...status,
        jobs_outside_repositories: [
          { id: "c0ffee01", command: "make watch", cwd: "/p/tmp/scratch", state: "running" },
          { id: "d00df00d", command: "npx serve", cwd: "/p/tmp/site", state: "running" },
        ],
      },
    );
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^\d+ Jobs?$/ }));
    const center = screen.getByRole("main");
    const first = await within(center).findByRole("button", { name: /^make watch/ });
    const second = within(center).getByRole("button", { name: /^npx serve/ });
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
      return new DOMRect(0, this === second ? 100 : 0, 190, 60);
    });
    first.focus();

    fireEvent.keyDown(first, { key: "ArrowDown" });

    expect(document.activeElement).toBe(second);
    expect(second).toHaveAttribute("aria-pressed", "true");
    vi.restoreAllMocks();
  });

  it("says a Job there holds no Lease and nothing releases it", async () => {
    app();
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: /^\d+ Jobs?$/ }));

    expect(
      await within(screen.getByRole("main")).findByText(
        "A Job started outside a Repository holds no Lease. Its folder is not a Worktree, so nothing releases it.",
      ),
    ).toBeInTheDocument();
  });

  it("picks a Job for the drawer, which follows its output from the directory it started in", async () => {
    const calls = app();
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^\d+ Jobs?$/ }));
    const center = screen.getByRole("main");
    await within(center).findByText("make watch");
    expect(within(drawer()).getByText("Select a Job.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Show Output" }));

    const panel = within(pick(center, "make watch"));

    expect(panel.getByRole("heading", { name: "make watch" })).toBeInTheDocument();
    expect(panel.getByText("c0ffee01")).toBeInTheDocument();
    // A Job has no Stop, and a Job outside any Repository has no Worktree to open.
    expect(panel.queryByRole("button", { name: /stop/i })).not.toBeInTheDocument();
    expect(panel.queryByRole("button", { name: "Open in Editor" })).not.toBeInTheDocument();
    await waitFor(() => {
      expect(calls.filter((call) => call.command === "follow_logs").map((call) => call.args)).toEqual([
        expect.objectContaining({ name: "c0ffee01", cwd: "/p/tmp/scratch" }),
      ]);
    });
  });

  it("has the refresh bar of the other screens, the title, the time of the last answer and Refresh on one line", async () => {
    app();
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: /^\d+ Jobs?$/ }));

    const center = screen.getByRole("main");
    const title = await within(center).findByRole("heading", { name: "Outside Repositories", level: 2 });
    const line = title.closest("header");
    expect(line).toContainElement(within(center).getByText("Updated at 19:35:00"));
    expect(line).toContainElement(within(center).getByRole("button", { name: "Refresh" }));
    // Nothing sits above the line.
    expect(center.querySelector("header.toolbar")).toBeNull();
  });

  it("asks for the same refresh as the other screens when Refresh is pressed", async () => {
    const calls = app();
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^\d+ Jobs?$/ }));
    const center = screen.getByRole("main");
    await within(center).findByText("make watch");
    const before = calls.length;

    fireEvent.click(within(center).getByRole("button", { name: "Refresh" }));

    await waitFor(() => {
      expect(calls.slice(before).map((call) => call.command)).toEqual(["refresh", "doctor", "list_orphans"]);
    });
  });
});

/**
 * The scene with its Worktree on a branch that is not the name of its folder, so that a title cannot pass for the
 * branch by chance, and optionally the main Worktree.
 */
function onBranch(branch: string, main = false): Response {
  const status = scene as Extract<Response, { response: "status" }>;
  return {
    ...status,
    repositories: status.repositories.map((repository) => ({
      ...repository,
      worktrees: repository.worktrees.map((worktree) => ({ ...worktree, branch, main })),
    })),
  };
}

/** The scene with its Worktree holding nothing, on the fields given. */
function emptied(overrides: Partial<WorktreeStatus> = {}): Response {
  const status = scene as Extract<Response, { response: "status" }>;
  return {
    ...status,
    jobs_outside_repositories: [],
    repositories: status.repositories.map((repository) => ({
      ...repository,
      worktrees: repository.worktrees.map((worktree) => ({
        ...worktree,
        services: [],
        jobs: [],
        foreign: [],
        containers: [],
        ...overrides,
      })),
    })),
  };
}

describe("the header of the Worktree screen", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  /** Opens the Worktree the scene holds, on the branch given, which the sidebar names after its folder. */
  async function open(branch = "feature/login", main = false): Promise<HTMLElement> {
    app({ open_worktree: () => undefined, reveal_worktree: () => undefined }, onBranch(branch, main));
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    const center = screen.getByRole("main");
    await within(center).findByRole("heading", { name: "Services" });
    return center;
  }

  /** The commands the window sent to Rust to open or reveal a Worktree. */
  function openings(calls: Call[]): Call[] {
    return calls.filter((call) => call.command.endsWith("_worktree"));
  }

  it("names the Worktree by its folder, with its branch, its path and its slug under the name", async () => {
    const center = await open();

    const title = within(center).getByRole("heading", { level: 2, name: "web-fix" });
    expect(within(center).queryByRole("heading", { name: "feature/login" })).not.toBeInTheDocument();
    const header = within(title.closest("header") as HTMLElement);
    const fact = (term: string): Element | null =>
      header.getByText(term, { selector: "dt" }).nextElementSibling;
    expect(fact("Branch")).toHaveTextContent("feature/login");
    expect(fact("Path")).toHaveTextContent(PATH);
    expect(fact("slug")).toHaveTextContent("web_fix");
  });

  it("keeps the path in its own order in the line cut from its start, and whole in its tooltip", async () => {
    const center = await open();
    const title = within(center).getByRole("heading", { level: 2, name: "web-fix" });
    const header = within(title.closest("header") as HTMLElement);
    const fact = (term: string): HTMLElement =>
      header.getByText(term, { selector: "dt" }).nextElementSibling as HTMLElement;

    expect(fact("Path")).toHaveAttribute("title", PATH);
    expect(fact("Path").parentElement).toHaveClass("worktree-path");
    // Left to the line, which runs from the right, the first slash of a path would be drawn after its folder.
    const text = fact("Path").querySelector(".worktree-value > bdi");
    expect(text).toHaveAttribute("dir", "ltr");
    expect(text).toHaveTextContent(PATH);
    expect(fact("Branch").parentElement).not.toHaveClass("worktree-path");
  });

  it("keeps room for the whole folder name in the path, up to a long one", async () => {
    const center = await open();

    const title = within(center).getByRole("heading", { level: 2, name: "web-fix" });
    const facts = (title.closest("header") as HTMLElement).querySelector<HTMLElement>(".worktree-facts");

    // `web-fix` and the ellipsis, 8 characters of the monospace face, after the icon.
    expect(facts?.style.getPropertyValue("--path-floor")).toBe("76px");
  });

  it("says in words that a Worktree on a detached HEAD has no branch", async () => {
    app({}, onBranch(""));
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    const center = screen.getByRole("main");
    const title = await within(center).findByRole("heading", { level: 2, name: "web-fix" });

    const header = within(title.closest("header") as HTMLElement);
    const term = header.getByText("Branch", { selector: "dt" });
    expect(term.nextElementSibling).toHaveTextContent("none");
    // The icon of a branch beside "none" would not say what is missing, so the name of the fact is written.
    expect(term).not.toHaveClass("visually-hidden");
  });

  it("offers Show Orphans alone on a Removed Worktree, which has no folder to open or release", async () => {
    app({}, emptied({ listed: false }));
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    const center = screen.getByRole("main");
    const title = await within(center).findByRole("heading", { level: 2, name: "web-fix" });
    const header = within(title.closest("header") as HTMLElement);

    expect(header.getByText("Removed")).toBeInTheDocument();
    expect(header.queryByRole("button", { name: /^Open in|Release/ })).not.toBeInTheDocument();
    fireEvent.click(header.getByRole("button", { name: "Show Orphans" }));

    expect(await screen.findByRole("region", { name: "Orphans" })).toBeInTheDocument();
  });

  it.each([
    ["the Main worktree", { main: true }],
    ["an empty Worktree", {}],
  ])("keeps Release… on %s, which procly releases too", async (_name, overrides) => {
    app({}, emptied(overrides));
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));

    const center = screen.getByRole("main");
    expect(await within(center).findByRole("button", { name: "Release…" })).toBeInTheDocument();
  });

  it("holds Release… beside Open in Editor and Open in Terminal, each naming its keys", async () => {
    const center = await open();

    const header = within(
      within(center).getByRole("heading", { level: 2, name: "web-fix" }).closest("header") as HTMLElement,
    );
    const editor = header.getByRole("button", { name: "Open in Editor" });
    const terminal = header.getByRole("button", { name: "Open in Terminal" });
    expect(editor).toHaveAttribute("aria-keyshortcuts", "Meta+E");
    expect(editor).toHaveTextContent("⌘E");
    expect(terminal).toHaveAttribute("aria-keyshortcuts", "Meta+T");
    expect(terminal).toHaveTextContent("⌘T");
    expect(header.getByRole("button", { name: "Release…" })).toBeInTheDocument();
  });

  it("gives the slug and the other names of the Worktree in the tooltip of the title", async () => {
    const center = await open();

    const tooltip = within(center).getByRole("heading", { level: 2, name: "web-fix" }).closest("[title]");
    expect(tooltip).toHaveAttribute("title", expect.stringContaining("Slug: web_fix"));
    expect(tooltip).toHaveAttribute("title", expect.stringContaining("Branch: feature/login"));
  });

  it("says Main worktree beside the name of the main Worktree, and only of that one", async () => {
    const center = await open("main", true);
    const title = within(center).getByRole("heading", { level: 2, name: "web-fix" });

    expect(title.closest("header")).toHaveTextContent("Main worktree");
    expect(title).not.toHaveTextContent("Main worktree");
    cleanup();
    clearMocks();

    const other = await open();
    expect(
      within(other).getByRole("heading", { level: 2, name: "web-fix" }).closest("header"),
    ).not.toHaveTextContent("Main worktree");
  });

  it("holds Open in Editor and Open in Terminal, which open the Worktree by its path as the drawer did", async () => {
    const calls = app({ open_worktree: () => undefined }, onBranch("feature/login"));
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    const header = (
      await within(screen.getByRole("main")).findByRole("heading", { level: 2, name: "web-fix" })
    ).closest("header");
    expect(header).not.toBeNull();

    fireEvent.click(within(header as HTMLElement).getByRole("button", { name: "Open in Editor" }));
    fireEvent.click(within(header as HTMLElement).getByRole("button", { name: "Open in Terminal" }));

    await waitFor(() => {
      expect(openings(calls)).toEqual([
        { command: "open_worktree", args: { path: PATH, with: "editor" } },
        { command: "open_worktree", args: { path: PATH, with: "terminal" } },
      ]);
    });
  });

  it("holds them alone: the drawer repeats none, and the menus reveal the Worktree in the Finder", async () => {
    app({}, onBranch("feature/login"));
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    const center = screen.getByRole("main");
    await within(center).findByRole("heading", { name: "Services" });

    const bare = within(drawer());
    expect(bare.queryByRole("button", { name: /^Open in/ })).not.toBeInTheDocument();

    const picked = within(pick(center, "web"));
    expect(picked.queryByRole("button", { name: /^Open in/ })).not.toBeInTheDocument();
  });

  it("shows a failure to open under the header, once", async () => {
    app(
      {
        open_worktree: () => Promise.reject({ kind: "launch", message: "cannot open /p/work/acme/web-fix" }),
      },
      onBranch("feature/login"),
    );
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    const header = (
      await within(screen.getByRole("main")).findByRole("heading", { level: 2, name: "web-fix" })
    ).closest("header");

    fireEvent.click(within(header as HTMLElement).getByRole("button", { name: "Open in Terminal" }));

    // Found once: the window, which also opens a Worktree from the menu bar, does not repeat it.
    const alert = await screen.findByText("cannot open /p/work/acme/web-fix");
    expect(alert).toHaveAttribute("role", "alert");
    expect(alert.previousElementSibling).toBe(header);
  });

  it("opens its release sheet under the folder the title line names it by, not under its branch", async () => {
    app({ preview_release: () => new Promise<void>(() => undefined) }, onBranch("feature/login"));
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    const center = screen.getByRole("main");
    await within(center).findByRole("heading", { level: 2, name: "web-fix" });

    fireEvent.click(within(center).getByRole("button", { name: "Release…" }));

    expect(await screen.findByRole("dialog", { name: "Release web-fix?" })).toBeInTheDocument();
  });

  it("says what the Outside Repositories list holds, in a line under the title", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    fireEvent.click(await screen.findByRole("button", { name: /^\d+ Jobs?$/ }));

    const center = screen.getByRole("main");

    const title = await within(center).findByRole("heading", { level: 2, name: "Outside Repositories" });
    expect(title.closest("header")).toHaveTextContent("Jobs started from a directory in no git Repository");
    expect(title.closest("header")).toHaveClass("outside-bar");
  });
});

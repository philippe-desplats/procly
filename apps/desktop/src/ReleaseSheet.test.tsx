import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it } from "vitest";

import { App } from "./App";
import { createDaemonStore, type Update } from "./daemon";
import recordedRelease from "./fixtures/release.json";
import recordedRetention from "./fixtures/release-retention.json";
import { MENU_CHOICE } from "./menu";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { Response } from "./protocol/Response";

const AT = Date.UTC(2026, 10, 6, 10, 0, 0);
const PATH = "/p/work/acme/web-fix";
const MAIN = "/p/work/acme/web";

/** A dry run in the shape the Daemon gives it, its paths replaced by neutral ones. */
const dryRun: Response = recordedRelease as Response;

/** A dry run that reports a Retention policy to apply to an Isolated container of a removed Worktree. */
const dryRunWithRetention: Response = recordedRetention as Response;

/** A process the Worktree holds that Procly did not start, on a port of its own. */
const node: ForeignProcess = { kind: "process", pid: 4812, command: "node", ports: [24102] };

/** What the status holds for `web-fix` besides the Service `web` that runs: ended Jobs and an ended Service. */
const ended = {
  jobs: [
    {
      id: "a4e2ea77",
      command: "sh -c 'exit 3'",
      cwd: PATH,
      state: "ended",
      end: { kind: "exited", code: 3 },
    },
    { id: "b17c0de2", command: "make test", cwd: PATH, state: "ended", end: { kind: "exited", code: 0 } },
  ],
  service: {
    service: "old",
    port: null,
    reattached: false,
    started_at: AT - 120_000,
    restartable: true,
    state: "ended",
    end: { kind: "exited", code: 3 },
  },
} as const;

function scene(options: {
  listed: boolean;
  ended?: boolean | undefined;
  running?: boolean | undefined;
  foreign?: ForeignProcess[] | undefined;
  isolated?: string | undefined;
  detached?: boolean | undefined;
  twin?: boolean | undefined;
}): Response {
  return {
    response: "status",
    repositories: [
      {
        git_common_dir: "/p/work/acme/web/.git",
        worktrees: [
          {
            path: MAIN,
            slug: "web",
            main: true,
            branch: "main",
            listed: true,
            services: [],
            jobs: [],
          },
          {
            path: PATH,
            slug: "web_fix",
            main: false,
            branch: options.detached === true ? null : "web-fix",
            listed: options.listed,
            services: [
              ...(options.running === false
                ? []
                : [
                    {
                      service: "web",
                      port: 24001,
                      reattached: false,
                      started_at: AT - 60_000,
                      restartable: true,
                      state: "healthy" as const,
                    },
                  ]),
              ...(options.ended === true ? [ended.service] : []),
            ],
            jobs: options.ended === true ? [...ended.jobs] : [],
            ...(options.foreign === undefined ? {} : { foreign: options.foreign }),
            ...(options.isolated === undefined
              ? {}
              : {
                  containers: [
                    { service: options.isolated, project: "web-web_fix", compose: "db", port: 24009 },
                  ],
                }),
          },
        ],
      },
      ...(options.twin === true
        ? [
            {
              git_common_dir: "/p/work/globex/.git",
              worktrees: [
                {
                  path: "/p/work/globex/web-fix",
                  slug: "web_fix",
                  main: false,
                  branch: "web-fix",
                  listed: true,
                  services: [],
                  jobs: [],
                },
              ],
            },
          ]
        : []),
    ],
    jobs_outside_repositories: [],
  };
}

interface Call {
  command: string;
  args: unknown;
}

/** Plays the Rust side: `previewing` answers the dry run, `releasing` the real release, every command is kept. */
function app(
  options: {
    listed?: boolean;
    /** Whether the status holds ended Jobs and an ended Service for the Worktree. */
    ended?: boolean;
    /** Whether the Service `web` still runs in the status, `true` unless said otherwise. */
    running?: boolean;
    /** The Foreign processes the status holds for the Worktree, none unless said. */
    foreign?: ForeignProcess[];
    /** The Service of the Isolated container the status holds as running for the Worktree, none unless said. */
    isolated?: string;
    /** Whether the Worktree is on a detached `HEAD`, so that it has no branch. */
    detached?: boolean;
    /** Whether another Repository has a Worktree of the same folder name as `web-fix`. */
    twin?: boolean;
    previewing?: () => unknown;
    releasing?: () => unknown;
  } = {},
): Call[] {
  const calls: Call[] = [];
  const update: Update = {
    at_ms: AT,
    response: scene({
      listed: options.listed ?? true,
      ended: options.ended,
      running: options.running,
      foreign: options.foreign,
      isolated: options.isolated,
      detached: options.detached,
      twin: options.twin,
    }),
    needs_you: [],
    seen: [],
  };
  mockIPC(
    (command, args) => {
      calls.push({ command, args });
      switch (command) {
        case "last_update":
          return update;
        case "refresh":
        case "stop_follow":
          return undefined;
        case "follow_logs":
          return new Promise<void>(() => undefined);
        case "service_logs":
          return { response: "logs", output: "" };
        case "preview_release":
          return options.previewing?.() ?? dryRun;
        case "release_worktree":
          return options.releasing?.();
        default:
          return Promise.reject(new Error(`unexpected command ${command}`));
      }
    },
    { shouldMockEvents: true },
  );
  return calls;
}

async function openWorktree(name: RegExp): Promise<HTMLElement> {
  render(<App store={createDaemonStore()} />);
  fireEvent.click(await screen.findByRole("button", { name }));
  return screen.getByRole("main");
}

/** Opens the sheet of the Worktree `web-fix`. */
async function openSheet(): Promise<HTMLElement> {
  const center = await openWorktree(/^web-fix/);
  fireEvent.click(await within(center).findByRole("button", { name: "Release…" }));
  return screen.findByRole("dialog");
}

/**
 * Opens the sheet of `web-fix` once Git no longer lists it: its header offers Show Orphans alone, so the Worktree menu
 * of the menu bar is what releases it.
 */
async function openRemovedSheet(): Promise<HTMLElement> {
  const center = await openWorktree(/^web-fix/);
  await within(center).findByRole("button", { name: "Show Orphans" });
  await act(() => emit(MENU_CHOICE, "release"));
  return screen.findByRole("dialog");
}

const OUTPUT_DIRECTORY = "/state/output/web_fix-5c2e0d6b8a41f7e3";

const emptyReport = {
  response: "worktree_release",
  worktree: PATH,
  services: [],
  jobs: [],
  compose_services: [],
  leases: [],
  kept_leases: [],
  logical_resources: [],
  retention: [],
  deleted_output_directory: null,
  warnings: [],
};

describe("the Worktree release sheet", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  it("is offered on every Worktree, the Main worktree included", async () => {
    app();
    render(<App store={createDaemonStore()} />);

    fireEvent.click(await screen.findByRole("button", { name: /^web-fix/ }));
    expect(await screen.findByRole("button", { name: "Release…" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^web,/ }));
    expect(await screen.findByRole("button", { name: "Release…" })).toBeInTheDocument();
  });

  it("sends one dry run when it opens and no real release", async () => {
    const calls = app();

    await openSheet();

    await waitFor(() => {
      expect(calls.filter((call) => call.command === "preview_release")).toEqual([
        { command: "preview_release", args: { path: PATH } },
      ]);
    });
    expect(calls.some((call) => call.command === "release_worktree")).toBe(false);
  });

  it("draws the glyph of the state and the kind of what stops, as the status holds it", async () => {
    app();

    const sheet = within(await openSheet());

    const line = (await sheet.findByText("web", { selector: ".plan-name" })).closest("li") as HTMLElement;
    expect(line.querySelector(".glyph")).toHaveAttribute("data-glyph", "healthy");
    expect(line).toHaveTextContent("webProcess");
    // The status holds no `cache`, so its line says no more than the report does.
    expect(sheet.getByText("cache").closest("li")?.querySelector(".glyph")).toBeNull();
  });

  it("draws an Isolated container, which the Daemon reports among the Services, on both sheets", async () => {
    // As the Daemon answers: the names of the Isolated containers it stopped are added to `services`.
    const report = { ...emptyReport, services: ["web", "postgres"] };
    app({ isolated: "postgres", previewing: () => report, releasing: () => report });
    const sheet = within(await openSheet());
    const line = async (): Promise<HTMLElement> =>
      (await sheet.findByText("postgres", { selector: ".plan-name" })).closest("li") as HTMLElement;

    const preview = await line();
    expect(preview).toHaveTextContent("postgresCompose · Isolated");
    expect(preview.querySelector(".glyph")).toHaveAttribute("data-glyph", "healthy");

    fireEvent.click(sheet.getByRole("button", { name: "Release" }));
    // The result is a sheet of its own.
    await screen.findByRole("heading", { name: "Stopped" });
    const result = within(screen.getByRole("dialog"));

    for (const [name, kind] of [
      ["web", "Process"],
      ["postgres", "Compose · Isolated"],
    ] as const) {
      const stopped = result.getByText(name, { selector: ".plan-name" }).closest("li") as HTMLElement;
      expect(stopped).toHaveTextContent(`${name}${kind}`);
      expect(stopped.querySelector(".glyph")).toHaveAttribute("data-glyph", "ended");
    }
  });

  it("lists what stops, what is released and what is kept, with the reason of each Lease kept", async () => {
    app();

    const sheet = within(await openSheet());

    expect(await sheet.findByRole("heading", { name: "Will stop" })).toBeInTheDocument();
    expect(sheet.getByText("web")).toBeInTheDocument();
    expect(sheet.getByText("cache")).toBeInTheDocument();
    expect(sheet.getByText("Job ea79fa81")).toBeInTheDocument();
    expect(sheet.getByRole("heading", { name: "Will let go of" })).toBeInTheDocument();
    expect(sheet.getByText("db: its container keeps running for 1 other Worktree")).toBeInTheDocument();
    expect(sheet.getByText("Lease web.http, port 24001")).toBeInTheDocument();
    expect(sheet.getByText("Lease api.http, port 24002")).toBeInTheDocument();
    expect(sheet.getByRole("heading", { name: "Kept" })).toBeInTheDocument();
    expect(
      sheet.getByText("Lease web.debug, port 24003, kept for Pinned branch web-fix"),
    ).toBeInTheDocument();
    expect(
      sheet.getByText("Lease db.tcp, port 24004, kept because its container still runs"),
    ).toBeInTheDocument();
    expect(sheet.getByText("Logical resource web__web_fix of db (postgres)")).toBeInTheDocument();
  });

  it("says how many ended Jobs and Services the release forgets, counted from the status, and that no data is deleted", async () => {
    const calls = app({ ended: true });

    const sheet = within(await openSheet());

    expect(
      await sheet.findByText(/The release forgets 2 ended Jobs and 1 ended Service of this Worktree/),
    ).toBeInTheDocument();
    expect(sheet.getByText(/No data is deleted/)).toBeInTheDocument();
    // The count comes from the status the window holds, so the only request the sheet sends is the dry run.
    expect(calls.filter((call) => call.command === "preview_release")).toHaveLength(1);
    expect(calls.map((call) => call.command)).not.toContain("release_worktree");
  });

  it("shows in red what a stopped process held in memory, and keeps `No data is deleted` plain", async () => {
    app();

    const dialog = await openSheet();
    const sheet = within(dialog);

    await sheet.findByRole("heading", { name: "Will stop" });
    expect(sheet.getByText("What it held in memory is lost.")).toHaveClass("loss");
    expect(sheet.getByText("No data is deleted.")).not.toHaveClass("loss");
    expect(dialog.querySelectorAll(".loss")).toHaveLength(1);
    // Cancel stays the default button and the command stays whole.
    expect(sheet.getByRole("button", { name: "Cancel" })).toHaveClass("default");
    expect(sheet.getByText(`(cd ${PATH} && procly worktree release)`)).toBeInTheDocument();
  });

  it("draws no red line when the release stops no process", async () => {
    app({
      previewing: () => ({
        ...emptyReport,
        response: "worktree_release",
        leases: [{ service: "web", port_name: "http", port: 24001 }],
      }),
    });

    const dialog = await openSheet();

    await within(dialog).findByText("Lease web.http, port 24001");
    expect(dialog.querySelector(".loss")).toBeNull();
    expect(within(dialog).queryByText(/held in memory/)).not.toBeInTheDocument();
  });

  it("does not say nothing runs when the release only lets go of a Compose service", async () => {
    app({
      previewing: () => ({
        ...emptyReport,
        compose_services: [{ service: "db", others: 1, grace_ms: 300_000 }],
      }),
    });

    const dialog = await openSheet();
    const sheet = within(dialog);

    await sheet.findByRole("heading", { name: "Will let go of" });
    expect(sheet.getByText("No Service or Job stops in this Worktree.")).toBeInTheDocument();
    expect(sheet.queryByText(/Nothing runs in this Worktree/)).not.toBeInTheDocument();
    expect(sheet.getByText("db: its container keeps running for 1 other Worktree")).toBeInTheDocument();
    expect(dialog.querySelector(".loss")).toBeNull();
  });

  it("draws no paragraph about ended items when the status holds none", async () => {
    app();

    const sheet = within(await openSheet());

    await sheet.findByRole("heading", { name: "Will stop" });
    expect(sheet.queryByText(/The release forgets/)).not.toBeInTheDocument();
    expect(sheet.getByRole("button", { name: "Release" })).toBeEnabled();
  });

  it("copies exactly the command the box shows, whole", async () => {
    const copied: string[] = [];
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: {
        writeText: (text: string) => {
          copied.push(text);
          return Promise.resolve();
        },
      },
    });
    app();

    const sheet = within(await openSheet());
    await sheet.findByRole("heading", { name: "Will stop" });
    const command = `(cd ${PATH} && procly worktree release)`;
    expect(sheet.getByText(command)).toBeInTheDocument();
    fireEvent.click(sheet.getByRole("button", { name: "Copy" }));

    expect(copied).toEqual([command]);
  });

  it("keeps Release enabled when nothing runs but ended Jobs and Services are left to forget", async () => {
    const calls = app({
      ended: true,
      running: false,
      previewing: () => emptyReport,
      releasing: () => emptyReport,
    });

    const sheet = within(await openSheet());

    expect(
      await sheet.findByText(/The release forgets 2 ended Jobs and 1 ended Service/),
    ).toBeInTheDocument();
    expect(sheet.queryByText(/Procly holds nothing/)).not.toBeInTheDocument();
    expect(sheet.getByText("Nothing runs in this Worktree.")).toBeInTheDocument();
    const release = sheet.getByRole("button", { name: "Release" });
    expect(release).toBeEnabled();

    fireEvent.click(release);
    expect(await screen.findByRole("dialog", { name: "Released web-fix" })).toHaveTextContent(
      "Its ended Jobs and Services were forgotten.",
    );
    expect(calls.filter((call) => call.command === "release_worktree")).toHaveLength(1);
  });

  it("says which of 2 Worktrees of one folder name it releases, as the bars do", async () => {
    app({ twin: true, releasing: () => emptyReport });
    render(<App store={createDaemonStore()} />);
    // The status lists the Worktree of `acme` first, so its entry of the sidebar is the first one.
    const [entry] = await screen.findAllByRole("button", { name: /^web-fix/ });
    fireEvent.click(entry!);
    fireEvent.click(await within(screen.getByRole("main")).findByRole("button", { name: "Release…" }));

    const sheet = await screen.findByRole("dialog", { name: "Release web-fix (web)?" });
    fireEvent.click(await within(sheet).findByRole("button", { name: "Release" }));

    expect(await screen.findByRole("dialog", { name: "Released web-fix (web)" })).toBeInTheDocument();
  });

  it("warns first when git still lists the Worktree", async () => {
    app({ listed: true });

    const dialog = await openSheet();

    const warning = within(dialog).getByRole("alert");
    expect(warning).toHaveTextContent(/Git still lists this Worktree/);
    // The warning comes before any effect.
    const order = Array.from(dialog.querySelectorAll("p, h3"));
    expect(order[0]).toBe(warning);
  });

  it("does not warn about a Worktree git no longer lists", async () => {
    app({ listed: false });

    const sheet = within(await openRemovedSheet());

    await sheet.findByRole("heading", { name: "Will stop" });
    expect(sheet.queryByRole("alert")).not.toBeInTheDocument();
  });

  it("has Cancel as the default button and shows the CLI equivalent", async () => {
    app();

    const sheet = within(await openSheet());

    const cancel = sheet.getByRole("button", { name: "Cancel" });
    expect(cancel).toHaveFocus();
    expect(cancel).toHaveClass("default");
    expect(await sheet.findByRole("button", { name: "Release" })).not.toHaveClass("default");
    expect(sheet.getByText(`(cd ${PATH} && procly worktree release)`)).toBeInTheDocument();
  });

  it("disables Release when the report says Procly holds nothing, kept Leases not counting", async () => {
    app({
      previewing: () => ({
        ...emptyReport,
        kept_leases: [
          { service: "web", port_name: "debug", port: 24003, reason: "pinned_branch", branch: "web-fix" },
        ],
        logical_resources: [{ service: "db", driver: "postgres", resource: "dev", name: "web__web_fix" }],
      }),
    });

    const sheet = within(await openSheet());

    expect(await sheet.findByText(/Procly holds nothing in this Worktree/)).toBeInTheDocument();
    expect(sheet.getByRole("button", { name: "Release" })).toBeDisabled();
    expect(sheet.getByRole("heading", { name: "Kept" })).toBeInTheDocument();
    // Nothing ended is left either, so there is nothing to clear and the sheet does not talk about it.
    expect(sheet.queryByText(/The release forgets/)).not.toBeInTheDocument();
  });

  it("disables Release while the dry run is read and when it failed", async () => {
    app({ previewing: () => Promise.reject({ kind: "unreachable", message: "no Daemon answers" }) });

    const sheet = within(await openSheet());

    expect(await sheet.findByText("no Daemon answers")).toBeInTheDocument();
    expect(sheet.getByRole("button", { name: "Release" })).toBeDisabled();
    expect(sheet.getByRole("button", { name: "Cancel" })).toBeEnabled();
  });

  it("puts Cancel on the right, last and focused, and the button that releases on its left", async () => {
    app();

    const dialog = await openSheet();
    const sheet = within(dialog);
    await sheet.findByRole("heading", { name: "Will stop" });

    const buttons = Array.from(dialog.querySelectorAll(".actions button"), (button) => button.textContent);
    expect(buttons).toEqual(["Release", "Cancel"]);
    expect(sheet.getByRole("button", { name: "Cancel" })).toHaveFocus();
  });

  it("asks a question as its title, and the result states what was done", async () => {
    app({ releasing: () => emptyReport });

    const sheet = within(await openSheet());

    expect(screen.getByRole("dialog", { name: "Release web-fix?" })).toBeInTheDocument();
    fireEvent.click(await sheet.findByRole("button", { name: "Release" }));
    expect(await screen.findByRole("dialog", { name: "Released web-fix" })).toBeInTheDocument();
  });

  it("says a Foreign process is left alone, with its command, its pid and the port it keeps", async () => {
    app({ foreign: [node] });

    const sheet = within(await openSheet());

    expect(
      await sheet.findByText("leaves node, pid 4812, which Procly did not start: it keeps port 24102"),
    ).toBeInTheDocument();
  });

  it("says a Foreign container is left alone, and draws no line when the Worktree has no Foreign process", async () => {
    app({
      foreign: [{ kind: "container", name: "acme-db-1", project: "acme", service: "db", ports: [] }],
    });

    const sheet = within(await openSheet());

    expect(await sheet.findByText("leaves acme-db-1, which Procly did not start")).toBeInTheDocument();
    cleanup();

    app();
    const plain = within(await openSheet());
    await plain.findByRole("heading", { name: "Will stop" });
    expect(plain.queryByText(/which Procly did not start/)).not.toBeInTheDocument();
  });

  it("shows in red that the release applies the Retention policy when the dry run reports one", async () => {
    app({ previewing: () => dryRunWithRetention });

    const sheet = within(await openSheet());

    const line = await sheet.findByText(
      "applies Retention policy delete of db to the removed Worktree web-old, which deletes its Isolated container and its volumes",
    );
    expect(line).toHaveClass("loss");
    expect(line).toHaveAttribute("title", "/p/work/acme/web-old");
  });

  it("names the removed Worktree, the Service and the policy of each Retention entry, never the released Worktree", async () => {
    app({
      previewing: () => ({
        ...emptyReport,
        retention: [
          { worktree: "/p/work/acme/web-old", service: "db", policy: "delete" },
          { worktree: "/p/work/globex/api-spike", service: "cache", policy: "7d" },
        ],
      }),
    });

    const sheet = within(await openSheet());

    const lines = await sheet.findAllByText(/^applies Retention policy/);
    expect(lines.map((line) => line.textContent)).toEqual([
      "applies Retention policy delete of db to the removed Worktree web-old, which deletes its Isolated container and its volumes",
      "applies Retention policy 7d of cache to the removed Worktree api-spike, which deletes its Isolated container and its volumes",
    ]);
  });

  it("draws no Retention policy line when the dry run reports none", async () => {
    app();

    const dialog = await openSheet();

    await within(dialog).findByRole("heading", { name: "Will stop" });
    expect(within(dialog).queryByText(/Retention policy/)).not.toBeInTheDocument();
  });

  it("does not say it deletes nothing when a Retention policy applies", async () => {
    app({
      previewing: () => ({
        ...emptyReport,
        retention: [{ worktree: "/p/work/acme/web-old", service: "db", policy: "7d" }],
      }),
    });

    const sheet = within(await openSheet());

    expect(await sheet.findByText(/Retention policy/)).toBeInTheDocument();
    expect(sheet.queryByText(/Procly holds nothing/)).not.toBeInTheDocument();
    expect(sheet.queryByText("No data is deleted.")).not.toBeInTheDocument();
    expect(sheet.getByRole("button", { name: "Release and Delete 1 Isolated Container" })).toBeEnabled();
  });

  it("names the output directory a release deletes with its logs, and does not say no data is deleted", async () => {
    app({
      previewing: () => ({ ...emptyReport, deleted_output_directory: OUTPUT_DIRECTORY }),
    });

    const sheet = within(await openSheet());

    expect(await sheet.findByRole("heading", { name: "Will delete" })).toBeInTheDocument();
    expect(sheet.getByText(`Output directory ${OUTPUT_DIRECTORY}`)).toBeInTheDocument();
    expect(sheet.getByText(/^With the logs of the Services and Jobs of this Worktree/)).toHaveClass("loss");
    expect(sheet.queryByText("No data is deleted.")).not.toBeInTheDocument();
    // A Worktree left with only its output directory still has something to release.
    expect(sheet.queryByText(/Procly holds nothing/)).not.toBeInTheDocument();
    expect(sheet.getByRole("button", { name: "Release and Delete Logs" })).toBeEnabled();
  });

  it("says the result deleted the output directory", async () => {
    app({ releasing: () => ({ ...emptyReport, deleted_output_directory: OUTPUT_DIRECTORY }) });
    const sheet = within(await openSheet());
    fireEvent.click(await sheet.findByRole("button", { name: "Release" }));

    const result = within(await screen.findByRole("dialog", { name: "Released web-fix" }));

    expect(result.getByRole("heading", { name: "Deleted" })).toBeInTheDocument();
    expect(result.getByText(`Output directory ${OUTPUT_DIRECTORY}`)).toBeInTheDocument();
    expect(result.queryByText(/nothing was released/)).not.toBeInTheDocument();
  });

  describe("while the sheet reads what a release would do", () => {
    /** A dry run the test answers when it chooses. */
    function held(): { previewing: () => Promise<Response>; answer: () => Promise<void> } {
      let resolve: (response: Response) => void = () => undefined;
      const pending = new Promise<Response>((done) => {
        resolve = done;
      });
      return {
        previewing: () => pending,
        answer: () =>
          act(async () => {
            resolve(dryRun);
            await pending;
          }),
      };
    }

    it("keeps the confirming button disabled until the dry run answered", async () => {
      const dry = held();
      const calls = app({ previewing: dry.previewing });

      const sheet = within(await openSheet());
      const confirm = sheet.getByRole("button", { name: "Reading…" });
      expect(confirm).toBeDisabled();
      expect(confirm).toHaveAttribute("aria-busy", "true");
      fireEvent.click(confirm);
      expect(calls.some((call) => call.command === "release_worktree")).toBe(false);

      await dry.answer();

      expect(sheet.getByRole("button", { name: "Release" })).toBeEnabled();
      expect(sheet.getByRole("button", { name: "Release" })).not.toHaveAttribute("aria-busy");
    });

    it("holds the place of the groups with skeleton rows, and keeps the same Cancel last", async () => {
      const dry = held();
      app({ previewing: dry.previewing });

      const dialog = await openSheet();
      const sheet = within(dialog);
      const cancel = sheet.getByRole("button", { name: "Cancel" });
      for (const name of ["Will stop", "Will let go of", "Will delete", "Kept"]) {
        expect(sheet.getByText(name)).toBeInTheDocument();
      }
      // The placeholders say nothing to a screen reader, which reads that the sheet is reading.
      expect(sheet.queryByRole("listitem")).not.toBeInTheDocument();
      expect(sheet.queryByRole("region")).not.toBeInTheDocument();
      expect(dialog.querySelectorAll(".skel").length).toBeGreaterThan(3);
      expect(sheet.getByText("Reading what a release would do…")).toBeInTheDocument();
      expect(sheet.queryByText("Nothing")).not.toBeInTheDocument();

      await dry.answer();

      expect(dialog.querySelector(".skel")).toBeNull();
      expect(sheet.getByRole("button", { name: "Cancel" })).toBe(cancel);
      expect(Array.from(dialog.querySelectorAll(".actions button")).at(-1)).toBe(cancel);
    });

    it("says Releasing… on the disabled button while the real release runs", async () => {
      app({ releasing: () => new Promise<void>(() => undefined) });

      const sheet = within(await openSheet());
      fireEvent.click(await sheet.findByRole("button", { name: "Release" }));

      const confirm = sheet.getByRole("button", { name: "Releasing…" });
      expect(confirm).toBeDisabled();
      expect(confirm).toHaveAttribute("aria-busy", "true");
    });
  });

  describe("a release that failed", () => {
    it("says why outside the scrolling body, beside the buttons, and announces it", async () => {
      app({
        listed: false,
        releasing: () => Promise.reject({ kind: "unreachable", message: "no Daemon answers" }),
      });
      const dialog = await openRemovedSheet();
      fireEvent.click(await within(dialog).findByRole("button", { name: "Release" }));

      const error = await within(dialog).findByRole("alert");

      expect(error).toHaveTextContent("no Daemon answers");
      expect(error.closest(".sheet-body")).toBeNull();
      expect(error.nextElementSibling).toHaveClass("actions");
    });
  });

  describe("what a release keeps", () => {
    const FOREIGN = "leaves node, pid 4812, which Procly did not start: it keeps port 24102";
    const kept = (sheet: ReturnType<typeof within>) =>
      within(sheet.getByRole("region", { name: "Kept" }))
        .getAllByRole("listitem")
        .map((line) => line.textContent);

    it("lists the folder and the branch of the Worktree, and keeps them and the Foreign processes in the result", async () => {
      const report = { ...emptyReport, services: ["web"] };
      app({ foreign: [node], previewing: () => report, releasing: () => report });
      const sheet = within(await openSheet());
      const confirm = await sheet.findByRole("button", { name: "Release" });
      const lines = [`${PATH} and its files`, "The branch web-fix", FOREIGN];
      expect(kept(sheet)).toEqual(lines);

      fireEvent.click(confirm);
      const result = within(await screen.findByRole("dialog", { name: "Released web-fix" }));

      expect(kept(result)).toEqual(lines);
    });

    it("names no branch for a Worktree on a detached HEAD", async () => {
      app({ detached: true, previewing: () => ({ ...emptyReport, services: ["web"] }) });

      const sheet = within(await openSheet());
      await sheet.findByRole("button", { name: "Release" });

      expect(kept(sheet)).toEqual([`${PATH} and its files`]);
    });
  });

  describe("the groups of the plan", () => {
    const group = (sheet: ReturnType<typeof within>, name: string) =>
      within(sheet.getByRole("region", { name }));

    it("reads Nothing in every group the release leaves empty", async () => {
      app({
        previewing: () => ({ ...emptyReport, leases: [{ service: "web", port_name: "http", port: 24001 }] }),
      });

      const sheet = within(await openSheet());
      await sheet.findByRole("button", { name: "Release" });

      for (const name of ["Will stop", "Will delete"]) {
        expect(group(sheet, name).getByRole("listitem")).toHaveTextContent(/^Nothing$/);
      }
      expect(group(sheet, "Will let go of").getByRole("listitem")).toHaveTextContent(
        "Lease web.http, port 24001",
      );
    });

    it("lets go of the Leases with the Compose services, deletes under Will delete, keeps under Kept", async () => {
      app({
        foreign: [node],
        previewing: () => ({
          ...emptyReport,
          compose_services: [{ service: "db", others: 1, grace_ms: 300_000 }],
          leases: [{ service: "web", port_name: "http", port: 24001 }],
          retention: [{ worktree: "/p/work/acme/web-old", service: "db", policy: "delete" }],
          deleted_output_directory: OUTPUT_DIRECTORY,
        }),
      });

      const sheet = within(await openSheet());
      await sheet.findByRole("button", { name: /^Release and Delete/ });

      expect(group(sheet, "Will let go of").getAllByRole("listitem")).toHaveLength(2);
      const deleted = group(sheet, "Will delete").getAllByRole("listitem");
      expect(deleted.map((line) => line.textContent)).toEqual([
        expect.stringMatching(/^applies Retention policy delete of db/),
        expect.stringMatching(new RegExp(`^Output directory ${OUTPUT_DIRECTORY}`)),
      ]);
      expect(group(sheet, "Kept").getAllByRole("listitem").at(-1)).toHaveTextContent(
        "leaves node, pid 4812, which Procly did not start",
      );
    });

    it("lists the Retention containers the real release deleted under Deleted", async () => {
      app({
        releasing: () => ({
          ...emptyReport,
          retention: [{ worktree: "/p/work/acme/web-old", service: "db", policy: "delete" }],
        }),
      });

      const sheet = within(await openSheet());
      fireEvent.click(await sheet.findByRole("button", { name: "Release" }));
      const result = within(await screen.findByRole("dialog", { name: "Released web-fix" }));

      expect(group(result, "Deleted").getByRole("listitem")).toHaveTextContent(
        "applies Retention policy delete of db to the removed Worktree web-old",
      );
      expect(group(result, "Stopped").getByRole("listitem")).toHaveTextContent(/^Nothing$/);
    });
  });

  describe("the ended items of the plan", () => {
    it("lists them under Already ended, each with how it ended and nothing to stop", async () => {
      app({ ended: true });

      const sheet = within(await openSheet());
      await sheet.findByRole("button", { name: "Release" });

      const lines = within(sheet.getByRole("region", { name: "Already ended" })).getAllByRole("listitem");
      expect(lines.map((line) => line.textContent)).toEqual([
        "oldexited 3, nothing to stop",
        "Job a4e2ea77exited 3, nothing to stop",
        "Job b17c0de2exited 0, nothing to stop",
      ]);
      expect(lines.every((line) => line.classList.contains("plan-ended"))).toBe(true);
    });

    it("draws no Already ended group when nothing ended is left", async () => {
      app();

      const sheet = within(await openSheet());
      await sheet.findByRole("button", { name: "Release" });

      expect(sheet.queryByRole("region", { name: "Already ended" })).not.toBeInTheDocument();
    });
  });

  describe("the loss a release states first", () => {
    const applied = (worktree: string, service: string) => ({ worktree, service, policy: "delete" });

    it.each([
      {
        deletes: "the logs",
        report: { deleted_output_directory: OUTPUT_DIRECTORY },
        button: "Release and Delete Logs",
        callout: "Deletes the logs of the Services and Jobs of this Worktree.",
      },
      {
        deletes: "an Isolated container",
        report: { retention: [applied("/p/work/acme/web-old", "db")] },
        button: "Release and Delete 1 Isolated Container",
        callout: "Deletes the Isolated container db of the removed Worktree web-old, with its volumes.",
      },
      {
        deletes: "2 Isolated containers",
        report: {
          retention: [applied("/p/work/acme/web-old", "db"), applied("/p/work/globex/api-spike", "cache")],
        },
        button: "Release and Delete 2 Isolated Containers",
        callout:
          "Deletes the Isolated containers db of the removed Worktree web-old and cache of the removed Worktree api-spike, with their volumes.",
      },
      {
        deletes: "an Isolated container and the logs",
        report: {
          retention: [applied("/p/work/acme/web-old", "db")],
          deleted_output_directory: OUTPUT_DIRECTORY,
        },
        button: "Release and Delete 1 Isolated Container and Logs",
        callout:
          "Deletes the Isolated container db of the removed Worktree web-old, with its volumes, and the logs of the Services and Jobs of this Worktree.",
      },
    ])(
      "names $deletes in a callout above every list and on the button",
      async ({ report, button, callout }) => {
        app({ previewing: () => ({ ...emptyReport, ...report }) });

        const dialog = await openSheet();
        const sheet = within(dialog);

        expect(await sheet.findByRole("button", { name: button })).toBeEnabled();
        const stated = sheet.getByText((_, element) => element?.matches("p.callout") === true);
        expect(stated).toHaveAttribute("role", "alert");
        // What cannot be brought back comes first, so that a long list of what is deleted never pushes it out of view.
        expect(stated.textContent).toBe(`What this release deletes cannot be brought back. ${callout}`);
        for (const list of sheet.getAllByRole("list")) {
          expect(stated.compareDocumentPosition(list)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
        }
      },
    );

    it("draws no callout and keeps the plain Release when nothing is deleted", async () => {
      app();

      const dialog = await openSheet();

      expect(await within(dialog).findByRole("button", { name: "Release" })).toBeEnabled();
      expect(within(dialog).queryByText(/cannot be brought back/)).not.toBeInTheDocument();
    });
  });

  it("sends nothing when cancelled", async () => {
    const calls = app();
    const sheet = within(await openSheet());
    await sheet.findByRole("heading", { name: "Will stop" });

    fireEvent.click(sheet.getByRole("button", { name: "Cancel" }));

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(calls.some((call) => call.command === "release_worktree")).toBe(false);
  });

  it("closes on Escape", async () => {
    app();
    const dialog = await openSheet();
    await within(dialog).findByRole("heading", { name: "Will stop" });

    fireEvent.keyDown(dialog, { key: "Escape" });

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("gives the focus back to what had it once it closes", async () => {
    app();
    const center = await openWorktree(/^web-fix/);
    const release = await within(center).findByRole("button", { name: "Release…" });
    release.focus();
    fireEvent.click(release);
    const dialog = await screen.findByRole("dialog");

    fireEvent.keyDown(dialog, { key: "Escape" });

    expect(release).toHaveFocus();
  });

  it("gives the focus back to what had it when the Actions panel opened it", async () => {
    app();
    const center = await openWorktree(/^web-fix/);
    const release = await within(center).findByRole("button", { name: "Release…" });
    release.focus();
    await act(() => emit(MENU_CHOICE, "actions"));
    fireEvent.click(screen.getByRole("option", { name: "Release Worktree…" }));
    const dialog = await screen.findByRole("dialog", { name: "Release web-fix?" });

    fireEvent.keyDown(dialog, { key: "Escape" });

    expect(release).toHaveFocus();
  });

  it("takes the focus itself while it releases, then gives it to Cancel when the release fails", async () => {
    let fail: (reason: unknown) => void = () => undefined;
    app({
      releasing: () =>
        new Promise((_, reject) => {
          fail = reject;
        }),
    });
    const dialog = await openSheet();
    fireEvent.click(await within(dialog).findByRole("button", { name: "Release" }));
    expect(dialog).toHaveFocus();

    await act(async () => {
      fail({ kind: "unreachable", message: "no Daemon answers" });
    });

    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
  });

  it("can take the focus of a press on its words, and keeps it on a press around itself", async () => {
    app();
    const dialog = await openSheet();

    expect(within(dialog).getByRole("heading", { level: 2 }).closest("[tabindex]")).toBe(dialog);
    // A press that is not prevented takes the focus to the page.
    expect(fireEvent.mouseDown(dialog.parentElement as HTMLElement)).toBe(false);
    expect(fireEvent.mouseDown(dialog)).toBe(true);
  });

  it("takes the focus back when what had it in the sheet goes", async () => {
    let answer: (report: unknown) => void = () => undefined;
    app({
      previewing: () =>
        new Promise((resolve) => {
          answer = resolve;
        }),
    });
    const dialog = await openSheet();
    (document.activeElement as HTMLElement).blur();

    await act(async () => {
      answer(emptyReport);
    });

    expect(dialog).toHaveFocus();
  });

  it("keeps Tab inside the sheet, around its ends", async () => {
    app();
    const dialog = await openSheet();
    const sheet = within(dialog);
    const release = await sheet.findByRole("button", { name: "Release" });
    const cancel = sheet.getByRole("button", { name: "Cancel" });
    const stops = sheet.getAllByRole("button");

    cancel.focus();
    expect(fireEvent.keyDown(cancel, { key: "Tab" })).toBe(false);
    expect(stops[0]).toHaveFocus();

    expect(fireEvent.keyDown(stops[0] as HTMLElement, { key: "Tab", shiftKey: true })).toBe(false);
    expect(cancel).toHaveFocus();

    fireEvent.keyDown(cancel, { key: "Tab", shiftKey: true });
    expect(release).toHaveFocus();

    dialog.focus();
    fireEvent.keyDown(dialog, { key: "Tab", shiftKey: true });
    expect(cancel).toHaveFocus();
  });

  it("closes its result on Escape", async () => {
    app({ releasing: () => ({ ...emptyReport, services: ["web"] }) });
    const sheet = within(await openSheet());
    fireEvent.click(await sheet.findByRole("button", { name: "Release" }));
    const result = await screen.findByRole("dialog", { name: "Released web-fix" });
    expect(within(result).getByRole("button", { name: "Done" })).toHaveFocus();

    fireEvent.keyDown(result, { key: "Escape" });

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("confirms with the real release and shows the report it returns, not the dry run", async () => {
    const calls = app({
      releasing: () => ({
        ...emptyReport,
        services: ["web"],
        leases: [{ service: "web", port_name: "http", port: 24001 }],
      }),
    });
    const sheet = within(await openSheet());
    fireEvent.click(await sheet.findByRole("button", { name: "Release" }));

    const result = within(await screen.findByRole("dialog", { name: "Released web-fix" }));

    expect(calls.filter((call) => call.command === "release_worktree")).toEqual([
      { command: "release_worktree", args: { path: PATH } },
    ]);
    expect(result.getByRole("heading", { name: "Stopped" })).toBeInTheDocument();
    expect(result.getByText("web")).toBeInTheDocument();
    expect(result.getByRole("heading", { name: "Let go of" })).toBeInTheDocument();
    expect(result.getByText("Lease web.http, port 24001")).toBeInTheDocument();
    // What the dry run listed and the real release did not do is not shown, nor flagged.
    expect(result.queryByText("cache")).not.toBeInTheDocument();
    expect(result.queryByText(/Job ea79fa81/)).not.toBeInTheDocument();
    expect(result.getByRole("button", { name: "Done" })).toHaveClass("default");
    await waitFor(() => {
      expect(calls.map((call) => call.command)).toContain("refresh");
    });
  });

  it("shows why the release failed and keeps the sheet to try again or cancel", async () => {
    app({ releasing: () => Promise.reject({ kind: "unreachable", message: "no Daemon answers" }) });
    const sheet = within(await openSheet());
    fireEvent.click(await sheet.findByRole("button", { name: "Release" }));

    expect(await sheet.findByText("no Daemon answers")).toBeInTheDocument();
    expect(sheet.getByRole("button", { name: "Release" })).toBeEnabled();
    expect(sheet.getByRole("button", { name: "Cancel" })).toBeEnabled();
  });

  it("keeps showing the result when the status stops reporting the released Worktree", async () => {
    app({ releasing: () => ({ ...emptyReport, services: ["web"] }) });
    const sheet = within(await openSheet());
    fireEvent.click(await sheet.findByRole("button", { name: "Release" }));
    await screen.findByRole("dialog", { name: "Released web-fix" });

    // The Daemon forgets what it held, and has nothing left to report for the Worktree.
    await act(async () => {
      await emit("daemon-update", {
        at_ms: AT + 2000,
        response: { response: "status", repositories: [], jobs_outside_repositories: [] },
        needs_you: [],
        seen: [],
      } satisfies Update);
    });

    expect(screen.getByRole("dialog", { name: "Released web-fix" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Done" })).toBeInTheDocument();
  });

  it("closes the result with Done", async () => {
    app({ releasing: () => ({ ...emptyReport, services: ["web"] }) });
    const sheet = within(await openSheet());
    fireEvent.click(await sheet.findByRole("button", { name: "Release" }));

    fireEvent.click(
      await within(await screen.findByRole("dialog", { name: "Released web-fix" })).findByRole("button", {
        name: "Done",
      }),
    );

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });
});

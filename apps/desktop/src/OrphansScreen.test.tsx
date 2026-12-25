import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, describe, expect, it } from "vitest";

import { App } from "./App";
import { createDaemonStore, type Update } from "./daemon";
import recordedGc from "./fixtures/gc.json";
import recordedStatus from "./fixtures/status.json";
import { MENU_CHOICE } from "./menu";
import { createOrphanScanStore } from "./orphan-scan";
import type { Response } from "./protocol/Response";

/** A `Gc { apply: false }` answer in the shape the Daemon gives it, its paths replaced by neutral ones. */
const gc: Response = recordedGc as Response;

const FIXED: Update = {
  at_ms: Date.UTC(2026, 10, 5, 19, 35, 0),
  response: recordedStatus as Response,
  needs_you: [],
  seen: [],
};

/** What the button of the sheet says when the 6 Orphans of the recorded answer are checked. */
const ALL_SIX = "Delete 2 Leases, 1 Database, 1 Output Directory, 1 Isolated Container and 1 Volume";

interface Call {
  command: string;
  args: unknown;
}

/** Plays the Rust side: `listing` answers the dry run, `deleting` answers the collection, every command is kept. */
function app(options: { listing?: () => unknown; deleting?: (args: unknown) => unknown } = {}): Call[] {
  const calls: Call[] = [];
  mockIPC(
    (command, args) => {
      calls.push({ command, args });
      switch (command) {
        case "last_update":
          return FIXED;
        case "list_orphans":
          return options.listing?.() ?? gc;
        case "delete_orphans":
          return options.deleting?.(args);
        default:
          return Promise.reject(new Error(`unexpected command ${command}`));
      }
    },
    { shouldMockEvents: true },
  );
  return calls;
}

function orphansOf(response: Response) {
  if (response.response !== "gc") {
    throw new Error("not a Gc answer");
  }
  return response.orphans;
}

/** What the window sent through `delete_orphans`, once per collection. */
function sentTo(calls: Call[]): unknown[] {
  return calls.filter((call) => call.command === "delete_orphans").map((call) => call.args);
}

async function openOrphans(): Promise<void> {
  fireEvent.click(await screen.findByRole("button", { name: /^Orphans/ }));
  await screen.findByRole("heading", { name: "Orphans" });
}

/** The button of the title line that opens the sheet, whatever it names. */
function deleteButton(): HTMLElement {
  const line = screen.getByRole("heading", { name: "Orphans", level: 2 }).closest("header");
  return within(line!).getByRole("button", { name: /^Delete/ });
}

/** Checks every Orphan and opens the sheet. */
async function openSheetWithAll(): Promise<HTMLElement> {
  fireEvent.click(await screen.findByRole("button", { name: "Check all" }));
  fireEvent.click(deleteButton());
  return screen.findByRole("dialog");
}

/** The accessible name of each checkbox of the screen and whether it is checked, in order. */
async function checkboxStates(): Promise<[string, boolean][]> {
  const boxes = await screen.findAllByRole<HTMLInputElement>("checkbox");
  return boxes.map((box) => [box.getAttribute("aria-label") ?? "", box.checked]);
}

describe("the Orphans screen", () => {
  afterEach(() => {
    cleanup();
    clearMocks();
  });

  it("is an entry of the sidebar above Settings, and replaces the drawer", async () => {
    app();
    render(<App store={createDaemonStore()} />);

    const sidebar = await screen.findByRole("navigation", { name: "Worktrees" });
    const entries = within(sidebar).getAllByRole("button");
    expect(entries.at(-2)).toHaveAccessibleName(/^Orphans/);
    expect(entries.at(-1)).toHaveAccessibleName(/^Settings/);

    fireEvent.click(entries.at(-2)!);

    expect(await screen.findByRole("heading", { name: "Orphans" })).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Output" })).not.toBeInTheDocument();
  });

  it("runs a dry run at launch and again when it opens, never an apply", async () => {
    const calls = app();
    render(<App store={createDaemonStore()} />);
    await waitFor(() => {
      expect(calls.filter((call) => call.command === "list_orphans")).toHaveLength(1);
    });

    await openOrphans();

    await screen.findByRole("heading", { name: "web-login" });
    expect(calls.filter((call) => call.command === "list_orphans")).toHaveLength(2);
    expect(calls.some((call) => call.command === "delete_orphans")).toBe(false);
  });

  it("groups the Orphans of the recorded answer by removed Worktree and names the data each one drops", async () => {
    app();
    render(<App store={createDaemonStore()} />);

    await openOrphans();

    const login = within(await screen.findByRole("region", { name: "web-login" }));
    expect(login.getAllByRole("listitem")).toHaveLength(5);
    expect(login.getByText("/p/work/acme/web-login")).toBeInTheDocument();
    expect(login.getByText(/Returns port 24081 to the Range/)).toBeInTheDocument();
    expect(
      login.getByText(/Drops web__web_login in its postgres container, with the data in it/),
    ).toBeInTheDocument();
    expect(login.getByText(/Deletes \/p\/state\/output\/web_login-5c2e0d6b8a41f7e3/)).toBeInTheDocument();
    expect(login.getByText(/Removes the Isolated container of cache/)).toBeInTheDocument();
    expect(
      login.getByText(
        /Removes the volume web-web_login_data of compose project web-web_login, with the data in it/,
      ),
    ).toBeInTheDocument();
    const search = within(screen.getByRole("region", { name: "web-search" }));
    expect(search.getAllByRole("listitem")).toHaveLength(1);
  });

  it("opens with a title line holding the button that deletes, and draws each Orphan on one level with a glyph", async () => {
    app();
    render(<App store={createDaemonStore()} />);

    await openOrphans();

    await screen.findByRole("region", { name: "web-login" });
    const screenTitle = screen.getByRole("heading", { name: "Orphans", level: 2 });
    const line = screenTitle.closest("header");
    expect(line).toContainElement(screen.getByRole("button", { name: /^Delete/ }));
    expect(screen.getAllByRole("button", { name: /^Delete/ })).toHaveLength(1);
    const login = within(screen.getByRole("region", { name: "web-login" }));
    for (const row of login.getAllByRole("listitem")) {
      expect(row.querySelector("svg")).toHaveClass("fact-icon");
      expect(row).toHaveClass("item-orphan");
    }
  });

  it("shows in red the rows of the Orphans that drop data, and only those", async () => {
    app();
    render(<App store={createDaemonStore()} />);

    await openOrphans();

    const login = within(await screen.findByRole("region", { name: "web-login" }));
    expect(login.getByText(/Drops web__web_login in its postgres container/)).toHaveClass("loss");
    expect(login.getByText(/Removes the Isolated container of cache/)).toHaveClass("loss");
    expect(login.getByText(/Removes the volume web-web_login_data/)).toHaveClass("loss");
    expect(login.getByText(/Returns port 24081 to the Range/)).not.toHaveClass("loss");
    expect(login.getByText(/Deletes \/p\/state\/output\//)).not.toHaveClass("loss");
  });

  it("gives each Orphan a checkbox, unchecked when its deletion loses data", async () => {
    app();
    render(<App store={createDaemonStore()} />);

    await openOrphans();

    expect(await checkboxStates()).toEqual([
      ["Delete Lease web.http, port 24081", true],
      ["Delete Logical resource db.dev, its data is lost", false],
      ["Delete Output directory", true],
      ["Delete Isolated container cache, its data is lost", false],
      ["Delete Volume web-web_login_data, its data is lost", false],
      ["Delete Lease api.http, port 24090", true],
    ]);
  });

  it("marks the unchecked Orphans as Kept, and checks one by a click anywhere on its row", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    const login = within(await screen.findByRole("region", { name: "web-login" }));
    const [lease, database] = login.getAllByRole("listitem");
    expect(lease).not.toHaveTextContent("Kept");
    expect(database).toHaveTextContent("Kept");

    fireEvent.click(login.getByText(/Drops web__web_login in its postgres container/));

    expect(login.getByRole("checkbox", { name: /db\.dev/ })).toBeChecked();
    expect(database).not.toHaveTextContent("Kept");
  });

  it("counts and names the checked kinds on its button, and follows the checkboxes", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    await screen.findByRole("checkbox", { name: /db\.dev/ });
    expect(deleteButton()).toHaveAccessibleName("Delete 2 Leases and 1 Output Directory…");

    fireEvent.click(screen.getByRole("checkbox", { name: /db\.dev/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /api\.http/ }));
    expect(deleteButton()).toHaveAccessibleName("Delete 1 Lease, 1 Database and 1 Output Directory…");

    fireEvent.click(screen.getByRole("checkbox", { name: /Volume/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Isolated container/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Output directory/ }));
    expect(deleteButton()).toHaveAccessibleName(
      "Delete 1 Lease, 1 Database, 1 Isolated Container and 1 Volume…",
    );
  });

  it("names a Database only what a postgres or redis Driver holds, and counts each kind in the plural", async () => {
    const [, database, output, container, volume] = orphansOf(gc);
    const orphans = [
      { ...database, driver: "redis" },
      { ...database, resource: "files", name: "web-files", driver: "s3" },
      { ...output, kind: "setup_directory" },
      { ...output, kind: "setup_directory", path: "/p/state/setup/other" },
      container,
      { ...container, service: "queue" },
      volume,
      { ...volume, volume: "web-web_login_cache" },
    ];
    app({ listing: () => ({ ...recordedGc, orphans }) });
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    const sheet = await openSheetWithAll();

    expect(deleteButton()).toHaveAccessibleName(
      "Delete 1 Database, 1 Logical Resource, 2 Setup Directories, 2 Isolated Containers and 2 Volumes…",
    );
    expect(sheet.querySelector(".callout")).toHaveTextContent(
      "Deletes the database web__web_login, the Logical resource web-files, the anonymous volumes of the Isolated container cache of web-login, the anonymous volumes of the Isolated container queue of web-login, the volume web-web_login_data and the volume web-web_login_cache. Their data is lost.",
    );
  });

  it("offers no deletion while nothing is checked, and checks or unchecks every Orphan at once", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    expect(await screen.findByText(/The ones that lose data start unchecked\./)).toHaveTextContent(
      "3 of 6 Orphans checked. The ones that lose data start unchecked.",
    );

    fireEvent.click(screen.getByRole("button", { name: "Check all" }));
    expect((await checkboxStates()).map(([, checked]) => checked)).toEqual(Array(6).fill(true));

    fireEvent.click(screen.getByRole("button", { name: "Uncheck all" }));
    expect((await checkboxStates()).some(([, checked]) => checked)).toBe(false);
    expect(screen.getByRole("button", { name: "Delete Orphans…" })).toBeDisabled();
  });

  it("says so when nothing is an Orphan, and offers no deletion", async () => {
    app({ listing: () => ({ ...recordedGc, orphans: [] }) });
    render(<App store={createDaemonStore()} />);

    await openOrphans();

    expect(await screen.findByText("No Orphan.")).toBeInTheDocument();
    expect(
      screen.getByText(
        "Every Lease, database, volume and Isolated container belongs to a Worktree Git still lists, or is held by a Pinned branch.",
      ),
    ).toBeInTheDocument();
    expect(screen.queryByText(/finds an Orphan when/)).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /^Delete/ })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /heck all$/ })).not.toBeInTheDocument();
  });

  it("shows why the Daemon could not be asked", async () => {
    app({ listing: () => Promise.reject({ kind: "unreachable", message: "no Daemon answers" }) });
    render(<App store={createDaemonStore()} />);

    await openOrphans();

    expect(await screen.findByRole("alert")).toHaveTextContent("no Daemon answers");
  });

  it("keeps what was checked or unchecked when the Orphans are looked for again", async () => {
    app();
    const orphans = createOrphanScanStore();
    render(<App store={createDaemonStore()} orphans={orphans} />);
    await openOrphans();
    fireEvent.click(await screen.findByRole("checkbox", { name: /db\.dev/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /api\.http/ }));

    await act(() => orphans.run());

    expect(screen.getByRole("checkbox", { name: /db\.dev/ })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: /api\.http/ })).not.toBeChecked();
  });

  it("says it is looking again while the last list stays", async () => {
    let answer: () => unknown = () => gc;
    app({ listing: () => answer() });
    const orphans = createOrphanScanStore();
    render(<App store={createDaemonStore()} orphans={orphans} />);
    await openOrphans();
    await screen.findByRole("region", { name: "web-login" });
    expect(screen.queryByText("Looking for Orphans…")).not.toBeInTheDocument();

    answer = () => new Promise(() => undefined);
    act(() => {
      void orphans.run();
    });

    expect(screen.getByText("Looking for Orphans…")).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "web-login" })).toBeInTheDocument();
  });

  it("opens a sheet with Cancel as the default button, naming the loss and the CLI equivalent", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    const sheet = within(await openSheetWithAll());

    const cancel = sheet.getByRole("button", { name: "Cancel" });
    expect(cancel).toHaveFocus();
    expect(cancel).toHaveClass("default");
    const confirm = sheet.getByRole("button", { name: ALL_SIX });
    expect(confirm).not.toHaveClass("default");
    expect(confirm).toHaveClass("danger");
    expect(sheet.getByText(/cannot be undone/)).toBeInTheDocument();
    expect(sheet.getByText("procly gc --apply")).toBeInTheDocument();
  });

  it("puts Cancel on the right, last and focused, and the button that deletes on its left", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    const dialog = await openSheetWithAll();

    const buttons = Array.from(dialog.querySelectorAll(".actions button"), (button) => button.textContent);
    expect(buttons).toEqual([ALL_SIX, "Cancel"]);
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
  });

  it("closes its result on Escape, and gives the focus back to what opened the sheet", async () => {
    app({ deleting: () => gc });
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    fireEvent.click(await screen.findByRole("button", { name: "Check all" }));
    const opener = deleteButton();
    opener.focus();
    fireEvent.click(opener);
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: ALL_SIX }));
    const result = await screen.findByRole("dialog", { name: /^Deleted/ });

    await act(async () => {
      fireEvent.keyDown(result, { key: "Escape" });
    });

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(deleteButton()).toHaveFocus();
  });

  it("gives the focus to Cancel when the deletion fails", async () => {
    app({ deleting: () => Promise.reject({ kind: "unreachable", message: "no Daemon answers" }) });
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    const dialog = await openSheetWithAll();

    await act(async () => {
      fireEvent.click(within(dialog).getByRole("button", { name: ALL_SIX }));
    });

    expect(within(dialog).getByText("no Daemon answers")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
  });

  it("highlights what Enter does in the Actions panel, first", async () => {
    const calls = app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    await screen.findByRole("heading", { name: "web-login" });
    const looked = (): number => calls.filter((call) => call.command === "list_orphans").length;
    const before = looked();

    await act(() => emit(MENU_CHOICE, "actions"));

    expect(screen.getByRole("option", { selected: true })).toHaveTextContent("Look Again");
    await act(async () => {
      fireEvent.keyDown(screen.getByRole("combobox"), { key: "Enter" });
    });
    expect(looked()).toBe(before + 1);
    expect(screen.getByRole("heading", { name: "Orphans", level: 2 })).toBeInTheDocument();
  });

  it("asks a question as its title, with how many Orphans are checked", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    await openSheetWithAll();

    expect(screen.getByRole("dialog", { name: "Delete 6 Orphans?" })).toBeInTheDocument();
  });

  it("names the data lost first, above the effects", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    const dialog = await openSheetWithAll();

    const callout = dialog.querySelector(".callout")!;
    expect(callout).toHaveTextContent(
      "Deletes the database web__web_login, the anonymous volumes of the Isolated container cache of web-login and the volume web-web_login_data. Their data is lost.",
    );
    const effects = within(dialog).getByRole("list", { name: "What it deletes" });
    expect(callout.compareDocumentPosition(effects) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("speaks of one database in the singular", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    fireEvent.click(await screen.findByRole("checkbox", { name: /db\.dev/ }));

    fireEvent.click(deleteButton());

    expect((await screen.findByRole("dialog")).querySelector(".callout")).toHaveTextContent(
      "Deletes the database web__web_login. Its data is lost.",
    );
  });

  it("says the data of an Isolated container alone is lost, its volumes being several", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    fireEvent.click(await screen.findByRole("checkbox", { name: /Isolated container/ }));

    fireEvent.click(deleteButton());

    expect((await screen.findByRole("dialog")).querySelector(".callout")).toHaveTextContent(
      "Deletes the anonymous volumes of the Isolated container cache of web-login. Their data is lost.",
    );
  });

  it("names in the sheet itself each Orphan it deletes, its Worktree and the data it drops", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    const sheet = within(await openSheetWithAll());

    const effects = sheet.getByRole("list", { name: "What it deletes" }).querySelectorAll("li");
    expect([...effects].map((effect) => effect.textContent)).toEqual([
      "Lease web.http, port 24081 from web-loginReturns port 24081 to the Range, and removes its Portless alias if it has one.",
      "Logical resource db.dev from web-loginDrops web__web_login in its postgres container, with the data in it.",
      "Output directory from web-loginDeletes /p/state/output/web_login-5c2e0d6b8a41f7e3, the output files of its Services.",
      "Isolated container cache from web-loginRemoves the Isolated container of cache (compose project web-web_login, service redis) and its anonymous volumes.",
      "Volume web-web_login_data from web-loginRemoves the volume web-web_login_data of compose project web-web_login, with the data in it.",
      "Lease api.http, port 24090 from web-searchReturns port 24090 to the Range, and removes its Portless alias if it has one.",
    ]);
    expect([...effects].map((effect) => effect.classList.contains("loss"))).toEqual([
      false,
      true,
      false,
      true,
      true,
      false,
    ]);
    expect(sheet.getByText("This cannot be undone.")).toHaveClass("loss");
    // The sheet says it all, it never sends the developer to the screen behind it.
    expect(sheet.queryByText(/on the screen/)).not.toBeInTheDocument();
  });

  it("draws no red line in a sheet whose Orphans drop no data", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    await screen.findByRole("checkbox", { name: /db\.dev/ });

    fireEvent.click(deleteButton());

    const dialog = await screen.findByRole("dialog");
    expect(dialog.querySelector(".loss")).toBeNull();
    expect(dialog.querySelector(".callout")).toBeNull();
    expect(within(dialog).getByText("This cannot be undone.")).toBeInTheDocument();
    const effects = within(dialog).getByRole("list", { name: "What it deletes" }).querySelectorAll("li");
    expect(effects).toHaveLength(3);
  });

  it("heads each group as Removed with its count, and says under the list what makes an Orphan", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    const login = await screen.findByRole("region", { name: "web-login" });
    expect(login.querySelector(".orphan-head")?.textContent).toBe("web-loginRemoved5 Orphans");
    expect(
      screen.getByRole("region", { name: "web-search" }).querySelector(".orphan-head")?.textContent,
    ).toBe("web-searchRemoved1 Orphan");
    expect(
      screen.getByText(
        "Procly finds an Orphan when Git no longer lists its Worktree and no Pinned branch holds it. Nothing is deleted until you confirm.",
      ),
    ).toBeInTheDocument();
  });

  it("draws an icon of its kind on each Orphan", async () => {
    app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    const login = within(await screen.findByRole("region", { name: "web-login" }));
    expect(
      login.getAllByRole("listitem").map((row) => row.querySelector("svg")?.getAttribute("data-icon")),
    ).toEqual(["lease", "database", "folder", "container", "volume"]);
  });

  it("holds the place of the list with skeleton rows while it first looks", async () => {
    app({ listing: () => new Promise(() => undefined) });
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    expect(screen.getByText("Looking for Orphans…")).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "Orphans" }).querySelectorAll(".skel")).toHaveLength(6);
  });

  it("sends in `only` exactly the checked Orphans, proven over the command", async () => {
    const calls = app({ deleting: () => ({ ...recordedGc, applied: true }) });
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    fireEvent.click(await screen.findByRole("checkbox", { name: /db\.dev/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /api\.http/ }));

    fireEvent.click(deleteButton());
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: /^Delete/ }));

    const [webLease, database, output] = orphansOf(gc);
    await waitFor(() => {
      expect(sentTo(calls)).toEqual([{ only: [webLease, database, output] }]);
    });
  });

  it("sends nothing when cancelled", async () => {
    const calls = app({ deleting: () => ({ ...recordedGc, applied: true }) });
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    const dialog = await openSheetWithAll();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(sentTo(calls)).toEqual([]);
  });

  it("deletes what the sheet showed, though the Orphans were looked for again since it opened", async () => {
    let listing: unknown = gc;
    const calls = app({ listing: () => listing, deleting: () => ({ ...recordedGc, applied: true }) });
    const orphans = createOrphanScanStore();
    render(<App store={createDaemonStore()} orphans={orphans} />);
    await openOrphans();
    const dialog = await openSheetWithAll();

    listing = { ...recordedGc, orphans: orphansOf(gc).slice(0, 1) };
    await act(() => orphans.run());
    fireEvent.click(within(dialog).getByRole("button", { name: ALL_SIX }));

    await waitFor(() => {
      expect(sentTo(calls)).toEqual([{ only: orphansOf(gc) }]);
    });
  });

  it("holds the button on Deleting… while the Daemon works", async () => {
    app({ deleting: () => new Promise(() => undefined) });
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    const dialog = await openSheetWithAll();

    fireEvent.click(within(dialog).getByRole("button", { name: ALL_SIX }));

    expect(within(dialog).getByRole("button", { name: "Deleting…" })).toBeDisabled();
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toBeDisabled();
  });

  it("titles the result with how many Orphans were deleted, and lists those that were not with their reason", async () => {
    const orphans = orphansOf(gc).map((orphan, index) =>
      index === 1
        ? { ...orphan, error: "no longer an Orphan" }
        : index === 2
          ? { ...orphan, error: "cannot remove the directory: Permission denied" }
          : { ...orphan, deleted: true },
    );
    app({ deleting: () => ({ ...recordedGc, applied: true, orphans }) });
    render(<App store={createDaemonStore()} />);
    await openOrphans();

    fireEvent.click(within(await openSheetWithAll()).getByRole("button", { name: ALL_SIX }));

    const result = within(await screen.findByRole("dialog", { name: "Deleted 4 Orphans" }));
    const items = result.getAllByRole("listitem");
    expect(items).toHaveLength(6);
    expect(items[0]).toHaveTextContent("Deleted");
    expect(items[0]).not.toHaveTextContent("Not deleted");
    expect(items[1]).toHaveTextContent("Not deleted");
    expect(items[1]).toHaveTextContent("no longer an Orphan");
    expect(items[2]).toHaveTextContent("Not deleted");
    expect(items[2]).toHaveTextContent("Permission denied");
    expect(result.getByRole("button", { name: "Done" })).toHaveClass("default");
    expect(result.queryByText(/kept, unchecked/)).not.toBeInTheDocument();
  });

  it("says in the result how many Orphans were left unchecked", async () => {
    const [webLease] = orphansOf(gc);
    app({ deleting: () => ({ ...recordedGc, applied: true, orphans: [{ ...webLease, deleted: true }] }) });
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    fireEvent.click(await screen.findByRole("checkbox", { name: /api\.http/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /Output directory/ }));

    fireEvent.click(deleteButton());
    fireEvent.click(
      within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete 1 Lease" }),
    );

    const result = within(await screen.findByRole("dialog", { name: "Deleted 1 Orphan" }));
    expect(result.getByText("5 Orphans kept, unchecked")).toBeInTheDocument();
  });

  it("looks again after the result is closed, and keeps unchecked only what was not sent", async () => {
    const calls = app({ deleting: () => ({ ...recordedGc, applied: true }) });
    render(<App store={createDaemonStore()} />);
    await waitFor(() => {
      expect(calls.filter((call) => call.command === "list_orphans")).toHaveLength(1);
    });
    await openOrphans();
    fireEvent.click(await screen.findByRole("checkbox", { name: /db\.dev/ }));
    fireEvent.click(screen.getByRole("checkbox", { name: /api\.http/ }));
    fireEvent.click(deleteButton());
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: /^Delete/ }));

    fireEvent.click(
      await within(await screen.findByRole("dialog", { name: /^Deleted/ })).findByRole("button", {
        name: "Done",
      }),
    );

    await waitFor(() => {
      expect(calls.filter((call) => call.command === "list_orphans")).toHaveLength(3);
    });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    // The database was sent and is still listed: it is back to unchecked, never checked for the next deletion.
    expect(screen.getByRole("checkbox", { name: /db\.dev/ })).not.toBeChecked();
    expect(screen.getByRole("checkbox", { name: /api\.http/ })).not.toBeChecked();
  });

  /** The Orphans screen once its list is there, and the number of dry runs sent so far. */
  async function screenToTypeOn() {
    const calls = app();
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    await screen.findByRole("region", { name: "web-login" });
    return { calls, scans: () => calls.filter((call) => call.command === "list_orphans").length };
  }

  it("looks again on Enter, from the window as from a checkbox, and opens no sheet", async () => {
    const { scans } = await screenToTypeOn();
    const before = scans();

    fireEvent.keyDown(document.body, { key: "Enter" });
    expect(scans()).toBe(before + 1);

    fireEvent.keyDown(screen.getByRole("checkbox", { name: /db\.dev/ }), { key: "Enter" });
    expect(scans()).toBe(before + 2);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("never opens the sheet by Enter on the button that deletes, and looks again instead", async () => {
    const { scans } = await screenToTypeOn();
    const before = scans();

    // `false` is a prevented default, so the button is not pressed: jsdom presses no button on Enter by itself.
    expect(fireEvent.keyDown(deleteButton(), { key: "Enter" })).toBe(false);

    expect(scans()).toBe(before + 1);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it.each([
    ["⌘", { metaKey: true }],
    ["Ctrl", { ctrlKey: true }],
    ["⇧", { shiftKey: true }],
    ["⌥", { altKey: true }],
    ["a held", { repeat: true }],
  ])("neither presses the button that deletes nor looks again on %s Enter", async (_, held) => {
    const { scans } = await screenToTypeOn();
    const before = scans();

    expect(fireEvent.keyDown(deleteButton(), { key: "Enter", ...held })).toBe(false);

    expect(scans()).toBe(before);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("leaves Enter to any other button", async () => {
    const { scans } = await screenToTypeOn();
    const before = scans();

    expect(fireEvent.keyDown(screen.getByRole("button", { name: "Check all" }), { key: "Enter" })).toBe(true);
    expect(fireEvent.keyDown(screen.getByRole("button", { name: /^Settings/ }), { key: "Enter" })).toBe(true);

    expect(scans()).toBe(before);
  });

  it.each(["<input>", "<textarea></textarea>", "<select></select>", '<a href="#top">Top</a>'])(
    "leaves Enter to %s",
    async (markup) => {
      const { scans } = await screenToTypeOn();
      const before = scans();
      const holder = document.body.appendChild(document.createElement("div"));
      holder.innerHTML = markup;

      expect(fireEvent.keyDown(holder.firstElementChild!, { key: "Enter" })).toBe(true);

      expect(scans()).toBe(before);
      holder.remove();
    },
  );

  it.each([
    ["⌘⌫", { metaKey: true }],
    ["Ctrl ⌫", { ctrlKey: true }],
  ])("opens the sheet on %s, from the window as from a checkbox", async (_, held) => {
    await screenToTypeOn();

    fireEvent.keyDown(screen.getByRole("checkbox", { name: /db\.dev/ }), { key: "Backspace", ...held });

    expect(screen.getByRole("dialog", { name: "Delete 3 Orphans?" })).toBeInTheDocument();
  });

  it("opens no sheet on a Backspace alone, in a text field, or while nothing is checked", async () => {
    await screenToTypeOn();
    const field = document.body.appendChild(document.createElement("input"));

    fireEvent.keyDown(document.body, { key: "Backspace" });
    fireEvent.keyDown(field, { key: "Backspace", metaKey: true });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    field.remove();

    fireEvent.click(screen.getByRole("button", { name: "Check all" }));
    fireEvent.click(screen.getByRole("button", { name: "Uncheck all" }));
    fireEvent.keyDown(document.body, { key: "Backspace", metaKey: true });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("answers neither Enter nor ⌘⌫ while the sheet is open", async () => {
    const { scans } = await screenToTypeOn();
    fireEvent.keyDown(document.body, { key: "Backspace", metaKey: true });
    const before = scans();

    fireEvent.keyDown(document.body, { key: "Enter" });
    fireEvent.click(screen.getByRole("checkbox", { name: /db\.dev/ }));
    fireEvent.keyDown(document.body, { key: "Backspace", metaKey: true });

    expect(scans()).toBe(before);
    expect(screen.getByRole("dialog", { name: "Delete 3 Orphans?" })).toBeInTheDocument();
  });

  it("stops listening to the keys once the screen is left", async () => {
    const { scans } = await screenToTypeOn();
    fireEvent.click(screen.getByRole("button", { name: /^Settings/ }));
    const before = scans();

    fireEvent.keyDown(document.body, { key: "Enter" });

    expect(scans()).toBe(before);
  });

  it("names ⌘⌫ on the button that deletes, without making it a part of its name", async () => {
    await screenToTypeOn();

    expect(deleteButton()).toHaveTextContent("⌘⌫");
    expect(deleteButton()).toHaveAccessibleName("Delete 2 Leases and 1 Output Directory…");
    expect(deleteButton()).toHaveAttribute("aria-keyshortcuts", "Meta+Backspace");
  });

  it("shows the error when the collection fails, and keeps the sheet to try again or cancel", async () => {
    app({ deleting: () => Promise.reject({ kind: "unreachable", message: "no Daemon answers" }) });
    render(<App store={createDaemonStore()} />);
    await openOrphans();
    const dialog = await openSheetWithAll();

    fireEvent.click(within(dialog).getByRole("button", { name: ALL_SIX }));

    const sheet = within(await screen.findByRole("dialog"));
    expect(await sheet.findByText("no Daemon answers")).toHaveAttribute("role", "alert");
    expect(sheet.getByRole("button", { name: "Cancel" })).toBeEnabled();
    expect(sheet.getByRole("button", { name: ALL_SIX })).toBeEnabled();
  });
});

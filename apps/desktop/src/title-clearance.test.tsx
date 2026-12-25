import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "./App";
import { createDaemonStore, type Update } from "./daemon";
import recorded from "./fixtures/status-tiles.json";
import type { Response } from "./protocol/Response";
import { TitleBar } from "./TitleBar";

/**
 * The title line sticks over the top of its pane, so what the pane scrolls to has to stop under it, whatever height the
 * line takes. jsdom lays nothing out and has no `ResizeObserver`: the height is set by hand and the observer is played.
 */
let height = 0;
let observers: { line: Element; follow: () => void }[] = [];
const scrolled: [Element, unknown][] = [];

beforeEach(() => {
  height = 88;
  observers = [];
  scrolled.length = 0;
  vi.stubGlobal(
    "ResizeObserver",
    class {
      follow: () => void;
      constructor(follow: () => void) {
        this.follow = follow;
      }
      observe(line: Element) {
        observers.push({ line, follow: this.follow });
      }
      disconnect() {
        observers = observers.filter((each) => each.follow !== this.follow);
      }
    },
  );
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
    configurable: true,
    get(this: HTMLElement) {
      return this.classList.contains("title-bar") ? height : 0;
    },
  });
  Object.defineProperty(Element.prototype, "scrollIntoView", {
    configurable: true,
    value(this: Element, options: unknown) {
      scrolled.push([this, options]);
    },
  });
});

afterEach(() => {
  cleanup();
  clearMocks();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(HTMLElement.prototype, "offsetHeight");
  Reflect.deleteProperty(Element.prototype, "scrollIntoView");
});

async function open(): Promise<HTMLElement> {
  const update: Update = {
    at_ms: Date.UTC(2026, 10, 5, 19, 35, 0),
    response: recorded as Response,
    needs_you: [],
    seen: [],
  };
  mockIPC((command) => (command === "last_update" ? update : new Promise<void>(() => undefined)), {
    shouldMockEvents: true,
  });
  render(<App store={createDaemonStore()} />);
  const center = screen.getByRole("main");
  await within(center).findByRole("heading", { name: "Overview", level: 2 });
  return center;
}

async function openWorktree(): Promise<HTMLElement> {
  const center = await open();
  const [entry] = screen.getAllByRole("button", { name: /^web, Main worktree/ });
  fireEvent.click(entry as HTMLElement);
  await within(center).findByRole("heading", { name: "web", level: 2 });
  return center;
}

/** What a change of the height of the title line on show makes the engine do. */
function resize(to: number): void {
  height = to;
  act(() => {
    for (const { follow } of observers) {
      follow();
    }
  });
}

describe.each([
  ["Overview", open],
  ["Worktree", openWorktree],
])("the title line of the %s", (_name, show) => {
  it("keeps what the center scrolls to under it, at the height it has and at the one it takes", async () => {
    const center = await show();

    expect(center.style.scrollPaddingTop).toBe("96px");
    // The strip of Output tabs watches its own width, in the drawer, outside the pane.
    expect(observers.map(({ line }) => line).filter((line) => center.contains(line))).toEqual([
      center.querySelector(".title-bar"),
    ]);

    resize(124);

    expect(center.style.scrollPaddingTop).toBe("132px");
  });
});

describe("a title line that leaves its pane", () => {
  it("leaves no padding behind, nor a watch on it", () => {
    const pane = (title: boolean) => (
      <main className="pane">{title ? <TitleBar title="Screen" /> : null}</main>
    );
    const { rerender } = render(pane(true));
    expect(screen.getByRole("main").style.scrollPaddingTop).toBe("96px");

    rerender(pane(false));

    expect(screen.getByRole("main").style.scrollPaddingTop).toBe("");
    expect(observers).toEqual([]);
  });
});

describe("a tile the arrow keys move to", () => {
  it("is brought into view whole, the pills under its button included", async () => {
    const center = await openWorktree();
    const tiles = [...center.querySelectorAll<HTMLButtonElement>(".tile-select")];
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
      return new DOMRect(tiles.indexOf(this as HTMLButtonElement) * 200, 0, 190, 60);
    });
    const [first, second] = tiles as [HTMLButtonElement, HTMLButtonElement];
    first.focus();

    fireEvent.keyDown(first, { key: "ArrowRight" });

    expect(document.activeElement).toBe(second);
    expect(scrolled).toEqual([[second.closest("li"), { block: "nearest" }]]);
    vi.restoreAllMocks();
  });
});

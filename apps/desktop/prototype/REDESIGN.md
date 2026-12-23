# Redesign of the desktop app, mockup E

`redesign-e.html` is the validated mockup of the redesign of the desktop app. Open it in a browser over `file://`: it is one self-contained page, with no network access. The strip above the window jumps to every screen and to its states, and the toggle beside it switches the dark and the light theme. The strip and the shortcut legend under the window are review scaffolding, not product UI.

The data in the mockup is synthetic (`acme-web`, `globex-api`). Where a command or a phrase of the mockup differs from the CLI or from `src/inspect.ts`, the CLI and the code win, and the difference is reported on the ticket.

## How it was reached

1. 3 directions were drawn on the Overview and a Service inspector: A "Command" (search first list and detail, bottom action bar, contextual Actions panel), B "Workbench" (Worktree sidebar with live state, tiles, Output docked at the bottom) and C "Control room" (lanes of Services aligned by name, Lease ledger).
2. B was kept as the base, with the bottom action bar and the contextual Actions panel of A, and declined on the 10 screens (version D).
3. A UX audit of D (heuristics, cognitive load, accessibility in both themes, destructive flows, microcopy) produced 4 major and 14 minor findings. Version E applies them.

## Decisions the mockup encodes

- **The sidebar answers in 2 seconds:** Each Worktree shows its name, its branch, one glyph per item (10 px, a tooltip each, an accessible name listing the states) and a reason line when it needs the developer. A Worktree with a failed check says so there too.
- **One window, one state:** Overview, Worktree, Outside Repositories, Doctor, Orphans and Settings share the sidebar, the title bar and the bottom action bar. The Overview title and its counts sit in the title bar, to leave the room to the tiles.
- **Tiles replace the rows of the center:** A tile shows the glyph, the name, the kind, the port pill, and a last line of facts the Daemon really has: uptime, started at, ended at, never started, the Lease, the Job id or the pid. No activity sparkline, the protocol carries no such series.
- **The Output is a drawer docked at the bottom**, about a third of the window, collapsed when nothing fails. It holds pinned tabs and 1 preview tab that follows the selection. A double click or the pin button pins a tab, an unseen failure pins itself. Its header carries the state phrase, Next and the actions of the item, so there is no right inspector any more.
- **The bottom action bar** is the single home of the Daemon status, on the left, and names on the right what Enter does for the selection ("Restart ↵", "Start ↵" for a Service never started), next to "Actions ⌘K".
- **One palette only:** ⌘K opens a contextual Actions panel anchored at the bottom right: the selection, its Worktree, Procly, then Go to. Ranking prefers word starts, destructive entries need 4 typed characters before they rank first.
- **Typing filters the current screen:** by name, Worktree or port.
- **Selection is a tint plus a left bar**, the lime ring is keyboard focus only. In the light theme the bar is ink, for contrast.
- **Destructive work goes through a sheet whose default is Cancel:** A release that deletes data says so first, in a red callout, and names it on its button ("Release and Delete 1 Database"). Release stays disabled while the sheet reads what it would do. Orphans are checked one by one, those that lose data unchecked by default. Restarting an older Daemon is a red outline button and says that every Service and Job stops and that Jobs do not come back.
- **The Daemon screens** keep one lime action. A Daemon that does not answer first shows a non-blocking banner over the greyed last state, and the blocking screen only once the outage persists.
- **The Doctor prompt for an agent never asks it to kill a process:** For a Foreign process, it asks the agent whether one of its own sessions started it, to stop it the way it started it if so, and to leave it to the developer otherwise. The copy box `kill <pid>` stays in the view of the Foreign process, for the developer.
- **Brand:** The lime `#D7F23C` is the accent of the app (focus, primary action, active marker), used as a highlighter, never as a fill for large areas. Colour still carries state first, and every state keeps its own glyph shape.

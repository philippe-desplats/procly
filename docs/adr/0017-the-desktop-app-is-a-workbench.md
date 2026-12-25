# The desktop app is a workbench: a Worktree sidebar, tiles, a docked Output and one contextual Actions panel

The first shape of the desktop app was 3 panes: a sidebar of Worktrees, a center list of rows, and an inspector on the right that held the state, the actions, the facts and the Output of the picked item. It is correct and accessible, but it reads like a settings panel. The rows are sparse, the inspector splits the width 3 ways so the Output, which is what a developer reads when something broke, gets the narrowest column, and the keyboard reaches the actions only through the native menu. The developer keeps the app open beside several coding agents and glances at it between other things, so the window has to answer "is anything broken, where, and why" in 2 seconds, then let them act from the keyboard.

3 directions were mocked up on the Overview and a Service: a search first list with a detail pane and a bottom action bar, a workbench with a Worktree sidebar, tiles and a docked Output, and a control room of lanes aligned by Service name with a Lease ledger. The workbench was kept, with the bottom action bar and the contextual Actions panel of the first direction, declined on every screen, audited for UX and revised. The validated mockup is `apps/desktop/prototype/redesign-e.html` on the branch `prototype/desktop-redesign`, with `REDESIGN.md` beside it.

- **Layout:** the window keeps its sidebar of Repositories and Worktrees, and drops the right inspector. The center draws tiles, the Output is a drawer docked at the bottom of the center, and a bar spans the bottom of the window.
- **Sidebar:** each Worktree shows its name, its branch, one glyph per Service, Job and Foreign process, and a reason line when it needs the developer, for a failed Service or Job or a Foreign process. A failed check of the Worktree is not a reason yet: the checks of a Worktree run only when Doctor is opened, and how one reaches the sidebar and Needs you is left to #378. Doctor, Orphans and Settings stay in its footer, with named counts.
- **Tiles:** a tile replaces the row of a Service, a Compose service, a Job or a Foreign process. Its last line shows only facts the Daemon reports (uptime, started at, ended at, never started, the Lease, the Job id, the pid). The app draws no activity series, since the protocol carries none.
- **Output drawer:** about 40 percent of the window by default, so that the Output under its header keeps at least the height the right inspector gave it, collapsed when nothing fails, resizable. It holds pinned tabs and 1 preview tab that follows the selection, and an unseen failure pins its own tab. Its header carries what the inspector carried: the state phrase and Next of `src/inspect.ts`, the actions of the item, and its facts.
- **Action bar:** the single home of the Daemon status, on the left, and of what Enter does for the selection, on the right, beside "Actions ⌘K". A Service that never started offers Start, not Restart.
- **Actions panel:** ⌘K opens one panel, contextual to the selection: the item, its Worktree, Procly, then Go to each Worktree. There is no second, global palette. The native menu keeps every action and gains "Actions…" ⌘K and "Show Output" ⌘J, so the bar and the panel stay shortcuts to the menu, not a second contract.
- **Keyboard:** arrows move across the tiles, Enter runs the primary action, typing while a list has the focus filters the current screen by name, Worktree or port, Escape clears or closes.
- **Selection and focus:** a selected item takes a tint and a left bar, the lime ring is the keyboard focus only.
- **Destructive sheets:** Cancel stays the default. A sheet that deletes data names the loss first and on its button, and its confirming button stays disabled while it reads what it would do. Orphans are deleted one by one by checkbox, those that lose data unchecked by default.
- **Daemon screens:** a Daemon that does not answer first shows a banner over the greyed last state, and the blocking screen only once the outage persists. Restarting an older Daemon reads as destructive.
- **Doctor prompt:** the prompt handed to an agent never asks it to stop a process by its pid. For a Foreign process it asks the agent whether one of its own sessions started it, and leaves it to the developer otherwise. The copy box `kill <pid>` stays in the view of the Foreign process, for the developer.
- **Palette:** dark and light follow the system. The lime of the brand becomes the accent of the app (focus, primary action, active marker), replacing the system blue, and stays a highlighter, never a fill for large areas. In the light theme the active marker is ink, for contrast. Colour still carries state first, and every state keeps its own glyph shape.

The app still holds no logic of its own (ADR 0009): the screens render the `Response` documents of the poller, and the actions go through the same commands as before.

## Consequences

- The right inspector, its CSS and the tests that measure its layout go away. What it said moves to the header of the Output drawer, with the same phrases.
- The center lists become tiles, so the tests that read rows through `test-rows` change with them.
- The native menu gains 2 items, read by the tests of its model `BAR`.
- The end-to-end flows that pick an item and read the inspector (`inspector`, `restart`, `foreign`) read the drawer instead.
- A design change that alters the layout is drawn in the mockup first and checked in both themes, as this one was.

# `SIGTERM` to a process group born during a stop

Stopping a Service sends its stop signal, `SIGTERM` unless it declares another, once to each process group of its tree: to the group of the leader, then, once the leader has ended, to the other groups a listing shows at that moment. A group that appears later does not get it. It has until the stop timeout (5 s) to end on its own, then gets `SIGKILL` with whatever is left. Procly keeps it so.

## What it looks like

A task in a process group of its own starts a child in yet another group as it is asked to stop. Measured on `789327e`, from the start of `procly down web` to its end:

| What the child does | Time of `down` | How the child ends |
| --- | --- | --- |
| Serves until it is told to stop | 5.3 s | `SIGKILL` at the stop timeout |
| Cleans up for 2 s, then ends | 2.4 s | on its own, its work done |

## Why this is out of scope

The 2 children look the same to Procly, a process group it had not seen before, and `SIGTERM` helps one by hurting the other. Sent as soon as a later listing shows the group, it would save the first about 4.5 s, and cut the second in the middle of its cleanup. Between a `down` that takes 5 s and a cleanup that is lost, the slow `down` is the one a person recovers from.

The signal would not end the wait for good either. A child born in a group that was already signalled, which is what a plain `fork` gives, takes the same 5.3 s, and that group must not get a second `SIGTERM`: tools such as turbo or Next take a second signal as a force quit.

No real dev server is known to start a process group as it stops. The case was found by review and reproduced with a script written for it. A tool that does it in practice, with the time its users wait, would be a reason to look at this again.

## What stays true

- Nothing of the tree survives the stop, a group born during it included, within the limits `docs/rules/processes.md` lists.
- A child the leader itself starts in a new group just before it ends is in the listing taken then, so it does get the one `SIGTERM`.
- A `down` that killed such a child at the stop timeout says so, since #231.

## Prior requests

- #258: "A process group born during a stop gets no SIGTERM and is killed only at the stop timeout"

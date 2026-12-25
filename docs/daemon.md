# The Daemon across crashes and sessions

The first `procly` command that needs the Daemon starts it on demand, which `procly init` and the Guard on a command it does not recognize do not, and the Daemon keeps running until it is stopped. This page tells what happens when it crashes, and how to have it start with your session instead.

## The environment of the Daemon

The Daemon serves every session and outlives the command that started it, so it keeps only what it uses of the environment of that command: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `TMPDIR`, `LANG`, `TZ`, `SSH_AUTH_SOCK`, and the variables that start with `PROCLY_`, `XDG_`, `LC_`, `DOCKER_`, `COMPOSE_` or `PORTLESS_`. A Service, a Job or a `docker compose` still runs in the whole environment of the command that asked for it.

Up to v0.5.3 the Daemon kept that environment whole. Tools that run coding agents may mark the processes of a session with a variable and kill whatever carries it when the session ends, as Orca does with `ORCA_PROVIDER_TREE`. The Daemon was then killed with the session that happened to start it, and the Services of every Repository ended with it. A Daemon left running by one of these versions still carries the mark: run `procly daemon stop` once after the upgrade, from any shell.

`procly daemon`, run by hand in the foreground, keeps the environment of its shell. The Daemon of the [Session unit](#starting-the-daemon-with-your-session) gets its own from the session manager.

## After a crash

Every Service runs in a session of its own, with a process group of the same id, so it outlives a Daemon killed by a crash or by `SIGKILL`. Everything the Service starts belongs to that session, whatever process group a tool puts it in and whoever adopts it once its parent ended: a task that moved to a group of its own, as those of `turbo run dev` do, is part of the Service. The Daemon that started the Service waits for its leader without reaping it: once the leader ended it stays a zombie that keeps its pid and the id of its session until the whole tree is gone or killed, so that no unrelated process can take them while the tree is looked for, and a process that a member started as it was asked to stop is found too. The Daemon that re-attached the Service after a restart cannot hold its leader, so it finds the tree through the id of the session only while a listing shows the leader running with the start time it recorded. After the leader ended it keeps the processes it already knew, by pid and start time, and what they started since as long as one of them is left, and a process started as a member ended, before the next listing, is not found. A session that has been empty is never taken in again, the system may have given its id to an unrelated process. The leader's process group is the exception when the Daemon found its leader running with its recorded start time and cannot list the processes once the leader ended, whether no listing had shown the tree yet or one showed it before the list turned unreadable: it is the Service's to stop even after the leader ended, with the window that an unrelated process took the id of the emptied group. Only a listing that shows the leader gone ends this exception, and a leader recorded by an older Daemon without its start time never gets it. A Service it started itself has no such window, even without a process list: it holds the leader unreaped, and sends `SIGKILL` to the group of the ended leader at once, without waiting for the other members of the group to stop on their own, since it cannot see them go. A process that calls `setsid` leaves the session and the Service, as a daemon meant to outlive it does, and is left running when the Service stops, with its port, and `procly status` shows it as a Foreign process. The leader is a session leader, so it can no longer call `setpgid` on itself, the call fails with `EPERM`. A Service that a Daemon of an older version started leads a process group only, and is followed by that group. So is a Service whose leader ended while no Daemon ran, which the next Daemon sweeps by the process group in its record. A task that runs in a process group of its own is not stopped with either of them. While the Daemon cannot list the processes of the system, it stops a Service through the process group of its leader alone, and a task in a group of its own is left running. The Daemon records each running Service in `services.json`, in its state directory, with the process group and the start time of its leader. The next Daemon compares these records with the processes it finds before it answers any `up`, `down` or `status`, so that no Service ever runs twice:

| Found | What the new Daemon does | `procly status` |
| --- | --- | --- |
| The leader still runs, with the recorded start time, and its tree listens on its Lease | Re-attaches it: `up` answers `reused` and `down` stops it | `service web healthy http://localhost:24000 port 24000, re-attached after a restart of the Daemon` |
| The leader still runs, with the recorded start time, something answers on its Lease, and the Daemon cannot list the processes to tell what | Keeps the Service as it was and signals nothing, the Daemon log says it could not list the processes, and `up` answers `reused` with a warning that the Daemon cannot tell what listens, on stderr, in the `warnings` of `up --json` and in the result of the MCP tool. A listener in a group of its own may show as a Foreign process until the processes can be listed. As soon as they can, within a second or at the next `up`, the Service is judged like any other: it stays if its tree listens on its Lease, and is stopped like the next row if not, the process holding the port being left alone. If the leader ends before any listing has shown it running, or after one did while the processes cannot be listed again, its process group, which the Daemon found it leading when it re-attached the Service, is still the Service's and is stopped, but its session is not taken in: a listener in a group of its own keeps its port and shows as a Foreign process. The one window left is a stranger that took the id of that group once all its members had ended | `service web healthy http://localhost:24000 port 24000, re-attached after a restart of the Daemon`, then as the judgement says |
| The leader still runs but its tree no longer listens on its Lease | Stops its tree | `service web ended: no longer listened on its Lease, port 24000, when the Daemon restarted, its process group was stopped` |
| The leader ended, but members of its group remain, such as a dev process forked by a shell | Stops them, they are orphans that would keep holding the Lease | `service web ended: its leader ended while no Daemon ran, the rest of process group 4242 held port 24000 of its Lease and was stopped` |
| Nothing of the group remains, or its pid now belongs to another process | Leaves the other process alone and forgets the Service | `service web ended: exit code unknown, a previous Daemon started it` |

The Daemon log names every Service it re-attached or stopped this way, with its process group and the port it held. In each case the Lease stays the same, so the next `up` of a Service that ended starts it again on the same port.

A re-attached Service is not a child of the new Daemon, which brings 3 limits:

- Its output is kept, without the restart showing in it. A Service writes into a pipe read by a writer of its own, `procly output-file`, which outlives the Daemon and appends to an output file in the output directory of its Worktree, under the `output` directory of the state directory. The next Daemon reads that file, so `procly logs` shows what the Service printed before, during and after the restart. While no Daemon runs, the writer keeps the file bounded: once it holds 4 MiB, it moves the last MiB, as much as the output buffer of a Service holds, into a `.prev` file next to it and empties the file. A Service printing with no Daemon running therefore takes at most about 5 MiB of disk, its most recent output, and what it printed before that is dropped. A running Daemon empties the file the same way at 1 MiB, once it has read it.
- Its exit code is unknown when it ends, and it is not restarted: its next `up` starts it again.
- It is stopped like any other Service, with the [signal](configuration.md#how-a-service-is-stopped) it was started with then `SIGKILL`, but the Daemon looks at it every 100 ms rather than waiting for it.

A Service still starting when the Daemon crashed is re-attached only if it already listens on its Lease. Otherwise its process group is stopped, and its next `up` starts it again.

A `services.json` that cannot be read fails `up`, `down` and `status` with exit code 125 and its path, rather than starting Services that may still run. Fix or remove the file, the Services it recorded are then no longer known to Procly.

## Containers after a crash or a restart

The containers of Compose services outlive the Daemon too, whether it crashed or exited cleanly. The Daemon records each container it started or adopted in `containers.json`, in its state directory: the Repository, the compose project and service, the Worktrees that need it, and the end of its Grace period when one runs. The next Daemon compares these records with the containers Docker runs before it answers any `up`, `down`, `status` or `eject`:

| Found | What the new Daemon does |
| --- | --- |
| The container runs with the compose labels of its project and service | Re-attaches it with the Worktrees that need it: `up` answers `reused`, `down` tells how many other Worktrees still need it, `status` does not list it as foreign and `eject` stops it |
| It runs and its Grace period ended while no Daemon ran | Stops it before answering, never removes it, and keeps its volumes |
| It runs and its Grace period has not ended | Stops it at the end recorded by the previous Daemon, unless a Worktree needs it again before |
| It no longer runs, or runs without the labels of its compose service | Forgets it and never stops it, it is no longer the container Procly started |
| Docker does not answer | Re-attaches it as recorded, so that its counts are not lost while the engine is down |

A Worktree whose directory no longer exists, removed without `procly down`, stops counting when the Daemon reconciles and whenever `procly down` reads the count. A container no Worktree needs anymore then enters its Grace period.

Once it has reconciled them, the Daemon applies the [Retention policy](configuration.md#retention-policy) of the Isolated containers whose Worktree git no longer lists. A deletion a previous Daemon was waiting for is recorded in `isolated.json`, and runs when it is due, at once if it already is.

Only what `docker compose` needs to reach the engine is recorded with a container: `PATH`, `HOME`, the `DOCKER_*` and `COMPOSE_*` variables, and the variables Procly injected. The rest of the environment of the command that started it is never written to disk.

A `containers.json` that cannot be read fails `up`, `down`, `status` and `eject` with exit code 125 and its path, as `services.json` does. Fix or remove the file, the containers it recorded are then no longer counted by Procly, and a `procly up` adopts a container still running with the labels of its compose service.

## Starting the Daemon with your session

```console
$ procly unit install
installed /Users/dev/Library/LaunchAgents/io.github.philippe-desplats.procly.plist
$ procly unit inspect
unit /Users/dev/Library/LaunchAgents/io.github.philippe-desplats.procly.plist
installed yes
starts with the session yes
daemon running yes
$ procly unit remove
removed /Users/dev/Library/LaunchAgents/io.github.philippe-desplats.procly.plist
```

The Session unit is a launchd agent on macOS, loaded with `launchctl bootstrap`, and a systemd user unit at `~/.config/systemd/user/procly.service` on Linux, enabled with `systemctl --user enable --now`. It runs the `procly` executable that installed it, with the state directory, the settings directory and the `PATH` of the shell it was installed from, and writes to the same `daemon.log`. Install it again after moving the executable or one of these directories.

The session manager restarts the Daemon only when it fails, so a Daemon already started on demand keeps serving, and leaves the Services running when the Daemon crashes, so that the restarted one re-attaches them.

Installing the unit again on macOS unloads it first, which stops the Daemon it started and its Services. On Linux the running Daemon keeps going, and the new unit applies from its next start.

`procly unit remove` stops the Daemon the unit started, which stops its Services, and the next command starts a Daemon on demand again.

With `--json`, the 3 commands print the `path` of the unit and their result: `installed` for `unit install`, `installed`, `starts_with_session` and `daemon_running` for `unit inspect`, and `removed` for `unit remove`, which is `false` when no unit was installed. See [JSON output](json.md).

```console
$ procly unit install --json
{"schema_version":1,"path":"/home/me/Library/LaunchAgents/io.github.philippe-desplats.procly.plist","installed":true}
$ procly unit inspect --json
{"schema_version":1,"path":"/home/me/Library/LaunchAgents/io.github.philippe-desplats.procly.plist","installed":true,"starts_with_session":true,"daemon_running":true}
$ procly unit remove --json
{"schema_version":1,"path":"/home/me/Library/LaunchAgents/io.github.philippe-desplats.procly.plist","removed":true}
```

## Stopping the Daemon

```console
$ procly daemon stop
procly: Daemon (pid 4242) stopped
$ procly daemon stop
procly: no Daemon running
```

`procly daemon stop` sends `SIGTERM` to the Daemon, which stops its Jobs and its Services before it exits, and waits until its socket has gone and nothing holds the lock of the state directory any more. The next command then starts a new Daemon, which is what an upgrade needs: it is the remedy [`procly doctor`](doctor.md) offers for a Daemon of another version of Procly.

The command never speaks the protocol, so it stops a Daemon of any version, which would refuse every request of this one. Whether a Daemon runs is read from the lock it holds on its state directory, not from the pid file alone, since the pid of a Daemon that crashed may now belong to another process. A pid file left behind by a crash counts as no Daemon, and the command signals nobody.

The Daemon stops its Services in parallel, so the command waits at most 10 s, twice the 5 s the Daemon gives a process to stop. Past that it exits with 125 and `the Daemon (pid <pid>) did not stop within 10 s` on stderr, prints no document, and never sends `SIGKILL`: what holds the Daemon is yours to look at. It stops no Compose container, as the Daemon does not on exit, see [Containers after a crash or a restart](#containers-after-a-crash-or-a-restart).

With `--json` it prints the `outcome` and the `pid` it signalled, plus the time it waited for a Daemon it stopped. See [JSON output](json.md).

```console
$ procly daemon stop --json
{"schema_version":1,"outcome":"stopped","pid":4242,"waited_ms":5310}
$ procly daemon stop --json
{"schema_version":1,"outcome":"not_running","pid":null}
```

### What a stop ended

A Daemon told to stop, by `procly daemon stop`, the restart of the desktop app or the session manager, first writes the Services and Jobs it is about to end to `ended.json` in its state directory, by Worktree. The next Daemon reports them, so that an agent whose dev server is gone reads why, and what to run:

```console
$ procly status
repository /home/me/app/.git
  worktree app (main) /home/me/app on main
    service web stopped
    service worker stopped
    no jobs
    Ended by the last Daemon stop
      service web
      service worker
      job 3f9a1c2e interrupted: bun test
      start again with (cd /home/me/app && procly up web && procly up worker)
      forget this list with procly status --dismiss-ended
```

Procly starts none of them on its own. A Service leaves the list once it is started again, whoever starts it, a covered Service also when its Group starts. A Group and a Service it covers are never listed together, since the Group could not start over it: when a Service of a listed Group starts on its own, the other Services the Group covered take its place in the list, unless they run. The Daemon goes by what the Group covered when it ran, so a `covers` edited in `procly.toml` between 2 stops can still leave a Group listed with a Service it now covers. The whole list of a Worktree goes with `procly status --dismiss-ended`, run in that Worktree, with Dismiss in the desktop app, or with its [Worktree release](worktree-release.md). What is left stays listed across the next stops of the Daemon.

- A Service that had already ended, or that a `procly down` was stopping, is not listed, nor is a Compose service, whose container [keeps running](#containers-after-a-crash-or-a-restart).
- A Job is listed as interrupted, with its command. Running the same command again starts another Job and does not take it off the list. A Job started outside any Repository has no Worktree to be listed under, and is left out.
- A Daemon that crashed or was killed writes no record, since its Services [outlive it](#after-a-crash).
- A Worktree whose directory is gone is not reported, and the next stop of the Daemon drops its list.
- The record holds the names of the Services and the command lines of the Jobs, never an environment. It is readable by your user only.

`procly status --json` carries the list, see [JSON output](json.md#what-the-last-daemon-stop-ended). The desktop app shows it in Needs you and on the Worktree, with the command to copy: it does not start the Services itself, since the environment they ran in went with the Daemon that held it. An `ended.json` that cannot be read costs the list and nothing else: `status` answers without it, and [`procly doctor`](doctor.md#the-checks) names the file. Nothing is written over it, so `status --dismiss-ended` fails with exit code 125 and its path, and a stop records nothing, until it is fixed or removed.

## Foreign processes

`procly status` lists under each Worktree what runs in it without Procly having started it, so that an agent that bypassed Procly shows up:

- a process listening on TCP whose working directory is in the Worktree, outside the process groups of the Services and Jobs of Procly, as `foreign process <pid> <command> port <port>`
- a running container of a compose project whose directory is in the Worktree, unless Procly started or adopted it, as `foreign container <name> (compose project <project>, service <service>) port <port>`

A process that listens only on Leases its Worktree declares `foreign`, such as a test runner, is expected there and left out, see [A port for a test runner](configuration.md#a-port-for-a-test-runner).

A process is named by its program, the file name of its first argument (`argv[0]`), the name it was run by: `claude` for a CLI installed as a file named after its version and run through a link of its own name, where the executable file would name it `2.1.322`. When its first argument cannot be read, or holds whitespace, it is named by its executable file as `lsof` prints it: a first argument with whitespace is a title the process gave itself, such as Puma's `puma 6.4.0 (tcp://127.0.0.1:3000) [myapp]`, a `$0` set in Perl or Ruby, or the `next-server (v15.1.0)` of a Next.js server, which then shows as `node` on macOS, and such a title may hold the rest of its command line. On Linux, `lsof` prints the name the kernel keeps for a process, which a process that renames itself may set to the first 15 characters of its title. Only that name is shown, never the rest of its command line, which can carry secrets. The same name is the `command` of the JSON, and the one `procly doctor`, the held port diagnostic of `procly up` and the warning below give.

`procly status --json` carries them in the `foreign` list of each Worktree that has some, with a `kind` of `process` or `container`, and leaves the list out of a Worktree that has none. Processes are found with `lsof`, which on macOS sees only the processes of your user, and containers with `docker ps`. Without `lsof` or a running Docker engine, the list is empty. Procly never stops a Foreign process, see [Containers started outside Procly](configuration.md#containers-started-outside-procly) for the ones in the way of a Compose service.

When `procly up` or `procly restart` starts a Process service while a Foreign process listens from the [directory of that Service](configuration.md#the-directory-of-a-service), a second dev server of the same package being the usual case, the answer for that Service warns of it. The Service is still started and the exit code stays 0, since a process listening from the same directory, such as a Storybook next to `next dev`, does not always stop the Service:

```console
$ procly up web
procly: warning: foreign process 63430 node port 3001 listens from the directory web runs in, started outside Procly: web may fail against it, stop it with `kill 63430` or see `procly status`
web started http://localhost:24005 port 24005
```

The warning is one `procly: warning:` line on stderr, and with `--json` an entry of the `warnings` of that Service, which the MCP `up` tool returns too. A Foreign process in another directory of the Worktree gives none, nor does one expected on a Lease declared `foreign`, nor does a Service that is reused, nor does the command that runs `procly up` or any process it descends from, such as the coding agent that ran it, which would otherwise be told to stop itself. The Daemon reads the system when it starts the Service, as the held port diagnostic does, rather than from what `status` last found, and without `lsof` there is no warning and `up` goes on.

`procly status` answers from what the Daemon last found, so that it never runs `lsof` and `docker ps` on every call: a Foreign process shows up at most 2 s after it starts listening, and leaves the list at most 2 s after it ends. The same goes for a container. While `status` is asked, the Daemon looks again every second, and it stops looking 3 s after the last `status`, so a `status` asked after about 5 s without any (those 3 s, plus the 2 s the last look stays good for) looks itself and takes longer. Everything else `status` reports, the Services, Jobs and containers of Procly, is as fresh as the call, and a Service that Procly stopped is never listed as a Foreign process in the meantime. `procly doctor` and the port diagnostic of `procly up` look at the system themselves when they name what holds a port.

## Ended Jobs

The Daemon keeps a Job after it ended, so that `procly wait` and `procly logs` can still answer for it. It keeps a bounded number of them, so that its memory stays bounded however long it runs:

- at most 20 ended Jobs per Worktree, the Jobs started outside any Worktree counting as one group of their own
- at most 200 ended Jobs in all, whatever their Worktrees

When a Job ends and a bound is exceeded, the oldest Job that ended with exit code 0 goes first. A Job that failed, was killed by a signal or reached its timeout goes only once no success is left, so that a failure nobody has looked at stays visible as long as possible. The Job that has just ended is never the one evicted, so in a Worktree holding 20 ended failures, a Job that ends with exit code 0 is kept and the oldest failure goes. A Job that runs is never evicted, and there is no age limit and no timer. The bounds are fixed, they are not settings.

`wait` and `logs` on an evicted Job fail as for an identifier that never existed, with exit code 125 and `no job <id>` on stderr. The Daemon also forgets its ended Jobs when it restarts, and a [Worktree release](worktree-release.md) forgets those of its Worktree.

Ended Services are not bounded. Each stays reported by `procly status` under its Worktree and name until `up` starts it again, a Worktree release forgets it, or the Daemon restarts. After one of the last 2, `procly status` lists a declared one as [`stopped`](json.md#services-that-never-ran).

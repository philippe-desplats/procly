# Checking the installation

`procly doctor` checks that Procly can work here: the machine, the Daemon, the state it keeps, the `procly.toml` of the current Worktree and what holds the ports Procly leased. It lists every check with its result, and for each problem the command that fixes or diagnoses it. It changes nothing and runs none of those commands, you decide what runs.

```console
$ procly doctor
passed  docker_compose: docker compose 2.29.1
passed  daemon: the Daemon answers and runs procly 0.5.0
warning session_unit: the Session unit /home/me/.config/systemd/user/procly.service is not installed, the Daemon does not start with your session
        fix: procly unit install
passed  state_documents: every state document can be read
passed  configuration: /home/me/app/procly.toml is valid and its Drivers load
skipped compose_file: settings.compose_file is not set, the Compose services run from the compose file docker compose finds at the root of the Worktree or through COMPOSE_FILE
skipped rules: no instruction file of this Worktree holds a Rules block, `procly agent install` writes it if you want your agents steered
skipped guard: /home/me/app/.claude/settings.json holds no Guard, `procly agent install` writes it if you want your agents steered
skipped portless: settings.portless is not on, nothing calls portless
skipped worktrunk_hooks: /home/me/app/.config/wt.toml holds no Worktrunk hooks, `procly worktree hooks` writes them if you use Worktrunk
failed  leased_ports: lease web.http port 24081 of /home/me/app-login is held by process 4812 node, which Procly did not start
        fix: kill 4812
failed  orphans: 3 Orphans left by removed Worktrees
        fix: procly gc
passed  portless_aliases: every Portless alias Procly made is held by a Lease
procly: 2 checks failed, the commands above fix or diagnose them and doctor ran none
$ echo $?
7
```

A check is `passed`, `failed`, `skipped` when it does not apply here or could not run, such as the Guard in a directory that is in no git Repository, or `warning` when something is missing that Procly can do without, such as the Session unit. A `warning` names its fix like a `failed` check does, but it is no problem: only a `failed` check is. Several problems of one check are on lines of their own, with one command per line under `fix`.

Doctor works without the Daemon. It runs the checks that need only the machine, the state directory and the Worktree itself, and asks the Daemon for the others. A Daemon that does not run, or does not answer, is a problem of its own, and the 3 checks that need it are `skipped`. Doctor never starts a Daemon, since starting one reconciles what the previous Daemon left and a command that changes nothing cannot do that. Any other command starts it, `procly status` for one.

## The checks

| Check | Passes when | The fix it names |
| --- | --- | --- |
| `docker_compose` | `docker compose version` answers with a major version of 2 or more, which the Compose services need. | On macOS `brew install --cask docker`, nothing elsewhere since the way to install it depends on the system. `docker info` when [docker found no compose plugin](#when-docker-finds-no-compose-plugin). |
| `daemon` | A Daemon runs, it answers and runs the same version of procly as this command. A Daemon left running by an older procly, or speaking another protocol version, fails. | `procly daemon stop`, which stops the Daemon with its Services, so that the next command starts the new one, see [Stopping the Daemon](daemon.md#stopping-the-daemon). `procly status` when none runs, which starts one. `tail -n 20 <state directory>/daemon.log` for a Daemon that does not answer. |
| `session_unit` | The [Session unit](daemon.md) is installed and the session manager has loaded it, so that the Daemon comes back with your session. The session manager is asked only when the unit file exists. A unit that is not installed is a `warning`, since the Session unit is optional and any command starts the Daemon. A unit that is installed but not loaded fails, since the file says you want the Daemon to come back and the session manager does not bring it. | `procly unit install` |
| `state_documents` | Every document of the state directory can be read: the Leases, the indexes, the Logical resources, the Services, the containers, the Isolated containers, the Repositories that are Off, the Managed blocks, the Portless aliases and what the last Daemon stop ended. A document that is absent is fine. | `mv <document> <document>.broken` for a document that is corrupt. None for a document written by a newer procly, since moving it aside would lose what that one recorded. |
| `configuration` | The configuration of the current Worktree, its `procly.toml` and its `procly.local.toml` with the user settings, is valid, and every Driver a Service names loads. Either file alone is a configuration, so Services declared in `procly.local.toml` only, as in a [local install](agents.md#a-local-install), are checked too. `skipped` with neither file. | `${EDITOR:-vi}` on the file the problem comes from, or on every configuration file when the problem names none, or on the Driver file in `.procly/drivers`. |
| `compose_file` | Every Compose service of the current Worktree finds the compose file `compose_file` declares in the `[settings]` of `procly.toml` or `procly.local.toml`, see [The compose file](configuration.md#the-compose-file). It fails naming the path it looked at. Without the setting it never fails, since `docker compose` may find its file at the root or through a `COMPOSE_FILE` doctor does not read: it is `skipped`, and when the root holds none of `compose.yaml`, `compose.yml`, `docker-compose.yaml` and `docker-compose.yml`, its message names the `compose_file` line that declares a compose file it found in the directories below the root, 2 levels deep, hidden ones, `node_modules`, `target` and `vendor` aside. `skipped` as well with neither configuration file, when the configuration cannot be read, and when no Compose service is declared. | `${EDITOR:-vi}` on the `procly.toml`, or on the `procly.local.toml` when it is the only one. |
| `rules` | Every [Rules block](agents.md) of the current Worktree is the one this procly writes for the Services declared there, On or Off. One written by another release, or that names other Services, is a `warning`, since it still steers your agents. So is one you edited. `skipped` when there is none, since the block is opt-in, and when the configuration cannot be read. | [`procly agent update`](agents.md#procly-agent-update). None when you edited the block, since the command leaves it as it is. |
| `guard` | The Guard in `.claude/settings.json` of the current Worktree, or in its `.claude/settings.local.json` after a local install, is the one `procly agent install` recorded. `skipped` when there is none, since the Guard is opt-in. A Guard that left the settings fails, and so does one you edited. | `procly agent install` when the Guard is gone, `procly agent install --local` when it left the personal settings. None when you edited it, since `agent install` leaves an edited Guard as it is, restore the hook group running `procly guard` by hand. |
| `guard_codex` | The Guard in `.codex/hooks.json` of the current Worktree is the one `procly agent install --agent codex` recorded, `skipped` when there is none. A `warning` when the configuration of Codex, in `$CODEX_HOME/config.toml` or else `~/.codex/config.toml`, does not mark the Worktree `trust_level = "trusted"`, since Codex then loads no hook of the project. | `procly agent install --agent codex` when the Guard is gone. Trust the project in Codex and approve the Guard in `/hooks` for the warning. |
| `guard_cursor` | The Guard in `.cursor/hooks.json` of the current Worktree is the one `procly agent install --agent cursor` recorded, `skipped` when there is none. | `procly agent install --agent cursor` when the Guard is gone. |
| `portless` | `settings.portless` is on and a `portless` executable is on the `PATH` of this command. `skipped` when the setting is off, which it is by default, and when the configuration cannot be read. It is a problem when the setting is on and `portless` is missing, since `procly up` then makes no [Portless alias](configuration.md#portless-aliases). | `npm install --global portless` |
| `worktrunk_hooks` | The Worktrunk hooks block in `.config/wt.toml` of the current Worktree is the one `procly worktree hooks` recorded, see [Worktrunk](worktree-init.md#worktrunk). `skipped` when the file holds no block, since the hooks are opt-in. A block that left the file fails, and so does one you edited or moved under a table header, where its keys belong to that table and hook nothing. | `procly worktree hooks` when the block is gone. None when you edited or moved it, since `worktree hooks` leaves such a block as it is, restore the lines between its markers by hand, at the root of the file. |
| `leased_ports` | No Service ended on a [Port mismatch](exit-codes.md), no running Service of the Main worktree holds a Lease that differs from its declared port, see [When the declared port changes](configuration.md#when-the-declared-port-changes), and nothing answers on a port a Lease holds while its Service does not run, neither a process or a container started outside Procly nor a Job or another Service of Procly. A process of the Worktree on a Lease declared `foreign`, such as a test runner, is expected there and is no problem, also when it started while `doctor` ran, see [A port for a test runner](configuration.md#a-port-for-a-test-runner). | `cd <worktree> && procly env <service>` for a Port mismatch, which prints the Lease the Service has to listen on, the path quoted when the shell would split it, `cd <worktree> && procly down <service> && procly up <service>` for a Lease that differs from its declared port, which moves it once the Service is stopped, `cd <worktree> && procly down <service>` for a Service of one Worktree on the port, and the command that stops the process or the container otherwise, a [Foreign process](daemon.md#foreign-processes), a Job or a Shared container. |
| `orphans` | No removed Worktree left anything behind, see [Collecting Orphans](gc.md). | `procly gc`, which lists them. `procly gc --apply` deletes them. |
| `portless_aliases` | No [Portless alias](configuration.md#portless-aliases) Procly made outlived its Lease, which a removal that failed leaves behind. Aliases Procly did not make are not looked at. | `portless alias --remove <name>`, once for each alias. |

`leased_ports` checks the Leases of a [Pinned branch](configuration.md#pinnedbranch) too, and its message names the branch where it names a Worktree for the others. Such a Lease is no problem while its Service runs in a Worktree that has the branch checked out, the Main worktree aside, which never takes it. Nor is it one while a Service started on it still runs, once its Worktree has left the branch. A Job or another Service on its port is a problem, as on the Lease of a Worktree. So is the Isolated container of a Worktree that did not start it on that branch.

The message names what holds the port: `which Procly did not start`, or what of Procly runs it, such as `which job 3f2a9c1d of /home/me/app runs` or `which service api of /home/me/app-login runs`. A Shared container is named with the Worktrees that need it, such as `which service db shared by the Worktrees of /home/me/app runs, needed by /home/me/app and /home/me/app-login`. Its fix is `docker stop <container>`, which frees the port at once: `procly down` only lets one Worktree go of it, and it keeps running for the others and through its Grace period. A later `procly up` of the Service starts it again. A Lease whose Repository was removed is named with it, such as `of the Pinned branch develop of the removed Repository /home/me/old-app`.

## When docker finds no compose plugin

When the first line `docker compose version --short` prints on stderr starts with `unknown flag` or `docker: unknown command`, Docker answers but found no compose plugin in the environment `doctor` runs in. The plugin may well be installed: it is often declared in `$HOME/.docker/config.json`, under `cliPluginsExtraDirs`, and docker reads that file from the `DOCKER_CONFIG` directory when it is set and from `$HOME/.docker` otherwise, so another value of either can hide the plugin. So the message names both as they are in effect, `unset` for one that is not set:

```console
failed  docker_compose: docker found no compose plugin in this environment, with HOME=/tmp/sandbox and DOCKER_CONFIG=unset, the plugin is usually declared in $HOME/.docker/config.json (cliPluginsExtraDirs)
        fix: docker info
```

`docker info` fixes nothing by itself: its Client section lists the plugins docker sees. Run it with the same `HOME` and `DOCKER_CONFIG` as the ones the message names. Any other failure of `docker compose version --short` reads `docker compose v2 is unavailable:` followed by that first line.

`procly up` and `procly logs` recognise the same refusal of a Compose service. The Daemon runs `docker` in the environment of the command that asked, with the `env` of the Service added, so the error names `HOME` and `DOCKER_CONFIG` as that `docker` got them, and gives no page to install Docker from:

```console
$ procly up db
procly: docker compose v2 is required by service db: docker found no compose plugin in the environment of this command, with HOME=/tmp/sandbox and DOCKER_CONFIG=unset, the plugin is usually declared in $HOME/.docker/config.json (cliPluginsExtraDirs)
```

## In the desktop app

The desktop app shows the same checks, but opened from the Dock or the Finder it does not have the environment of your shell: its `PATH` is the one of launchd, without `/opt/homebrew/bin` for one. A Compose service runs `docker` in the environment of the `procly up` that asked for it, so a tool the app does not find may well be there for your shell. In the app, `docker_compose` and `portless` therefore pass when the app finds the tool, and are `skipped` instead of `failed` otherwise, with no fix:

```console
skipped docker_compose: only the environment of your shell tells whether docker compose runs there, run `procly doctor` in a terminal to check it
```

Run `procly doctor` in a terminal, from the Worktree for `portless`, to know whether the tool is missing.

## Handing the problems to your coding agent

`procly doctor --agent <cli>` hands the problems to your own coding agent instead of leaving you to run the commands. Doctor builds a prompt that lists each failed check with its message and its commands, says that a command may only diagnose its problem, in which case the agent explains what it found, and runs the agent from the current directory with that prompt, the same way [`procly eject --agent`](eject.md#the-prompt) does. The agent runs in its non-interactive mode, so it applies your own permission settings. Doctor still runs no command of its own. A `warning` or a `skipped` check is not in the prompt.

Procly never stops a process it did not start, and the prompt does not ask your agent to either. Under `leased_ports`, it lists the Procly commands of the check, then, for each [Foreign process](daemon.md#foreign-processes) or container holding a leased port, a command that only shows it, such as `ps` for a process. It asks the agent whether one of its own sessions started it, to stop it the way it started it if so, and to leave it to you otherwise. A Job or a Service of Procly on a leased port is handed over the same way, since another session may be using it: the prompt shows its output with `procly logs` and, for a Service, gives the command that stops it for the case where the agent started it, and for a Shared container, where the Worktrees that need it can do without it. The `fix` that `procly doctor` prints for you still names the command that stops it.

Nor does the prompt ask your agent to stop the Daemon. When the `daemon` check finds a Daemon of another version or speaking another protocol version, the prompt says that restarting it stops every Service and Job of every Repository, that this is your call, and asks the agent to report the problem to you and change nothing. The `fix` that `procly doctor` prints for you still reads `procly daemon stop`.

After the problems, the prompt names the Services [the last Daemon stop ended](daemon.md#what-a-stop-ended) in any Worktree and that nothing started again, each with the command that starts it. It asks the agent to start only the ones its own work needs and to tell you about the others. They are no problem of their own, so there is still no prompt when no check failed.

| `--agent` | Command run |
| --- | --- |
| `claude` | `claude -p <prompt>` |
| `codex` | `codex exec <prompt>` |
| `gemini` | `gemini -p <prompt>` |
| `opencode` | `opencode run <prompt>` |

What the agent prints on its standard output goes to stderr, so that stdout keeps the checks, or the document with `--json`. When every check passed there is no prompt, and no agent is started. Without `--agent`, no command is ever run.

## Exit code

`procly doctor` exits with 0 when no check failed, whatever the `warning` and `skipped` ones, with 7 when at least one did, also when `--agent` handed it to your agent, since doctor does not check again, and with 125 when Procly itself fails or when the agent CLI is missing or exits with another code than 0, see [exit codes](exit-codes.md). A script can run it and branch on the code.

## JSON

`procly doctor --json` prints one document, see [JSON output](json.md#doctor). It lists the same checks in the same order, with the same fix, so that a script or an agent acts on each problem.

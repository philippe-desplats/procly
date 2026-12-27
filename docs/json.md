# JSON output

Every command that prints something accepts `--json` and then prints exactly 1 JSON document on stdout, so that an agent parses it instead of scraping text (ADR 0009). The only commands without it are `guard`, which answers the hook of Claude Code, Codex or Cursor in the JSON of that agent, `mcp`, which speaks JSON-RPC and returns these documents as tool results, and `daemon` without a subcommand, which runs the Daemon in the foreground and prints nothing.

The one exception to 1 document is `logs --follow`, which streams and prints 1 JSON document per line, see [`logs --follow`](#logs---follow).

**The schema version is 1.** It is the `schema_version` of every document, the one `procly status --json` prints. This page is where it is defined, the examples in the other docs repeat the value. It is bumped on any incompatible change to any document, independently of the socket protocol between the CLI and the Daemon. Adding a key or a document is not incompatible, so a reader ignores the keys it does not know. Removing a key, renaming one or changing what it means bumps the version.

## What `--json` changes

- Stdout holds 1 line of JSON, which starts with `schema_version` and ends with a newline. Without `--json` the text output is what it always was.
- The exit code is the same with and without `--json`, see [exit codes](exit-codes.md). A conflict, a Port mismatch or a Service that did not become healthy still exits with its own code, and its document says why.
- A command that fails still reports on stderr, as without `--json`: the Daemon that cannot be reached, a Service that is not declared, the diagnostic of an `up` that ends unhealthy or in conflict. A failure of Procly itself prints no document at all. The progress of a long setup command of `worktree init` is written to stderr too, and stdout keeps its single document.
- The lines of stderr that only tell what the document carries are not printed, such as `started` and `reused` after `run`, the `(needed by …)` lines of `up`, `wrote …` after `init`, and the notes about a Managed block left as it is.
- The document carries what the text says, and `up` adds every Lease of a Service under `ports`, which the text leaves to `procly env`. Paths are absolute, durations are in milliseconds, and output is the text the process printed.

## Commands

| Command | Document | Documented in |
| --- | --- | --- |
| `run` | the Job and the outcome | below |
| `wait` | how the Job ended, its exit code and its output | below |
| `logs` | the recent output | below |
| `logs --follow` | 1 document per line: the backlog, the output as it arrives, what was dropped, the end | below |
| `status` | the Repositories, Worktrees, Services and Jobs | below |
| `up` | the Services reached, or why one was not | below, and [Configuration](configuration.md#procly-up-without-arguments) |
| `down` | the Services stopped and the Compose services let go of | below |
| `restart` | the Services reached, or why one was not, as for `up` | [below](#restart) |
| `env` | the variables of a Service | [`procly env`](configuration.md#procly-env) |
| `init` | the proposal and whether it was written | [Proposing a configuration](init.md) |
| `worktree init` | what was copied and what ran | [Preparing a Worktree](worktree-init.md) |
| `worktree release` | what the Worktree release stopped, released, kept and deleted, or would, with `--dry-run`, and whether it was a dry run | [below](#worktree-release), and [Releasing a Worktree](worktree-release.md#json) |
| `worktree hooks` | what became of the Worktrunk hooks block | [below](#worktree-hooks), and [Preparing a Worktree](worktree-init.md#worktrunk) |
| `agent install`, `agent update`, `off`, `on` | what became of the Rules block and the Guard | [Steering agents to Procly](agents.md) |
| `eject` | what was stopped, removed, left and spared, and the prompt | [Removing Procly from a Repository](eject.md) |
| `gc` | the Orphans, and what became of each with `--apply` | below, and [Collecting Orphans](gc.md) |
| `doctor` | every check with its status, message and fix | below, and [Checking the installation](doctor.md) |
| `unit install`, `unit inspect`, `unit remove` | the Session unit | [The Daemon](daemon.md) |
| `daemon stop` | whether a Daemon was stopped, its pid and how long it took | [below](#daemon-stop), and [The Daemon](daemon.md#stopping-the-daemon) |
| `mcp` | none, it serves the documents above as MCP tools | [The MCP server](mcp.md) |

## `run`

```console
$ procly run --json "bun test"
{"schema_version":1,"job":"3f9a1c2e","outcome":"started"}
```

`outcome` is `started`, or `reused` when the same command already runs in the same Worktree and directory.

## `wait`

```console
$ procly wait --json 3f9a1c2e
{"schema_version":1,"job":"3f9a1c2e","exit_code":3,"end":{"kind":"exited","code":3},"output":"hi\n"}
```

`exit_code` is the code `wait` exits with: the Job's own, 128 + N for a Job killed by signal N, and 124 for a Job killed on its timeout. `end` tells how the Job ended, with a `kind` of `exited` (`code`), `signaled` (`signal`) or `timed_out` (`timeout_ms`). `output` is everything the Job printed. A Job that ended long ago may be unknown by now, see [ended Jobs](daemon.md#ended-jobs): `wait` then fails with exit code 125 and `no job 3f9a1c2e` on stderr, as for an identifier that never existed.

## `logs`

```console
$ procly logs --json 3f9a1c2e
{"schema_version":1,"name":"3f9a1c2e","output":"hi\n"}
```

`name` is the Job or the Service asked for. The `output` of a Compose service is the last 1000 lines of its container, as `docker compose logs` prints them. The `output` of an ended Job is no longer there once the Daemon has evicted the Job, see [ended Jobs](daemon.md#ended-jobs).

`output` carries no terminal escape sequence, such as the colours of a Job or a Service that forces them or the clear screen `ESC c`, even when `logs --json` runs in a terminal. Every other character is kept, the control characters included. `--color` keeps the sequences as the Job or the Service printed them. What the Daemon captured is the same either way. Without `--json`, `logs` strips the same way when stdout is not a terminal, and keeps the sequences in a terminal.

A Service covered by a running [Group](configuration.md#groups) has no output of its own: `output` is the one of the Group, every process it started included, and `group` names it, as in `{"schema_version":1,"name":"web","output":"listening on 3000\n","group":"dev"}`. The key is left out otherwise, for a Job, a Group and a Service that runs on its own. It was added without a change of the schema version, and a Daemon older than the key sends none. Without `--json` the Group is named by a line on stderr, which `--json` does not print.

## `logs --follow`

With `--follow`, `logs` prints NDJSON: 1 JSON document per line, the one exception to 1 document per command. Every line is self-contained, it carries `schema_version`, `name` and `event`, and a reader parses each line on its own as it arrives.

```console
$ procly logs --follow --json api
{"schema_version":1,"name":"api","event":"backlog","output":"listening on 4100\n"}
{"schema_version":1,"name":"api","event":"output","output":"GET /health 200\n"}
{"schema_version":1,"name":"api","event":"dropped","bytes":4096}
{"schema_version":1,"name":"api","event":"ended"}
```

- `backlog` comes first, once, with the recent output as `logs --json` gives it, and its `group` key when the Service is covered by a running Group. No line after it carries `group`.
- `output` carries what the Job or the Service printed since the line before. A Service that crashes goes on in the same stream through its automatic restart, the note of the restart included.
- `dropped` tells how many bytes of output this reader missed because it read too slowly. The Daemon never waits for a reader, it drops what does not fit in the queue of the connection instead.
- The escape sequences are left out of `backlog` and `output` as [`logs`](#logs) says, a sequence cut between 2 lines included. A piece of output holding nothing but sequences prints no `output` line.
- `ended` comes last, once the Job or the Service has ended and all of its output was printed, and `logs` then exits with 0.

Ctrl-C also exits with 0 but prints no `ended` line, so a reader tells a real end from an interruption. A Compose service cannot be followed: `logs --follow` prints no document, exits with 125 and names the `docker compose logs -f` command to run on stderr.

## `up`

A healthy `up` lists the Services it reached in the order they came up, the Services the one you asked for needs first. `needed_by` names the Service that needs it, and is `null` for a Service you asked for. `port` is the Lease the Service listens on and `url` the URL of that Lease, both `null` for a Service without a port. `url` is also `null` when Procly does not know the scheme of that port, see [What `procly up` prints](configuration.md#what-procly-up-prints). `ports` holds every Lease of the Service by Port name, such as `{"admin":4102,"http":4101}` for a Service declaring `http` and `admin`, and is empty for a Service without a port. `port` is always one of them, the one health check probes. `urls` holds the URL of each Lease whose scheme Procly knows, by Port name, such as `{"http":"http://localhost:8025","smtp":"smtp://localhost:1025"}` for a Mailpit, and leaves the others out. `via` is the Group that runs a covered Service, or `null`. `warnings` lists what went wrong for that Service without failing `up`, or what Procly cannot tell, and is empty when nothing did. It holds the [Portless alias](configuration.md#portless-aliases) that could not be made, the port with an `http://` URL that [answers HTTPS](configuration.md#services-that-serve-https), which is on the Group when `up` reached the Group and on the covered Service when it reached that one, and the doubt about a Service a previous Daemon started and that the Daemon found while it could not list the processes: `up` answers `reused` and the warning says the Daemon cannot tell that the Service is what answers on its Lease, see [After a crash](daemon.md#after-a-crash). Without `--json` each warning is on stderr as `procly: warning: ...`, with `--json` stderr stays empty and the MCP `up` tool returns the document, so an agent reads them in `warnings` and nowhere else. The key was added without a change of the schema version.

```console
$ procly up --json web
{"schema_version":1,"result":"healthy","services":[{"service":"api","outcome":"started","via":null,"port":4100,"url":"http://localhost:4100","ports":{"http":4100},"urls":{"http":"http://localhost:4100"},"needed_by":"web","warnings":[]},{"service":"web","outcome":"started","via":null,"port":4101,"url":"http://localhost:4101","ports":{"http":4101},"urls":{"http":"http://localhost:4101"},"needed_by":null,"warnings":[]}]}
```

`procly up --json` without a Service lists every Service it brought up, all with a `needed_by` of `null`.

The row of a Group is followed by a row for each Service it covers, in the order of `covers`, with `via` set to the Group, the `outcome` of the Group and the `needed_by` of the Group, and the `port`, `url`, `ports` and `urls` `procly up <covered> --json` gives it. A covered Service without a port has a `port` and a `url` of `null`. The rows were added without a change of the schema version.

```console
$ procly up --json dev
{"schema_version":1,"result":"healthy","services":[{"service":"dev","outcome":"started","via":null,"port":null,"url":null,"ports":{},"urls":{},"needed_by":null,"warnings":[]},{"service":"web","outcome":"started","via":"dev","port":3000,"url":"http://localhost:3000","ports":{"http":3000},"urls":{"http":"http://localhost:3000"},"needed_by":null,"warnings":[]},{"service":"api","outcome":"started","via":"dev","port":3333,"url":"http://localhost:3333","ports":{"http":3333},"urls":{"http":"http://localhost:3333"},"needed_by":null,"warnings":[]}]}
```

Up to v0.1, `url` was an `http` URL of the Lease the health check probes, whatever that port spoke, so a Mailpit whose health check probes its SMTP port had an `http` URL for it. Since v0.2 `url` has the scheme of that port, or is `null` when Procly does not know it. The key keeps its meaning, where to reach the Service, and only a value that did not say it changed, so the schema version stays 1. `urls` is a new key.

A Service that is not healthy has a `result` of `unhealthy`. The exit code says which kind it is (3, 4 or 124), and `end` tells why, with a `kind` of `exited` (`code`), `signaled` (`signal`), `health_timeout` (`timeout_ms`, the health timeout the Service declares, and for a Compose service `starting_ms`, how much of it starting its container took, `docker compose up --wait` and the checks before it, before the probes), `stopped`, `idle` (`timeout_ms`), `failed` (`restarts`), `port_mismatch` (`leased`, `actual`), `lost`, `orphaned` (`pgid`, `port`) or `not_listening` (`port`). `output` is the end of its output, the last 20 lines the text prints on stderr. `starting_ms` was added without a change of the schema version, and before it `timeout_ms` of a Compose service held what was left of its health timeout once its start was over.

When something answers on a port of a Lease of a Process service or a Group that is not healthy, `warnings` names it, one line each, see [What `procly up` prints](configuration.md#what-procly-up-prints). The key is left out when nothing does, and was added without a change of the schema version.

A `port_mismatch` also carries `services`, the Service or each Service its Group covers whose health check probes a Lease, a covered Service without ports having no entry, with `service`, `leased`, the Lease its health check probes, and `seen`, the ports its tree listened on that are a Lease or the declared port of that Service, sorted. A Service on its declared port and not on `leased` is what the Port mismatch is about, `seen` holding `leased` is a Service that was on its Lease, and an empty `seen` depends on what ended. For a Group, it is a covered Service that did not listen on a port of its own within the 10 s the Daemon waits, once the Port mismatch is seen, for each Service it covers to bind, a port listened on then closed during that wait counting as seen. A Service alone is reported at once with no wait, so its `seen` may be empty when its tree listened on no port of its own at that moment, only on ports `unattributed` names. `unattributed` lists the ports the tree listened on that are no Lease and no declared port of any of them, and is left out when there is none. `leased` and `actual` always belong to one Service, the first one of `services` found on its declared port when there is one. The 2 keys were added without a change of the schema version, and are left out of the `end` of a Daemon of 0.5.0 or before. `status` and `restart` carry the same `end`.

```json
"end":{"kind":"port_mismatch","leased":24004,"actual":3000,"services":[{"service":"api","leased":24004,"seen":[3000]},{"service":"web","leased":24005,"seen":[3001]}]}
```

```console
$ procly up --json web
{"schema_version":1,"result":"unhealthy","service":"web","needed_by":null,"end":{"kind":"exited","code":7},"output":"cannot bind\n"}
$ echo $?
3
```

A Service whose Leases or container name are held outside Procly has a `result` of `conflict` and exits with 5. Each conflict says what is held (`held`, with a `kind` of `port`, `container_name` or `service`), what holds it (`occupant`, with a `kind` of `container`, `process` or `unknown`) and the command that frees it, which Procly never runs (`stop`, or `null` when the occupant cannot be named). An `unknown` occupant carries `find`, the command that finds it. It also carries `"container": true` when only the Docker engine listens on the port and `docker ps` did not name the container in time, `find` then being `docker ps --filter publish=<port>`. The key is left out otherwise, and was added without a change of the schema version.

```json
{"schema_version":1,"result":"conflict","service":"db","needed_by":null,"conflicts":[{"held":{"kind":"port","port":5432},"occupant":{"kind":"container","name":"old-db","project":null,"service":null},"stop":"docker stop old-db"}]}
```

A Group asked to start over a Service it covers that runs on its own, see [Groups](configuration.md#groups), also exits with 5, with or without a Service named, but prints no document: what keeps the Group from starting and the `procly down` command of each Service it covers that runs are on stderr, as without `--json`. Nothing is started or stopped then, see [exit codes](exit-codes.md). Up to v0.5.0 it exited with 125.

## `env`

`variables` holds the variables of the Service by name, see [`procly env`](configuration.md#procly-env). `warnings` lists what is worth knowing of its Leases, such as the one of a shared container that [stays on another port than this Worktree declares](configuration.md#when-the-declared-port-of-a-container-changes). It is left out when there is nothing to say, and was added without a change of the schema version. Without `--json` each warning is on stderr as `procly: warning: ...`, and stdout holds the `export` lines alone.

```json
{"schema_version":1,"service":"db","variables":{"PORT":"5433","PORT_DB":"5433","PROCLY":"1","PROCLY_SERVICE":"db"}}
```

## `down`

```console
$ procly down --json
{"schema_version":1,"service":null,"stopped":["api","web"],"released":[],"killed":["api"]}
```

`service` is the Service asked for, or `null` for all of them. `stopped` also lists the Isolated Compose services whose container of the Worktree was stopped. `released` lists the Shared and Logical Compose services the Worktree let go of, each with `service`, `others` (how many other Worktrees still need the container) and `grace_ms` (how long it keeps running once none does). `killed` lists the Services among `stopped` that did not stop on their signal and were killed after 5 s, see [How a Service is stopped](configuration.md#how-a-service-is-stopped), and is empty when there is none.

## `worktree release`

```console
$ procly worktree release --dry-run --json
{"schema_version":1,"worktree":"/home/me/app-feature","stopped":{"services":["web"],"jobs":[]},"released":{"compose_services":[],"leases":[{"service":"web","port_name":"http","port":24001}]},"kept":{"leases":[],"logical_resources":[]},"warnings":[],"retention":[],"deleted_output_directory":"/home/me/.local/state/procly/output/app_feature-5c2e0d6b8a41f7e3","dry_run":true}
```

`dry_run` is `true` for `--dry-run`, which stops, releases and deletes nothing, and `false` for a release, so that a reader of the document alone knows which one happened. Apart from it, a dry run gives the same report as the release that follows it on the same state. `deleted_output_directory` is the output directory of the Worktree the release deleted, or with `--dry-run` would delete, and `null` when it deleted none, because something of the Worktree still runs, the directory is already gone, or its deletion failed. A failed deletion, even one that removed part of the directory, adds a warning to `warnings` that names the directory and the error, such as `output directory <path> was only partly deleted: Permission denied (os error 13)`. Both keys were added without a change of the schema version. The other keys are described in [Releasing a Worktree](worktree-release.md#json).

## `worktree hooks`

```console
$ procly worktree hooks --json
{"schema_version":1,"file":"/home/me/app/.config/wt.toml","outcome":"written","set":[],"lines":["pre-start = \"procly worktree init\"","pre-remove = \"procly worktree release\""]}
```

`file` is the Worktrunk config of the Worktree. `outcome` is `written`, `unchanged` when the block was in place, `edited` when you edited the block, or moved it under a table header where its keys no longer are the hooks, and Procly left it, or `conflict` when a hook is already set outside the block and nothing was written. `set` names those hooks (`pre-start`, `pre-remove`) for a `conflict` and is empty otherwise. `lines` holds the lines of the block, which the text output prints after a `conflict` as well: the line of a hook in `set` is to wire into that hook, the other is to add as it is. A `conflict` exits with 5, as without `--json`.

## `gc`

```console
$ procly gc --json
{"schema_version":1,"applied":false,"orphans":[{"kind":"lease","service":"web","port_name":"http","port":24081,"repository":"/home/me/app/.git","worktree":"/home/me/app-login","deleted":false,"error":null},{"kind":"logical_resource","service":"db","resource":"dev","name":"app__app_login","driver":"postgres","repository":"/home/me/app/.git","worktree":"/home/me/app-login","deleted":false,"error":null},{"kind":"setup_directory","path":"/home/me/.local/state/procly/setup/app_login-5c2e0d6b8a41f7e3","repository":"/home/me/app/.git","worktree":"/home/me/app-login","deleted":false,"error":null}],"skipped":[],"warnings":[]}
```

`applied` is `true` for `gc --apply`. `orphans` lists every Orphan in the order `--apply` deletes them, the Leases, then the Logical resources, then the output directories, the setup directories, the Isolated containers and their volumes. Each one has a `kind` of `lease` (with `service`, `port_name` and `port`), `logical_resource` (with `service`, `resource`, the key of the resource in the configuration, `name`, its name or index in the container, and `driver`), `output_directory` or `setup_directory` (with `path`), `isolated_container` (with the `service`, its compose `project` and the `compose` service) or `isolated_volume` (with the compose `project` and the `volume`), the `repository` and the removed `worktree` it belongs to, whether it was `deleted`, always `false` without `--apply`, and the `error` that kept it from being deleted, or `null`. `skipped` lists the Repositories whose Worktrees git could not list, each with its `repository` and the `error` of git, nothing of which is an Orphan. `warnings` lists what went wrong without failing `gc`, such as a [Portless alias](configuration.md#portless-aliases) that could not be removed, once for all the Orphans and not once for each, and is empty when nothing did. `worktree release --json` has the same `warnings`. Without `--json` each warning is on stderr as `procly: warning: ...`.

The kinds `isolated_container` and `isolated_volume` were added without a change of the schema version: a reader that does not know a `kind` should skip that Orphan.

`gc --repository --json` prints the same document, holding only the Orphans of the Repository holding the current directory, and `skipped` only names that Repository. Outside a git Repository it prints no document and exits with 125.

`gc --apply --json` exits with 6 when some `error` is not `null`, as without `--json`, and prints none of the lines of stderr, which the document carries.

## `doctor`

```console
$ procly doctor --json
{"schema_version":1,"result":"problems","checks":[{"name":"docker_compose","status":"passed","message":"docker compose 2.29.1","fix":null},{"name":"daemon","status":"passed","message":"the Daemon answers and runs procly 0.5.0","fix":null},{"name":"session_unit","status":"warning","message":"the Session unit /home/me/.config/systemd/user/procly.service is not installed, the Daemon does not start with your session","fix":"procly unit install"},{"name":"state_documents","status":"passed","message":"every state document can be read","fix":null},{"name":"configuration","status":"passed","message":"/home/me/app/procly.toml is valid and its Drivers load","fix":null},{"name":"rules","status":"skipped","message":"no instruction file of this Worktree holds a Rules block, `procly agent install` writes it if you want your agents steered","fix":null},{"name":"guard","status":"skipped","message":"/home/me/app/.claude/settings.json holds no Guard, `procly agent install` writes it if you want your agents steered","fix":null},{"name":"guard_codex","status":"skipped","message":"/home/me/app/.codex/hooks.json holds no Guard, `procly agent install --agent codex` writes it if you want this agent steered","fix":null},{"name":"guard_cursor","status":"skipped","message":"/home/me/app/.cursor/hooks.json holds no Guard, `procly agent install --agent cursor` writes it if you want this agent steered","fix":null},{"name":"portless","status":"skipped","message":"settings.portless is not on, nothing calls portless","fix":null},{"name":"worktrunk_hooks","status":"skipped","message":"/home/me/app/.config/wt.toml holds no Worktrunk hooks, `procly worktree hooks` writes them if you use Worktrunk","fix":null},{"name":"leased_ports","status":"failed","message":"lease web.http port 24081 of /home/me/app-login is held by process 4812 node, which Procly did not start","fix":"kill 4812"},{"name":"orphans","status":"failed","message":"3 Orphans left by removed Worktrees","fix":"procly gc"},{"name":"portless_aliases","status":"passed","message":"every Portless alias Procly made is held by a Lease","fix":null}],"prompt":"`procly doctor` checked this machine and found 2 problems listed below. [...]","agent":null,"daemon_version":"0.5.0"}
```

`result` is `healthy` when no check failed, whatever the `warning` and `skipped` ones, and `problems` otherwise, and `doctor --json` exits with 7 in that case, as without `--json`. `checks` lists every check in the order the text prints them: `docker_compose`, `daemon`, `session_unit`, `state_documents`, `configuration`, `compose_file`, `rules`, `guard`, `guard_codex`, `guard_cursor`, `portless`, `worktrunk_hooks`, `leased_ports`, `orphans` and `portless_aliases`, see [Checking the installation](doctor.md#the-checks). Each one has a `name`, a `status` of `passed`, `failed`, `skipped` or `warning`, a `message` and a `fix`. A `warning` is something missing that Procly can do without, such as a Session unit that is not installed: it carries its `fix` like a `failed` check and changes neither the `result` nor the exit code. A reader that does not know a `status` should treat it as no problem. The `message` of a check with several problems holds one per line. The `fix` is the command that fixes the problem, or `null` when nothing is wrong or no command fixes it, and holds one command per line when there are several. Doctor runs none of them. One `fix` only shows the problem: `docker info`, for a `docker_compose` check where [docker found no compose plugin](doctor.md#when-docker-finds-no-compose-plugin).

`prompt` is what `procly doctor --agent` would hand to a coding agent for the failed checks, so that your own agent can act on it, and `null` when no check failed. With `--agent <cli>` the prompt is handed to that CLI, `prompt` is `null` and `agent` names the CLI, `null` otherwise. What the agent prints on its standard output goes to stderr. See [Checking the installation](doctor.md#handing-the-problems-to-your-coding-agent).

`daemon_version` is the version of procly the running Daemon runs, the one the `daemon` check compares with this procly, so that a reader does not have to take it from the `message`. It is `null` when no Daemon answers the checks: none runs, it fails, or it speaks another protocol version.

A later version of procly may add a check. A reader that does not know a `name` should skip that check, and the schema version stays 1.

## `restart`

`procly restart --json <service>` prints the document of `procly up --json <service>`, with the same `result` values and exit codes. The Service restarted has an `outcome` of `started`, a Service it needs that was running is `reused`, and one that was not is `started`. The text of `procly restart` says `restarted` for the Service restarted, the document keeps `started`: there is no `restarted` outcome, see [What `procly up` prints](configuration.md#what-procly-up-prints). A Service a Group covers is restarted through its Group, which is then the Service of the document, whether the Group runs or the Service ended, except a covered Service that runs on its own, which its Group cannot start over and which is restarted alone. A Compose service follows the path of `down` then `up`: the container of an Isolated one is stopped and started again, while a Shared or Logical one is let go of and reached again, so its container, which other Worktrees may use, keeps running and is `reused`. A Worktree release of the same Worktree that begins during a Restart wins, the Restart then exits with 125, and a release that begins while the Restart is starting a Compose service waits for that start to finish, see [Releasing a Worktree](worktree-release.md#what-it-does).

```console
$ procly restart --json web
{"schema_version":1,"result":"healthy","services":[{"service":"web","outcome":"started","via":null,"port":4101,"url":"http://localhost:4101","ports":{"http":4101},"urls":{"http":"http://localhost:4101"},"needed_by":null,"warnings":[]}]}
```

## `daemon stop`

```console
$ procly daemon stop --json
{"schema_version":1,"outcome":"stopped","pid":4242,"waited_ms":5310}
$ procly daemon stop --json
{"schema_version":1,"outcome":"not_running","pid":null}
```

`outcome` is `stopped` when a Daemon ran and has gone, its socket removed and the lock of the state directory released, with the `pid` it was sent `SIGTERM` and `waited_ms`, the time it took to go in milliseconds. The process of that `pid` may still be exiting for a moment when the document is printed. It is `not_running` when no Daemon held the lock of the state directory, a pid file left by a crash included, and `pid` is then `null` and there is no `waited_ms`. A Daemon still there after 10 s prints no document: the command exits with 125 and the reason on stderr, see [exit codes](exit-codes.md). The command never speaks the protocol, so the document is the same whatever version of Procly the Daemon runs, see [Stopping the Daemon](daemon.md#stopping-the-daemon).

## `status`

```console
$ procly status --json
{"schema_version":1,"repositories":[{"git_common_dir":"/home/me/app/.git","worktrees":[{"path":"/home/me/app","slug":"app","main":true,"branch":"main","listed":true,"services":[{"service":"web","port":4101,"reattached":false,"started_at":1793900000123,"restartable":true,"urls":{"http":"http://localhost:4101"},"state":"healthy"}],"jobs":[{"id":"3f9a1c2e","command":"bun test","cwd":"/home/me/app","state":"ended","end":{"kind":"exited","code":3}}],"leases":[{"service":"web","port_name":"http","port":4101}]}]}],"jobs_outside_repositories":[]}
```

`services` lists the Process services and Groups Procly started in the Worktree, then the declared Services that [never ran](#services-that-never-ran). A Group stands for the Services it covers: they have no row of their own while it runs, and the ended rows they had are forgotten when the Group starts, see [Groups](configuration.md#groups). The row of a running Group carries them under `covers` instead, in the order of `covers` in `procly.toml`, each as `{"service":"web","port":3000,"ports":{"http":3000},"urls":{"http":"http://localhost:3000"}}`: `port` is the Lease its health check probes, or `null` for a covered Service without a port, whose `ports` and `urls` are then empty, and `urls` follows the rule of the `urls` of [`up`](#up). The key is left out for an ended Group and any other Service, was added without a change of the schema version, and a Daemon older than the key sends none. In the text, each covered Service is a line under the line of its Group, `      covers web http://localhost:3000 port 3000`, or `      covers worker` without a port. A process the Group started that is none of the Services it covers, such as a queue worker, is not under `covers` nor in any row, and its output is in `procly logs <group>`, see [Groups](configuration.md#groups). A Service has a `state` of `starting`, `healthy`, `restarting`, `ended` or `stopped`, and an ended one carries an `end` like the one of `up`. A Shared or Logical Compose service is not listed, in the text nor in the document: its container serves every Worktree of the Repository, `procly up <service>` answers `reused` while it runs, `procly down` tells how many Worktrees still need it, and `procly logs <service>` prints its recent output. A `procly.toml` that declares only such services therefore shows no row, running or not, since whether their containers run is not a fact about this Worktree. A Worktree carries the `branch` checked out in it, as the short name git lists it under, and `listed`, whether `git worktree list` still lists it. `branch` is left out on a detached `HEAD`, and for a Worktree git no longer lists, which has `listed` set to `false` and shows as `(removed)` in the text. When `git` did not answer for a Repository, the Daemon stops it and still reports the others: after 5 s where the other Repositories wait for it, as with `--all`, and after 30 s for the `branch` of the Worktree asked about without `--all`. Each Worktree of that Repository it ran something in then carries `git_unreadable`, the reason as a text (`git did not answer within 5 s`), has `listed` set to `true` since git told nothing of a removal, and has no `branch`. A Worktree of that Repository the Daemon ran nothing in is missing from the document meanwhile. The key is left out otherwise, was added without a change of the schema version, and a Daemon older than the key sends none. In the text, the reason is a line under the line of the Worktree. A Service carries `started_at`, the time it last started in milliseconds since the Unix epoch, set again by each automatic restart. For a Service a previous Daemon started, it is the time the Daemon found it running. The 3 keys were added without a change of the schema version. A Service also carries `restartable`, whether the Daemon holds the environment of its last `up`, which `procly restart` replays. It is `false` for a Service a previous Daemon started and after a Worktree release, and the environment itself is never part of the status. The key was added without a change of the schema version. In the text, `procly status` prints `  worktree app (main) /home/me/app on main`.

A Worktree lists its Foreign processes under `foreign` when it has some, see [Foreign processes](daemon.md#foreign-processes). The list is at most 2 s old.

A running Service carries `urls`, where to reach each of its Leases whose scheme Procly knows, by Port name, by the rule of the `urls` of [`up`](#up): `{"https":"https://localhost:24004"}` for a Port named `https`, `{"http":"http://localhost:4101"}` for the Lease the health check of a Process service probes. The key is left out when the map is empty: for an ended Service, a Group, whose Leases are the ones of the Services it covers, and a Lease of no known scheme. It was added without a change of the schema version, and a Daemon older than the key sends none. In the text, the line of the Service shows the URL where it showed the port, `service web healthy https://localhost:24004 port 24004`, see [What `procly up` prints](configuration.md#what-procly-up-prints).

A running Service of the Main worktree carries `stale_leases` when one of its Leases, or of the Services it covers for a Group, differs from its declared port: a list of `{"service":"web","port_name":"http","port":3001,"declared":3000}`, which moves to `declared` once the Service stops, see [When the declared port changes](configuration.md#when-the-declared-port-changes). The key is left out when the list is empty, and was added without a change of the schema version.

A Worktree carries a `stale_leases` of its own, with entries of the same shape, for the containers of Compose services it needs: the Leases that are not on their declared port because the Main worktree changed it, which move once no Worktree needs the container, see [When the declared port of a container changes](configuration.md#when-the-declared-port-of-a-container-changes). The key is left out when the list is empty, was added without a change of the schema version, and a Daemon older than the key sends none. In the text, each one is a line under the Services of the Worktree.

A Worktree carries `moved_leases` when one of its Leases moved while the container of its Compose service did not, a list of `{"service":"db","port_name":"db","port":42432,"started_on":5433}`: `port` is the Lease and `started_on` the port the container was started on, until the next `procly up` starts it again or it stops. The key follows the same rules as `stale_leases`.

A Worktree lists the Isolated containers Procly runs for it under `containers` when it has some, each with `service`, the compose `project` of the Worktree, the `compose` service and the `port` its health check probes, see [Isolated mode](configuration.md#isolated-mode). The key was added without a change of the schema version, and is left out when the list is empty:

```json
"containers":[{"service":"cache","project":"app-app_login","compose":"redis","port":24001}]
```

A Worktree lists under `leases` every Lease it holds, main and secondary Port names alike, whether its Service runs or not, so a Lease `procly env` took for a Service that never ran is there too:

```json
"leases":[{"service":"web","port_name":"debug","port":24002},{"service":"web","port_name":"http","port":24001}]
```

A Worktree on a Pinned branch also lists the Leases of that branch, which the Main worktree never does. The list is `[]` for a Worktree that holds no Lease. The key is left out when the Leases cannot be read, and a Daemon older than the key sends none. It was added without a change of the schema version. The text of `procly status` does not show the Leases.

The status lists a Repository for what the Daemon ran in it, and the one holding the current directory. A Repository that only holds Leases is not listed, except by `--all` while a process Procly did not start holds one of its leased ports, wherever that process runs: a process listening on TCP outside the process groups of the Services and Jobs of Procly, or a running container of a compose project Procly did not start or adopt. A process expected on a Lease declared `foreign` does not count, see [Foreign processes](daemon.md#foreign-processes). The Repository then reads as any other, so that the Foreign process is listed under its Worktree when it runs in one, and it leaves the status once the port is free. A removed Repository is never listed this way.

A Repository lists under `pinned_leases` every Lease bound to one of its Pinned branches, in the shape of `leases`, whether a Worktree has that branch checked out or not, so the port of a branch Lease stays known once its Worktree is removed:

```json
"pinned_leases":[{"service":"web","port_name":"http","port":24001}]
```

A Lease of a Worktree on that branch is listed both there and under the `leases` of the Worktree. The key is left out when there is none, when the Leases cannot be read, and by a Daemon older than the key. It was added without a change of the schema version.

With `--all`, the document lists at its top, under `unlisted_leases`, every Lease that no `leases` of a Worktree and no `pinned_leases` of a Repository in it carries, in the shape of `leases`, such as the Lease of a Worktree removed without a [release](worktree-release.md) that has no row, and the Leases of a Repository that is not listed. A port is held by 1 Lease at most, so a Foreign process on one of these ports is on a leased port:

```json
"unlisted_leases":[{"service":"web","port_name":"http","port":24002}]
```

The key is left out when there is none, without `--all`, when the Leases cannot be read, and by a Daemon older than the key. It was added without a change of the schema version.

### What a Daemon stop ended

A Worktree carries `ended_by_daemon_stop` while Services or Jobs that a [stop of the Daemon](daemon.md#what-a-stop-ended) ended in it are listed:

```json
"ended_by_daemon_stop":{"services":["web","worker"],"jobs":[{"id":"3f9a1c2e","command":"bun test","cwd":"/home/me/app"}],"start_command":"(cd /home/me/app && procly up web && procly up worker)"}
```

`services` holds the names of the Services, sorted, a Group under its own name. `covered` holds the Services the Groups of `services` covered, which ended with them, and is left out when there is none. `jobs` holds the Jobs that never finished, whose `id` the Daemon no longer knows, so `wait` and `logs` do not answer for it. `start_command` starts the Services again from any directory, and is left out when only Jobs are listed. The key was added without a change of the schema version, and is left out when nothing is listed and by a Daemon older than the key.

`procly status --dismiss-ended` forgets the list of the current Worktree, then prints the status as `procly status` does, with `--json` too. It cannot be combined with `--all`, and exits with 0 when nothing was listed.

### Services that never ran

A Service the `procly.toml` of a Worktree declares, and that has no row, is listed with a `state` of `stopped`, so that a Worktree whose Services are all stopped does not read as one that declares none. That includes a Service whose row was forgotten, by a [Worktree release](worktree-release.md) or by a stop of the Daemon. The rows come after the others, by name:

```json
{"service":"api","port":null,"reattached":false,"started_at":0,"restartable":false,"state":"stopped"}
```

`port` is `null`, `reattached` and `restartable` are `false`, and `started_at` is `0`, as it never started. This is not the `end` of `kind` `stopped` of an `ended` Service, which ran. The text says `service api stopped`, and still says `no jobs` when there is no Job.

- A Process service, a Group and an [Isolated](configuration.md#isolated-mode) Compose service with no container are listed this way. A Shared or Logical Compose service never is.
- A Service covered by a Group whose row is not `ended` is not listed: it runs, under the `covers` of the Group.
- The Daemon sends these rows, for each Worktree the status reports that git lists: the one of the current directory, and with `--all` every one of them. It reads the `procly.toml` of each such Worktree on each status. A Worktree git no longer lists, shown as `(removed)`, gets none, and its configuration is not read. The desktop app and the MCP `status` tool show the same rows as `procly status`.
- A configuration that cannot be read gives no row for its Worktree, and the status still answers with exit code 0 and nothing on stderr. The reason goes to the log of the Daemon, once until the configuration reads again, and [`procly doctor`](doctor.md#the-checks), run from that Worktree, names the file that does not read in its `configuration` check.

The value was added without a change of the schema version. Up to protocol version 23 the CLI added these rows itself, to the Worktree of the current directory only, and a configuration that could not be read was named on stderr.

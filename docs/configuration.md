# Configuration

Procly reads its configuration from 3 TOML files, merged in this order, each level overriding the one before key by key:

1. The user settings, in `$PROCLY_CONFIG_DIR/config.toml`, else `$XDG_CONFIG_HOME/procly/config.toml`, else `~/.config/procly/config.toml`. They hold personal defaults for every Repository, so they accept the `[settings]` table only.
2. `procly.toml` at the root of the Worktree, versioned with the Repository. It declares the Services the team shares.
3. `procly.local.toml` at the root of the Worktree, excluded from git. It holds personal overrides for this Worktree.

Tables merge key by key and any other value replaces the one below, so a local file can override one port without repeating the rest of the Service. A missing file counts as empty, and an unknown key is an error, so a typo never goes unnoticed. The Daemon reads the files again on every `procly up` and `procly worktree init`, no restart is needed after an edit.

## Example

```toml
[settings]
health_timeout = "2m"

[services.web]
run = "pnpm --filter web dev --port {ports.http}"
ports = { http = 3000 }
needs = ["api"]

[services.api]
run = "pnpm --filter api dev"
ports = { http = { port = 4000, pool = [4100, 4101] } }

[services.api.restart]
attempts = 3
delay = "2s"

[services.api.idle]
timeout = "1h"

[services.web.health]
path = "/api/health"
status = 200
timeout = "90s"

[services.web.env]
API_URL = "http://localhost:{services.api.ports.http}"
SESSION_COOKIE = "web_{worktree.slug}"

[services.api]
run = "pnpm --filter api dev --port {ports.http}"
ports = { http = 4000 }

[services.worker]
run = "pnpm --filter worker start"

[services.db]
compose = "postgres"
ports = { db = 5432 }
env = { DB_PORT = "{services.db.ports.db}" }

[worktree]
copy = [".env", "certs"]
setup = ["pnpm install"]

[pinned.develop]

[pinned.staging.ports]
web = { http = 3200 }
```

## `[settings]`

| Key | Default | Meaning |
| --- | --- | --- |
| `health_timeout` | `"1m"` | How long `up` waits for a Service to become healthy before stopping it and exiting with 124. |
| `restart_attempts` | `5` | How many times in a row a Service that crashed is restarted before Procly gives up. `0` never restarts it. |
| `restart_delay` | `"1s"` | The delay before the first restart. It doubles before each next one. |
| `idle_stop` | `true` | Whether a Service that printed nothing and used almost no CPU for `idle_timeout` is stopped. |
| `idle_timeout` | `"30m"` | How long a Service must be idle to be stopped. |
| `port_range` | `"24000-24999"` | The Range, bounds included, from which Worktrees other than the Main worktree draw their Leases. The default sits below the ephemeral ports of Linux and macOS. |
| `lease_expiry` | `"30d"` | How long a Lease that no Service used is kept. Past it, the Lease is dropped and its port returns to the Range. Leases of Pinned branches never expire. |
| `grace_period` | `"10m"` | How long the container of a Compose service keeps running once no Worktree needs it, see [Compose services](#compose-services). |
| `isolation` | none | The Isolation mode of every Compose service that sets a `driver` and no `isolation` of its own, `"shared"`, `"logical"` or `"isolated"`, see [Isolation mode](#isolation-mode). Logical when unset. |
| `setup_timeout` | `"30m"` | How long each setup command of `procly worktree init` may run before its whole process tree is killed and `worktree init` exits with 124, long enough for a cold install. See [Worktree init](worktree-init.md). |
| `setup_progress_interval` | `"1m"` | How often a setup command of `procly worktree init` that is still running prints its elapsed time and the path of its log on stderr, at most once per second. See [Worktree init](worktree-init.md#a-long-setup). |
| `driver_timeout` | `"5m"` | How long one command of a Driver (`ready`, `check`, `create`, `copy`, `drop`) may run in the container before `procly up` gives up on it and exits with 125, or `procly gc --apply` reports the resource it was dropping as not deleted. |
| `portless` | `false` | Whether each Lease `procly up` prints as an `http://` URL is aliased to a stable [Portless](https://github.com/vercel-labs/portless) name, see [Portless aliases](#portless-aliases). |
| `compose_file` | none | The compose file of the Repository, as a path relative to the root of the Worktree, such as `"apps/api/docker-compose.yml"`, which every Compose service runs from in place of the compose file at the root. Set it in `procly.toml` or `procly.local.toml`: the user settings refuse it, since it names a file of one Repository. See [The compose file](#the-compose-file). |

Durations are written as `procly run --timeout` accepts them: `500ms`, `90s`, `5m`, `1h`, `30d`, or a bare number of seconds.

## `[services.<name>]`

A Process service (`run`) or a Compose service (`compose`). The name is the one given to `procly up` and `procly down`. A Service sets exactly one of `run` and `compose`, and a key that belongs to the other kind is an error.

| Key | Required | Meaning |
| --- | --- | --- |
| `run` | one of `run` and `compose` | The command, run by `/bin/sh -c` at the root of the Worktree, in its own process group, with the environment of the `procly up` that started it. Each `{ports.<name>}` in it is replaced with the leased port of that Port name, for tools that ignore `PORT`. |
| `compose` | one of `run` and `compose` | The service of the compose file of the Repository this Service maps to, see [Compose services](#compose-services). |
| `ports` | no | The declared port of each Port name, such as `{ http = 3000, metrics = 3001 }`, or a table with the declared port, as `port`, and either of 2 optional keys: `pool`, a Pool, such as `{ http = { port = 3000, pool = [3100, 3101] } }`, and `foreign`, for a port a process Procly does not start listens on, such as `{ http = 3000, test = { port = 3001, foreign = true } }`, see [A port for a test runner](#a-port-for-a-test-runner). A Port name is made of lowercase letters, digits and underscores. A Service without ports, such as a queue worker, is healthy once it has stayed alive for 2 s after it started. With no port to answer, staying alive is what tells it from a Service that died on its first error, such as a dev server on a fixed port that another Worktree holds already: one that exits within those 2 s makes `up` exit with 3 and its recent output. So `up` of such a Service, and of a Service that needs it, takes 2 s more. |
| `env` | no | The Derived variables of the Service, see [Derived variables](#derived-variables). |
| `needs` | no | The names of the Services to start first, such as `["db", "api"]`. See below. |
| `covers` | no | The names of the Services this Process service covers, which makes it a Group. See [Groups](#groups). |
| `stop_signal` | no | The signal that stops a Process service or a Group, `"SIGTERM"` (the default) or `"SIGINT"`. See [How a Service is stopped](#how-a-service-is-stopped). |

### `needs`

`procly up web` starts what `web` needs before `web`, each one only once the Service before it is healthy, and then waits for `web` itself. A need that already runs is reused, and a need of a need is started too. Stdout holds the line of the Service you asked for alone, and stderr holds one line for each of its needs, such as `api started http://localhost:4100 port 4100 (needed by web)`.

If a need does not become healthy, `up` stops there and exits with the code of that failure (3, 4 or 124). The Service you asked for is not started. A need that is not declared, or needs that loop back to each other, make `up` fail with 125 before anything starts.

`needs` is about starting. `procly down web` leaves what `web` needs running, and a restart of `web` does not start its needs again.

### The directory of a Service

The directory of a Process service is where the `cd` or `pushd` commands at the head of its `run` lead, read as the Guard reads them: a relative path from the root of the Worktree, or an absolute path inside the Worktree, symbolic links resolved. A `run` that starts with no `cd`, such as `bun run dev`, runs from the root of the Worktree. `run = "cd apps/web && bun run dev"` runs from `apps/web`. When `procly up` or `procly restart` starts the Service and a Foreign process listens from that directory, the answer warns of it, see [Foreign processes](daemon.md#foreign-processes). A `cd` that leads out of the Worktree, or to the home directory, gives the Service no directory and no warning. A Compose service and a Group have none. There is no key to declare it.

### How a Service is stopped

`procly down`, and everything else that stops a Process service or a Group, sends the stop signal of the Service to the process group of the process it started, then, once that process has ended, to the other process groups of the Service. No group gets it twice. What still runs after 5 s, the stop timeout, gets `SIGKILL`. A process that left the session of the Service with `setsid` is no longer part of it and survives, see [How it works](../README.md#how-it-works). `procly down` then says so on stderr, `down --json` lists the Service under [`killed`](json.md#down), and `daemon.log` names it whatever stopped it:

```text
procly: api did not stop on SIGTERM within 5s and was killed, if Ctrl-C stops it, set stop_signal = "SIGINT" on it in procly.toml
```

A stop takes those 5 s when a process ignores the signal or handles it without ending, or when one started while the Service stops, which may have missed the signal, does not end on its own.

The dev server of AdonisJS 6 is one of those. On `SIGTERM`, `node ace serve --hmr` and `--watch` close the HTTP server, and their file watchers keep them running. `SIGINT`, which Ctrl-C sends, ends them in under 1 s:

```toml
[services.api]
run = "node ace serve --hmr"
ports = { http = 3333 }
stop_signal = "SIGINT"
```

- With `SIGINT`, the server ends as it does on Ctrl-C, without the `terminate` hooks AdonisJS runs on `SIGTERM`. Keep `SIGTERM` for a Service that cleans up on it.
- `/bin/sh` has a command started with `&` ignore `SIGINT`. Unless it handles the signal itself, as Node.js does, such a command in `run` is only ended by the `SIGKILL` of the stop timeout when `stop_signal` is `"SIGINT"`.
- A Service keeps the signal it was started with until it stops, after a restart of the Daemon too: a changed `stop_signal` takes effect on the next start.
- A Group is stopped with its own `stop_signal`. The one of a Service it covers counts only when that Service runs on its own.
- A Compose service refuses the key, its compose file has a `stop_signal` of its own.

## Groups

A Group is a Process service that covers other Services. It runs one command, usually the monorepo-wide dev command, as one unit, so a team can adopt Procly without splitting that command into one per Service. The Services it covers stay declared with their own Port names, Derived variables and health settings, which is where the Group takes its Leases and variables from.

```toml
[services.web]
run = "pnpm --filter web dev --port {ports.http}"
ports = { http = 3000 }
env = { WEB_URL = "http://localhost:{services.web.ports.http}" }

[services.api]
run = "pnpm --filter api dev --port {ports.http}"
ports = { http = 4000 }

[services.dev]
run = "turbo dev"
covers = ["web", "api"]
```

`procly up dev` starts `turbo dev` in a session and a process group of their own, with the environment of the caller and then, for every covered Service:

- Its Leases, as `PORT_<SERVICE>_<NAME>`, such as `PORT_WEB_HTTP` and `PORT_API_HTTP`. The plain `PORT` and `PORT_<NAME>` of a Service would collide between 2 covered Services, so a Group gets none of them. A Service name is written in upper case, every character that is not a letter or a digit becoming an underscore.
- Its Derived variables, such as `WEB_URL`.
- `PROCLY=1` and `PROCLY_SERVICE`, the name of the Group.

The Group is healthy once every covered Service answers its health check on its Lease, as it would on its own. If one never does, `up` stops the tree of the Group and exits with 124. A Group whose covered Services declare no port has nothing to probe, and is healthy once it has stayed alive for 2 s, as a Service without ports. A Port mismatch on any Lease is reported as for a Service, and names each covered Service with its own Lease and the ports seen for it. A port is tied to a covered Service when it is one of its Leases or its declared port, and a port that is neither for any of them is named apart:

```text
procly: service dev listens on ports other than the Leases of the Services it covers (Port mismatch): api on port 3000 instead of its Lease, port 24004, web on port 3001 instead of its Lease, port 24005, its process tree was stopped
```

`procly env dev` prints the same variables without starting anything.

A limit of Groups: Procly cannot tell which covered Service listens on which Lease. The Group runs one command, and a covered Service declares no command, directory or process of its own, so the processes of the tree that listen cannot be attributed to a covered Service, other than by the port it declares. If 2 covered Services listen each on the Lease of the other, for instance because each Service reads its port from its own `.env` file where the ports are swapped, the Group is healthy, since every Lease is listened on by its tree, and `up` reports for each covered Service the Lease it was granted, not the port it listens on. Have each Service read its port from `PORT_<SERVICE>_<NAME>`, which the Group injects, rather than from a file of its own, and check the URLs `procly up` prints when the declared ports change.

A Group and the Services it covers never run side by side in one Worktree:

- `procly up web` while `dev` runs starts nothing and answers `web reused (via dev) http://localhost:3000 port 3000`, with the Lease of `web`.
- `procly up dev` while `web` or `api` runs on its own is refused with exit code 5, a Conflict, and nothing is started or stopped, not even what `dev` needs. The message names the command that stops each of them, such as `procly down web`, to run first. The same holds for any `up` or `restart` whose start order holds `dev` while it does not run, or restarts `dev` itself. Up to v0.5.0 it exited with 125, and up to v0.5.1 what came before `dev` in the start order was started or stopped, see [exit codes](exit-codes.md).
- `procly down web` while `dev` runs is refused with exit code 125 and points to `procly down dev`, since `web` is not a process of its own.
- `procly up dev` prints, after the line of `dev`, the line `procly up web` would print for each Service it covers, in the order of `covers`, with the outcome of `dev`: `web started (via dev) http://localhost:3000 port 3000`, then `api started (via dev) http://localhost:4000 port 4000`. A covered Service without a port prints its name, outcome and Group alone. The lines are on stdout like the line of `dev`, and `procly up` without a Service and `procly restart dev` print them the same way after the line of `dev`, `restart` with `restarted`. Up to v0.5 `procly up dev` printed `dev started` alone, and the change is recorded here since the CLI output is public interface (ADR 0009). With `--json` they are rows with `via` set to `dev`, see [JSON output](json.md#up).
- `procly up dev` forgets the ended rows of the Services it covers, since the Group now stands for them. `procly status` then lists `dev` and no row of `web` or `api`, so that no ended row offers a Restart that would restart the whole Group. It lists them under the line of `dev` instead, as `covers web http://localhost:3000 port 3000`, while `dev` runs, and under `covers` on the row of `dev` with `--json`, see [JSON output](json.md#status). An ended Group lists none. The ended rows of the Services it does not cover stay.
- `procly logs web` while `dev` runs prints the output of `dev`, every process it started included, since the Group is the one process that prints. A line on stderr says so before the output, `procly: web is covered by the Group dev, this is the output of dev, every process it started included`, and stdout stays what `procly logs dev` prints. `--follow` prints the line once. With `--json` the Group is the [`group` key of the document](json.md#logs) instead of the line.
- A process of the tree of `dev` that is none of the Services it covers, such as a queue worker the same root script starts beside the covered Services, has no line in `up` nor in `status`, since no Service declares it. Its output is in `procly logs dev`, with the output of every other process `dev` started.

`up dev` starts what `dev` needs and what the Services it covers need, but not the covered Services. A need that points to a Service of the same Group is the Group itself, and a Service outside the Group that needs a covered Service starts the Group instead, since a Group never starts over a covered Service that runs alone. A Group refuses `ports`, `env`, and the `health` keys `port`, `path` and `status`, which are the ones of the Services it covers, and `health.timeout` is its own. It does not need a Service it covers, and it covers at least 1 Service, each one a declared Process service that is not itself a Group, and no Service is covered by 2 Groups. The Leases of a covered Service count as used as long as its Group runs, and are dated again when it ends.

### A Group whose Services read their port from a file

A Service that reads its port from a file of its own, such as `PORT=3001` in its `.env`, listens on that port in every Worktree. In the Main worktree that is its Lease. In a secondary Worktree the Lease is another port, the Group fails at once with a Port mismatch, and 2 Worktrees running the Group would fight over the same port. Pick one of these:

- Have each Service read its Lease from `PORT_<SERVICE>_<NAME>`, which the Group injects, such as `PORT_WEB_HTTP`, and fall back to its own file when the variable is unset. With Next.js, `next dev --port ${PORT_WEB_HTTP:-3001}` in the `dev` script of `web`.
- When the task runner filters the environment, let those variables through. With Turborepo, follow [the recipe for a turbo monorepo](#a-turbo-monorepo).
- Or start the Services one by one, `procly up api` then `procly up web`. Each one then gets `PORT` on its own, the variable most dev servers already read.

`procly init` says so above the Group it proposes, and names on stderr the Services whose port it sees written in their `dev` script or in a `.env.example`. For a Group over turbo it also says when `turbo.json` does not pass `PORT_*` through, see [Proposing a configuration](init.md#the-root-script-of-a-monorepo).

#### A turbo monorepo

Turborepo in strict mode passes a task only the variables its `turbo.json` lists, and a Service that reads `PORT` does not read `PORT_API_HTTP`. These 3 changes let 2 Worktrees run the Group side by side, here for the Services `api` and `web`:

```diff
 turbo.json
-  "globalPassThroughEnv": ["CI"]
+  "globalPassThroughEnv": ["PORT_*", "CI"]
 apps/api/package.json
-  "dev": "node ace serve --hmr"
+  "dev": "PORT=${PORT_API_HTTP:-$PORT} node ace serve --hmr"
 apps/web/package.json
-  "dev": "next dev"
+  "dev": "PORT=${PORT_WEB_HTTP:-$PORT} next dev"
```

List `PORT_*` under `globalPassThroughEnv`, or the `passThroughEnv` of the task, rather than under `globalEnv` or `env`. Turborepo documents that [passthrough values do not contribute to hashes for caching](https://turborepo.dev/docs/reference/configuration#globalpassthroughenv), while those 2 other keys do. A port does not change what a task builds, so a Worktree with other ports has no reason to miss the cache.

Each script gives its package the Lease of its Service as the `PORT` it reads. When `PORT_API_HTTP` is unset, as under `procly up api`, which sets `PORT` itself, the script passes on the `PORT` it was given. Run outside Procly with no `PORT` in the shell, it sets `PORT` to an empty value, so check that the package then still reads its own file.

## `procly up` without arguments

`procly up` starts every declared Service that no Group covers, each one after the Services it needs, and waits for each to be healthy before the next one starts. A Group stands for the Services it covers. Before the first start, `up` checks the whole order, and starts nothing when a start would be refused for the [declared port](#when-the-declared-port-changes) of a Process service or a Group, or for a [Group](#groups) over a Service it covers that runs on its own. A Compose service is checked only when it starts. It replaces the monorepo-wide dev command, with the Leases and the environment of each Service. Stdout holds one line per Service, in the order they came up, `started` or `reused`, with each of its Leases, see [What `procly up` prints](#what-procly-up-prints). A Service that does not become healthy stops the sequence and `up` exits with its code (3, 4 or 124), as for a single Service. An empty configuration makes it fail with 125. With `--json`, the document lists the same Services in the same order under `services`, see [JSON output](json.md#up).

## Compose services

A Compose service maps to a service of the compose file the Repository already has, which Procly never modifies (ADR 0004). `procly up db` runs `docker compose up --detach --wait` for that service and nothing else: Procly does not define a container, and it uses only the `docker compose` v2 CLI.

```toml
[services.db]
compose = "postgres"
ports = { db = 5432 }
env = { DB_PORT = "{services.db.ports.db}" }
```

```yaml
# compose.yaml
services:
  postgres:
    image: postgres:17
    ports:
      - "${DB_PORT:-5432}:5432"
```

| Key | Default | Meaning |
| --- | --- | --- |
| `compose` | none | The name of the service in the compose file. |
| `env` | none | The Derived variables of the Service, rendered and handed to `docker compose` for the compose file to interpolate, see [Derived variables](#derived-variables). `PORT_<NAME>` is always set too. |
| `grace_period` | `settings.grace_period` | How long the container keeps running once no Worktree needs it. An Isolated container has none. |
| `driver` | none | The Driver that creates a Logical resource per Worktree inside the container, see [Logical resources and Drivers](#logical-resources-and-drivers). |
| `resources` | none | The Logical resources each Worktree gets, required with `driver` and an error without it. |
| `isolation` | `settings.isolation`, else Logical with a `driver` | `"shared"`, `"logical"` or `"isolated"`, see [Isolation mode](#isolation-mode). `"logical"` needs a `driver`. |
| `retention` | `"keep"` | The Retention policy of an Isolated container, what happens to it and its volumes once its Worktree is removed: `"keep"`, `"delete"` or a duration such as `"7d"`, see [Retention policy](#retention-policy). An error on a Shared or Logical Service. |

`restart`, `idle` and `stop_signal` are for Process services and are errors on a Compose service. `needs` and `health` work as they do for a Process service, `up` waits until the container runs, or is healthy when the compose file defines a health check, and then until the health check of Procly passes.

The container is in Shared mode when the Service sets no `driver`, and in Logical mode when it does unless `isolation` says otherwise, see [Isolation mode](#isolation-mode) and [Logical resources and Drivers](#logical-resources-and-drivers). In both, one container serves every Worktree of the Repository, from the compose file of the Main worktree and under the compose project name that file gives. Its Leases are the ones of the Main worktree, so every Worktree reads the same ports, from `procly up` and from `procly env`. A Pinned branch never changes them, and they do not expire while the container runs, nor right after it stops. The Leases reach the compose file through the environment of `docker compose`: `PORT_<NAME>`, `PORT`, the Derived variables of the Service, `PROCLY` and `PROCLY_SERVICE`. The compose file must publish each Lease, which Procly checks with `docker compose config`, and `procly up` fails with 125 naming the variables the compose file may interpolate when it does not. A Service set to `isolation = "isolated"` runs one container per Worktree instead, on the Leases of that Worktree, see [Isolated mode](#isolated-mode).

Containers of Shared and Logical Services are counted by Worktree. The first `procly up` starts the container (`started`), a `procly up` from any Worktree while it runs is a Reuse (`reused`). `procly down` lets the Worktree go of the container and prints how many other Worktrees still need it, or when it stops. Once the last Worktree let go, the container stops after the Grace period with `docker compose stop`: it is never removed, and its volumes are kept. A `procly up` before the Grace period ends keeps it running, unless its declared port changed meanwhile, see [When the declared port of a container changes](#when-the-declared-port-of-a-container-changes). A Worktree needs the container from its `procly up` until its own `procly down db` or `procly down`: stopping a Service that needs `db` leaves `db` counted, as `needs` is about starting. One limit in v0.1: `docker compose up` also starts the `depends_on` services of the compose file that do not run yet, and Procly neither counts nor stops them. When the Grace period of the Service ends, only its own container stops, and those dependencies keep running until a `docker compose stop` of their own. Procly cannot tell whether another compose service, or a developer, still needs them, and it never stops a container it does not own. Declare such a dependency as a Compose service of its own, listed in `needs`, to have it counted and stopped like any other.

`procly up` fails with 125 and a message that names what to install when `docker` is not on the `PATH` of the command or `docker compose` is not v2. When `docker` answers `unknown flag` or `docker: unknown command` instead, it found no compose plugin, which may well be installed: the message names the `HOME` and `DOCKER_CONFIG` that `docker` ran with rather than a page to install it from, see [When docker finds no compose plugin](doctor.md#when-docker-finds-no-compose-plugin). The Daemon records each container it started or adopted in `containers.json` of its state directory, with the Worktrees that need it and the end of a running Grace period, so a Daemon that exits or crashes leaves its containers running and the next Daemon resumes their counts and Grace periods, see [The Daemon across crashes and sessions](daemon.md#containers-after-a-crash-or-a-restart). A Worktree whose directory no longer exists, removed without `procly down`, stops counting. `procly status` does not list the Shared and Logical containers, which serve every Worktree, only Process services, Groups, Jobs and the Isolated containers of the Worktree, see [Isolated mode](#isolated-mode) and [JSON output](json.md#status).

### The compose file

By default the Compose services run from the compose file at the root of the Worktree, the first of `compose.yaml`, `compose.yml`, `docker-compose.yaml` and `docker-compose.yml` that exists there, with its override file, as `docker compose` finds it. A Repository whose compose file lives in a subdirectory, as in a monorepo, declares it in `[settings]`:

```toml
[settings]
compose_file = "apps/api/docker-compose.yml"

[services.db]
compose = "postgres"
ports = { db = 5432 }
env = { DB_PORT = "{services.db.ports.db}" }
```

- The path is relative to the root of the Worktree and stays inside it: an absolute path, or one that climbs out with `..`, makes every command fail with 125 naming the setting. The user settings refuse it with the same exit code, since a file of one Repository would be looked for in every Repository.
- Procly gives the file with `--file` to the `docker compose` commands that start or stop a container: `procly up`, `down`, `restart`, `eject`, `worktree release` and the end of the Grace period. `procly logs` of a container that does not run gives it too. In Shared and Logical mode the file is the one of the Main worktree, in [Isolated mode](#isolated-mode) the one of each Worktree, at the same path. `procly logs --follow` names a command that carries the same `--file`. A container that runs is found, and its output read by `procly logs`, by its project name alone, so a file that moved, changed or needs a variable that is no longer set never hides it.
- A container is stopped with the declared file, since `docker compose` runs the `pre_stop` hooks of a service only when it reads them there. When `docker compose` cannot read the file any more, or no longer finds the service in it, Procly stops the container by its project name alone, without its `pre_stop` hooks, and `daemon.log` says so. A `pre_stop` hook that fails keeps the container running, as with `docker compose stop`. No hook runs either without the setting, nor for the Isolated container of a removed Worktree, whose file is gone with it.
- `docker compose` takes the directory of the file as the directory of the project, as it does for `cd apps/api && docker compose up`: the relative paths of the file, its `.env` file and the project name it gives when it sets no `name` come from that directory. Given a file, `docker compose` reads no override file next to it, and `--file` wins over a `COMPOSE_FILE` of the environment.
- Without the setting, a `COMPOSE_FILE` of the caller names the file, see [The environment of docker compose](#the-environment-of-docker-compose). The setting is the way to make every caller agree on it.
- A container started from that file outside Procly is found and adopted as one started from the root, see below.
- The container of a Service that runs keeps the compose file it started from until it stops: a changed `compose_file` takes effect on the next start, after `procly down` and the end of the Grace period, or after `procly eject`.
- `procly doctor` fails its `compose_file` check when a Compose service cannot find the declared compose file, naming the path it looked at. Without the setting the check never fails, and its message names this setting when a compose file sits below a root that holds none, see [Checking the installation](doctor.md). The Guard sends a `docker compose` command on the declared file to `procly up` of the Compose services, see [Agents](agents.md).

### The environment of docker compose

Procly runs `docker compose` in the environment of the `procly up` that starts the container, with the variables it injects into the Service on top. The `COMPOSE_*` variables of that shell count as they do for a `docker compose up` run by hand: `COMPOSE_FILE`, `COMPOSE_PROJECT_NAME` and `COMPOSE_PROFILES` reach it, and Procly filters none of them.

While the container runs, only the variables it started with count: `procly down`, the end of the Grace period and `procly logs` use its project name and its environment, whatever the shell or the Worktree that asks. After a restart of the Daemon, they use what the record of the container keeps of that environment, its `COMPOSE_*` variables included, see [The Daemon across crashes and sessions](daemon.md#containers-after-a-crash-or-a-restart). Any other variable the compose file requires is missing then, see [The compose file](#the-compose-file) for how the container is stopped. A `procly up` that answers `reused` changes nothing for the container, even from a shell with another `COMPOSE_FILE`.

Once the container has stopped, `procly logs` reads it in the environment of the last `procly up` of the Service in the Worktree, or in the one of the shell that asks when the Daemon holds none, as after a restart of the Daemon.

### Containers started outside Procly

A container started without Procly, by a plain `docker compose up` for instance, is a Foreign process until `procly up` finds it. Procly never stops or removes a running container it does not own, and only tells which command does. A stopped container of the service is the service's own, whoever created it: `procly up` starts it again through `docker compose up`, which recreates it on the Leases when its configuration differs, its volumes kept.

- Adoption: a running container whose compose labels name the project of the compose file of the Main worktree and the service the Service maps to, exactly, and which publishes every Lease of the Service, is adopted. `procly up` answers `reused` once the health check of Procly passes, and from then on Procly counts it and stops it after its Grace period like a container it started. A container of `docker compose run` is never adopted. When the declared port of the Main worktree is held by that container, it is the Lease, so a container started with the defaults of the compose file is adopted on the port it already uses. An adoptable container that does not pass the health check within its timeout is left running, and `procly up` fails with 125.
- Conflicts: `procly up` exits with 5 and starts nothing when a Lease of the Service is held by another container or process, when a container that compose did not create for the service holds its container name (the `container_name` of the compose file, or `<project>-<service>-1`), or when the container of the service runs with matching labels on other ports than its Leases. Each conflict is one line on stderr, with the command that frees what the Service needs, such as `docker stop <container>`, `kill <pid>`, `docker rm --force <container>` for a container name, or `docker compose --project-name <project> stop <service>`. Run it yourself and run `procly up` again.

```text
procly: service db needs what runs outside Procly, which Procly never stops:
  port 5432 of its Lease is held by container legacy-postgres started outside Procly, stop it with `docker stop legacy-postgres`
```

`docker compose up` itself may find the container name of the service in use when the Docker engine is still creating that container for an `up` a health timeout cut short, since the lookup before `up` could not list it yet. Procly then waits for the container to be listed and runs `docker compose up` once more, which starts it. The wait counts in the health timeout, so a container that never shows up ends as a health timeout. A container that is not the service's own holding the name is reported as a conflict like any other.

A port held by a process `lsof` cannot see, such as one of another user, is reported with the `lsof` command that finds it. Procly never tells to kill the Docker engine, it names the container that publishes the port instead. When only the engine listens on the port and `docker ps` does not answer within 5 s, as on a busy engine, the container cannot be named: the line says so and gives the `docker ps` command that finds it, ``port 5432 of its Lease is held by a container Docker did not name in time, find it with `docker ps --filter publish=5432` ``. `procly doctor` names it the same way in its `leased_ports` check.

The Docker engine may close a published port a while after its container stopped, as Colima does. Since v0.5.2, `procly up` and `procly restart` wait up to 10 s for such a port, one that only the engine still listens on, before they report a conflict. They wait the same way for a port that answers while `lsof` cannot run or does not answer within 5 s, since it may be one being closed. This wait does not count in the health timeout of the service. A tunnel of your own opened with `ssh -L` on that port is therefore reported after those 10 s, since Procly cannot tell it from the one of Colima. `docker compose up --wait` does count in the health timeout of a Compose service, so one that does not become healthy in time is reported with how much of the timeout starting its container took: `procly: service db did not become healthy within 8s, 3856ms of it spent starting its container, its container was stopped`.

## Logical resources and Drivers

A Compose service that sets `driver` stays one container for every Worktree (Logical mode, ADR 0005), and each Worktree also gets its own Logical resources inside it, such as a Postgres database. The Driver creates them, `procly up` makes sure they exist, and the connection URL of each one reaches the Services as a Derived variable.

```toml
[services.db]
compose = "postgres"
driver = "postgres"
ports = { db = 5432 }
env = { DB_PORT = "{services.db.ports.db}" }

[services.db.resources.dev]
name = "app"

[services.db.resources.test]
name = "app_test"
seed = { template = "app_template" }

[services.api]
run = "pnpm --filter api dev"
needs = ["db"]

[services.api.env]
DATABASE_URL = "{services.db.resources.dev.url}"
TEST_DATABASE_URL = "{services.db.resources.test.url}"
```

A Service with `driver` declares at least one resource, and a Service with `resources` sets a `driver`. Both keys are for Compose services only.

| Key | Default | Meaning |
| --- | --- | --- |
| `name` | required, except for a Driver that numbers its resources | The name of the resource in the Main worktree. Any other Worktree appends `__` and its Worktree slug, so `app` is `app__app_other` in a Worktree in `app-other`, and 2 resources never share a name. It starts with a lowercase letter and holds lowercase letters, digits and underscores, never 2 in a row and none at the end, since it is put in commands run in the container. |
| `seed` | `"empty"` | The initial content of a new resource, see below. |

The key of the resource (`dev` and `test` above) is how templates name it. It follows the same rules as `name`. A Driver that numbers its resources, such as Redis, gives each one a number instead, so `name` is not set for it and is an error there, while a Driver that names its resources needs it.

### Seeds

A Seed applies when Procly creates the resource, never to one that exists already. A resource that exists is left as it is, whatever it holds. A Driver whose resources exist from the start, such as the Redis indexes, never has one to create, so a Seed never runs for it.

| Seed | Content of the new resource |
| --- | --- |
| `seed = "empty"` | Nothing, as the Driver creates it. |
| `seed = { template = "app_template" }` | A copy of the resource of that name, which must exist in the container and is used as it is written, without the Worktree slug. The Driver needs a `copy` command. For Postgres the template database must have no open connection. |
| `seed = { run = "pnpm db:migrate", timeout = "5m" }` | What a command leaves in the resource. It runs on the host, by `/bin/sh -c` at the root of the Worktree, as a Job, so its process tree is killed when it reaches `timeout` (`10m` by default). It receives `PROCLY_RESOURCE_URL`, `PROCLY_RESOURCE_NAME` and `PROCLY_RESOURCE`, the key of the resource, on top of the environment of the `procly up` and of the Service. |

A command Seed that fails, or reaches its timeout, drops the resource that same `procly up` just created, so that the next `procly up` seeds it again rather than finding it and keeping it empty. `procly up` then exits with 125, and the error and the Daemon log say that the resource was dropped, or the command to drop it when that failed. Procly never drops a resource that existed before the request. Apart from this, only `procly gc --apply` drops a resource, the one of a removed Worktree, see [Collecting Orphans](gc.md).

### Isolation mode

How a Compose service that sets a `driver` is separated between Worktrees is its Isolation mode, set by the first of these that has one:

1. `isolation` of the Service.
2. `isolation` in `[settings]`, which sets it for every Service with a `driver` of the Repository, Postgres ones included, or of all your Repositories from the user settings.
3. Logical.

| Mode | What every Worktree reads |
| --- | --- |
| `"logical"` | Resources of its own in the one container, such as a database or a Redis index. |
| `"shared"` | The resources of the Main worktree, under the names or the indexes the Main worktree has, so the Worktrees share the same data. They take no capacity of the container. |
| `"isolated"` | A container of its own, holding the resources under the names or the indexes the Main worktree has, see [Isolated mode](#isolated-mode). |

A Service without a `driver` has no resources to separate and stays Shared unless it sets `isolation = "isolated"` itself, a Repository-wide `"logical"` or `"isolated"` leaves it alone. Setting `isolation = "logical"` on a Service without a `driver` is an error, and so is `isolation` on a Process service.

Procly cannot tell whether an application reads its resource from the environment. One that hardcodes its Redis database stays on the one it names only in Shared mode, where the Worktrees share its data, or in Isolated mode, where each Worktree has a Redis of its own:

```toml
[services.cache]
compose = "redis"
driver = "redis"
isolation = "shared"
ports = { redis = 6379 }
resources = { main = {} }
```

### Isolated mode

A Compose service set to `isolation = "isolated"` runs one container per Worktree, for an application that cannot share one (ADR 0005). It is never the default: a Service with a `driver` gets it from its own `isolation` or from `[settings]`, and a Service without one only from its own `isolation`.

```toml
[services.cache]
compose = "redis"
isolation = "isolated"
ports = { redis = 6379 }
env = { REDIS_PORT = "{services.cache.ports.redis}" }
```

- Each Worktree runs its own container, from its own compose file, under a compose project name of its own: the Main worktree keeps the project name its compose file gives, as it keeps its declared ports, and every other Worktree uses that name followed by `-` and its Worktree slug, such as `app-app_login`. `docker compose --project-name app-app_login ps` shows it.
- Each Worktree has Leases of its own for the ports of the Service, drawn like the ones of a Process service: the Main worktree gets the declared port, any other Worktree the Pool and then the Range, or the ports of its Pinned branch. `procly up` and `procly env` give every Worktree its own, and `procly up` answers `started` or `reused` with their URLs, like any other Service.
- Named volumes belong to the project, so each Worktree has its own data. A volume the compose file gives a fixed `name`, or a bind mount, is still shared, Procly does not look at volumes.
- `procly down` stops the container of the Worktree at once, with `docker compose stop`, and prints `db stopped`: there is no Grace period, nobody else needs it. The container is never removed and its volumes are kept, until the Worktree is removed and `procly gc --apply` or its [Retention policy](#retention-policy) removes them, see [Collecting Orphans](gc.md). A `procly down` in any Worktree also stops the containers of the Worktrees whose directory no longer exists, removed without `procly down`, and so does the next Daemon when it finds one at its start.
- `procly status` lists the Isolated containers of the Worktree, `procly logs` reads the one of the Worktree, and `procly eject` stops the one of the Worktree and keeps it with its volumes, while `procly eject --repository` stops every one of the Repository.

The limits of the mode:

- A compose file that fixes the name of the container (`container_name`), or the name of a network the service joins (a `name` under `networks`, an `external` network included), cannot run once per Worktree. Procly reads it from `docker compose config` and `procly up` fails with 125 before it starts anything, naming the offending line, such as `compose.yaml:7: container_name: legacy-redis`, or the setting alone when the compose file interpolates it. The same compose file still runs Shared or Logical.
- The container starts alone, with `docker compose up --no-deps`: a `depends_on` service would be started again in the project of the Worktree, on the ports the containers of the Repository already hold. Declare such a dependency as a Compose service of its own, listed in `needs`.
- The container runs on a network of its own project, so it cannot reach the containers of other projects by their service name, the Shared and Logical containers of the Repository included. It reaches them through their Leases on the host, as a Process service does.
- Every Worktree that runs the Service runs one more container, with the memory it takes.
- With a `driver`, each container holds the resources under the names or the indexes the Main worktree has, which its Driver creates in it as in Logical mode.

#### Retention policy

`retention` declares what happens to the container of a Worktree and its volumes once the Worktree is removed. Procly never deletes data on its own inference, so a policy other than `"keep"` is a deletion you declare (ADR 0004):

```toml
[services.db]
compose = "postgres"
isolation = "isolated"
retention = "7d"
```

| Value | What the Daemon does once it finds the Worktree removed |
| --- | --- |
| `"keep"`, the default | Nothing. The container and its volumes stay until `procly gc --apply` removes them. |
| `"delete"` | Removes them at once. |
| A duration, such as `"12h"` or `"7d"` | Removes them that long after it found the Worktree removed. The duration takes `ms`, `s`, `m`, `h` or `d`, a bare number meaning seconds. |

The Daemon finds a Worktree removed when it starts and reconciles what the previous Daemon left, and on every `procly worktree release`, in any Worktree. A Worktree is removed as [`procly gc`](gc.md#what-is-an-orphan) tells it: git no longer lists it, and the container is an Orphan. So a container is never removed while it runs, while git still lists its Worktree, even as prunable, when its Worktree was on a Pinned branch, or when another Worktree uses its compose project. It is removed as `gc --apply` removes it, with `docker container rm --force --volumes`, then its volumes with `docker volume rm`, and the networks compose created for its project with `docker network rm`, as soon as no container of the project is left. A network another container is still attached to is kept and logged.

The Daemon writes when it found the Worktree removed in `isolated.json` of its state directory, so a pending deletion survives a restart of the Daemon: the next one removes the container when it is due, at once if it is already past, and never earlier. A Worktree that git lists again before then keeps its container, and the delay starts over if it is removed again. The policy that applies is the one the Worktree declared when its container last came up, with `procly up`, since `procly.toml` goes with the Worktree.

The Daemon log tells when it found the Worktree removed, `the Worktree /home/me/app-login is removed, retention policy 7d of service db deletes the isolated container of service db of /home/me/app-login`, and each deletion with the policy that caused it, `retention policy 7d of service db deleted isolated container db (compose project app-app_login, service postgres) of /home/me/app-login`. A deletion that fails, Docker failing or not answering, is logged too, and tried again a second later, then less and less often, every 5 minutes at most, until it succeeds, as well as on the next reconciliation or Worktree release. Meanwhile the container stays an Orphan for `procly gc`. While Docker does not tell which volumes the container has, neither is removed, so that no volume is left behind.

`retention` on a Shared or Logical Service, whose container holds the data of every Worktree, or on a Process service, is an error, and `procly up` fails with 125.

### Where resources are created

`procly up` creates the resources of its own Worktree once the container is healthy, whether it started the container or found it running for another Worktree. It waits for the Driver to find the container ready (`ready`, up to the health timeout), then for each resource it runs the Driver's `check` and, when the resource is absent, its `create` or `copy`. Resources are created one container command at a time, so 2 Worktrees running `procly up` together never race, and they wait for each other, a command Seed included. A container that was just started for no other Worktree and cannot hold the resources is stopped again, as for a failed health check. One that other Worktrees already need keeps running.

The URL of a resource is worked out from the Lease of the Service and the name of the resource, so `procly env` and the Env file show it without starting anything. A template reads it with `{services.db.resources.dev.url}`, and the name with `{services.db.resources.dev.name}`, see [Derived variables](#derived-variables).

### Drivers

A Driver is a TOML file named after the technology. Postgres ships with Procly as `postgres.toml` in the same format, so a new technology is a file, with no new release. Procly reads `<name>.toml` from the first of these places that has it, in the Worktree that runs `procly up`:

1. `.procly/drivers/` at the root of the Worktree, versioned with the Repository.
2. `drivers/` in the directory that holds the user settings, next to `config.toml`.
3. The Drivers bundled with Procly.

| Key | Required | Meaning |
| --- | --- | --- |
| `url` | yes | The connection URL. `{resource}` is the name of the resource, `{port}` the Lease the health check of the Service probes, and `{ports.<name>}` the Lease of a Port name. The host is written in the URL, usually `localhost`. |
| `check` | yes | A command that succeeds when the resource exists and fails when it does not. A `check` that cannot run at all (the container does not answer, or the command runs past its time limit) is an error, never read as an absent resource. |
| `create` | yes | A command that creates an empty resource, and fails when it exists already. `check` decides whether to run it, and the drop of a failed Seed relies on it never meeting a resource that was there before. |
| `copy` | no | A command that creates `{resource}` as a copy of `{template}`, needed by the Seed `template`. |
| `drop` | yes | A command that removes the resource, run to undo a resource whose Seed failed, and by `procly gc --apply` on the resources of a removed Worktree, see [Collecting Orphans](gc.md). |
| `ready` | no | A command that succeeds once the container accepts the commands above. Procly runs it every quarter of a second until it succeeds. |
| `max_length` | no | The longest name the technology accepts. A longer name is an error rather than silently cut, which would make 2 Worktrees share a resource. |
| `index` | no | `true` when the resources are the numbers 0 to `capacity` minus 1, which Procly hands out one per resource and Worktree, so `{resource}` is a number. It needs a `capacity` and has no `max_length`. |
| `capacity` | with `index` | How many resources the container holds. With `index`, Procly allocates at most that many and fails with a clear error past it, see [Numbered resources](#numbered-resources). Without it, the value is read and not enforced. |

Commands run in the container of the Compose service with `docker compose exec`, by `sh -c`. `{resource}` and `{template}` are replaced by the names, which hold only lowercase letters, digits and underscores, and every other brace is left alone, so `${POSTGRES_USER}` reaches the shell of the container. A command that runs past `settings.driver_timeout`, 5 minutes by default, is stopped. An unknown key in a Driver file is an error, and so is a Driver that no place holds, which names the places searched.

The bundled Postgres Driver creates one database per resource with `createdb`, as the user `${POSTGRES_USER:-postgres}` of the container, and builds `postgresql://postgres:postgres@localhost:{port}/{resource}`. A Repository whose container uses other credentials copies the file to `.procly/drivers/postgres.toml` and edits the URL.

### Example: a Driver for an S3-compatible store

Procly bundles no Driver for an S3-compatible object store. This one creates one bucket per resource and Worktree. Save it as `.procly/drivers/s3.toml` at the root of the Repository, or in `drivers/` next to the user settings, and set `driver = "s3"` on the Compose service that runs your store.

```toml
# One bucket per resource in an S3-compatible store.
#
# It expects, inside the container:
#   - the MinIO client, `mc`, on the PATH,
#   - the store listening on port 9000 of the container, the port the commands below reach,
#   - the variables S3_ACCESS_KEY and S3_SECRET_KEY, set by the `environment` of the service in the compose file. The secret must
#     not hold a character that is special in a URL.

# The endpoint, not a bucket: a bucket name holds no underscore, and the name of a resource does in every Worktree but
# the Main one. The application reads the bucket name from {services.<service>.resources.<key>.name}, see below.
url = "http://localhost:{port}"

# The longest bucket name S3 accepts. The commands turn each underscore into a hyphen, which keeps the length.
max_length = 63

ready = 'MC_HOST_local="http://${S3_ACCESS_KEY}:${S3_SECRET_KEY}@localhost:9000" mc ls local'

check = '''
bucket=$(printf %s '{resource}' | tr _ -)
MC_HOST_local="http://${S3_ACCESS_KEY}:${S3_SECRET_KEY}@localhost:9000" mc stat "local/$bucket"
'''
create = '''
bucket=$(printf %s '{resource}' | tr _ -)
MC_HOST_local="http://${S3_ACCESS_KEY}:${S3_SECRET_KEY}@localhost:9000" mc mb "local/$bucket"
'''
drop = '''
bucket=$(printf %s '{resource}' | tr _ -)
MC_HOST_local="http://${S3_ACCESS_KEY}:${S3_SECRET_KEY}@localhost:9000" mc rb --force "local/$bucket"
'''
```

The compose file publishes the Lease and defines the 2 variables, with the image you run in place of the comment:

```yaml
services:
  store:
    # image: the S3-compatible image you run, with `mc` inside
    ports:
      - "${PORT_API}:9000"
    environment:
      S3_ACCESS_KEY: dev-access-key
      S3_SECRET_KEY: dev-secret-key
```

The Service that uses it declares the bucket as a resource, and hands the application the endpoint and the bucket name:

```toml
[services.store]
compose = "store"
driver = "s3"
ports = { api = 9000 }

[services.store.resources.assets]
name = "assets"

[services.web]
run = "pnpm --filter web dev"
needs = ["store"]

[services.web.env]
S3_ENDPOINT = "{services.store.resources.assets.url}"
S3_BUCKET_NAME = "{services.store.resources.assets.name}"
```

Things to know before you rely on it:

- It is not tested in CI beyond the fact that the file loads as a Driver. Nothing checks that the commands work against your image, so run `procly up` once against it and read the result.
- The name Procly gives a resource holds underscores in every Worktree but the Main one, `assets` there and `assets__app_other` in a Worktree in `app-other`, and a bucket name cannot. The commands replace each underscore with a hyphen, so that Worktree gets the bucket `assets--app-other`. The application makes the same replacement on `S3_BUCKET_NAME`, since the URL cannot carry the bucket for the reason given in its comment.
- A bucket name holds 3 to 63 characters, so `name` has at least 3 in the Main worktree. The `max_length` of 63 refuses a longer name instead of cutting it. Some stores also reserve a few suffixes such as `-s3alias`, which a Worktree slug can reach, so check the rules of yours.
- `drop` removes the bucket with every object in it.
- The Driver has no `copy`, so a resource cannot use the Seed `template`. `empty` and a command Seed work, and the command receives the name with its underscores in `PROCLY_RESOURCE_NAME`, so it applies the same replacement before it addresses the bucket.
- For another client, such as the AWS CLI with `--endpoint-url`, keep the structure and change the 4 commands.

### Numbered resources

The bundled `redis` Driver gives each Worktree its own database index in the one Redis container, with 16 of them, the databases a Redis server starts with. It builds `redis://localhost:{port}/{resource}` and has `index = true`, so the URL of each Worktree ends with its own index.

```toml
[services.cache]
compose = "redis"
driver = "redis"
ports = { redis = 6379 }
env = { CACHE_PORT = "{services.cache.ports.redis}" }

[services.cache.resources.main]

[services.api.env]
REDIS_URL = "{services.cache.resources.main.url}"
```

Indexes are handed out on first use and stored in `indexes.json` of the state directory, so a Worktree keeps its index across restarts of the Service and of the Daemon, in `procly env`, the Env file and `procly up` alike. Each resource of a Service has an index of its own, numbered in the alphabetical order of the resource keys. The Main worktree has the lowest ones, whichever Worktree asks first, so a Service that never picks a database reads the one it always did. An index is never given back, also when its Worktree is removed: in v0.1 Redis indexes are never released, and a collection of the indexes of removed Worktrees is planned for v0.2.

When every index is taken, `procly env` and `procly up` exit with 125 and tell the way out, and the Worktrees that have an index keep it:

```text
procly: all 16 indexes of service cache are taken, none is left for resource main: raise `capacity` in the Driver redis by copying it to .procly/drivers/redis.toml, together with the databases the server holds, or set `isolation = "shared"` on the service so that every Worktree uses the same index
```

There are 2 ways out. Either copy the bundled Driver to `.procly/drivers/redis.toml`, raise its `capacity` and start the Redis server with as many `--databases`, or set the Service Shared so that every Worktree reads the index of the Main worktree.

## Ports and Leases

Each Port name of a Service gets a Lease in each Worktree, a port that stays the same across restarts of the Service and of the Daemon:

- The Main worktree gets the declared port, unless another Lease or a Foreign process holds it. A declared port that cannot be bound while nothing answers on it over the loopback is looked at again before it counts as held, and so is the explicit port of a Pinned branch. 1 request waits that way for up to 500 ms in all, whatever the number of Services and of ports it grants Leases for, and then looks at each port once. The wait covers a port released a moment ago, and also one that a process holds without listening, or listens on at another address than the loopback only. A port that answers the first time it is looked at counts as held at once. A command that only reads the Leases, such as `procly env`, grants them the same way, so it can wait too.
- Any other Worktree, and the Main worktree when its declared port is taken, gets the first port of the Pool of the Port name that no Lease holds and that nothing listens on, checked with a real `bind`. A Pool is a short list of ports registered once with third parties, such as OAuth or WebAuthn callbacks, so that they keep working in secondary Worktrees.
- Without a Pool, or once every port of the Pool is taken, it gets the first port of `settings.port_range` that no Lease holds, that the configuration does not declare, Pools included, and that nothing listens on.

A Lease that no Service used for `settings.lease_expiry` is dropped, and its port returns to the Range. The Lease of a running Service counts as used, and is dated again when the Service ends, before `procly down` answers for a Process service or a Group. Expiry is swept per Repository, on each `procly up` from that Repository, one that finds its Services already running included, and on any other request that grants a Lease there, since `lease_expiry` comes from its own `procly.toml` and `procly.local.toml`, which the Daemon reads only then. The Leases of a Repository nobody runs anything in keep their ports until the next such request, which then drops the expired ones before it grants any. A Range shared by many dormant Repositories can therefore run short, widen `settings.port_range` in the user settings when it does.

One exception, recorded in ADR 0006: the Main worktree takes its declared port back as soon as it is free, even after a fallback to the Range, so a Lease of the Main worktree can change on its next start, toward its declared port only. Editing the declared port moves it the same way, and a Pinned branch does the same toward its explicit port. Every other Lease stays the same across restarts.

A declared port already taken when its first Lease is granted is not an error, by design. The Main worktree moves to the Pool or the Range as above, `procly up` prints the port it got in its URL and `port`, and `procly env` and the Env file carry it, so the Service and everything reading its Derived variables agree on it. Failing instead would keep the Main worktree from working whenever another stack holds a common port such as 5432, while the move costs nothing once the declared port is free again, the next start takes it back. A conflict, exit 5, is for a Compose service whose Lease is held at the moment its container starts, see [Compose services](#compose-services), not for a declared port that never was its Lease.

### A port for a test runner

A test suite that starts an HTTP server of its own needs a port in each Worktree, so that 2 suites run side by side. Declare it as a Port name of the Service it tests, with `foreign = true`:

```toml
[services.api]
run = "pnpm --filter api dev --port {ports.http}"
ports = { http = 3000, test = { port = 3001, foreign = true } }
health = { port = "http" }
```

Each Worktree gets a Lease for it like for any other Port name, and whatever starts the suite, a developer, an agent, an IDE or a watch mode, reads it from `procly env`:

```console
$ eval "$(procly env api)" && TEST_PORT="$PORT_TEST" pnpm --filter api test
```

Procly never starts that process, so it is a [Foreign process](daemon.md#foreign-processes). `foreign = true` says that it is expected there: `procly status` and the app leave it out, the `leased_ports` check of [`procly doctor`](doctor.md) passes, and `procly up` gives no warning of it. This holds for a process that meets both conditions:

- its working directory is in the Worktree that holds the Lease,
- each TCP port it listens on is a Lease of that Worktree declared `foreign`.

Any other process is reported as it is without the key: one of another directory or of another Worktree on that Lease, one that also listens on another port, such as a suite run with a debugger open, and a container that publishes the port.

`foreign` is `false` by default and does not change how the Lease is granted, kept and released. It is refused on the Port name the [health check](#servicesnamehealth) probes, which the Service itself listens on, and on a Compose service: the configuration then fails with 125, naming the Service and the Port name.

### When the declared port changes

In the Main worktree, a Lease follows the declared port of `procly.toml`. Each Lease stores the declared port it was granted under, so Procly tells a declaration you edited from a declared port that was taken at the first grant, also across restarts of the Daemon:

- While the Service does not run, the next `procly up`, and also `procly env`, moves its Lease to the newly declared port.
- The Lease of a stopped Service of the Main worktree that is no longer on its own declared port gives that port up to the Service that declares it now. 2 Services whose declared ports were swapped therefore each end on their own, whichever you start first. The Daemon logs each yield, such as `lease api.http of /home/me/app yielded its port 3000 to admin.http, which declares it, as its service is stopped and no longer declares that port`. The Service that gave the port up has no Lease left, so its next start is a first grant: it gets its own declared port when that port is free, and otherwise falls back to the Pool or the Range without a refusal, which `procly status` and `procly doctor` report while it runs.
- When the newly declared port is held otherwise, `procly up` and `procly restart` do not keep the old port silently. They fail with 125, naming the declared port, what holds it and the command that frees it, and the Lease stays on its old port until then, which `procly env` and the Env file show meanwhile, so that rendering the Derived variables of every Service never fails for one of them:

  ```
  procly: the declared port 3000 of Port name http of service admin is held by process 4812 node, so its Lease stays on port 3001: release the Leases of the Main worktree with `cd /home/me/app && procly worktree release`, which stops its services, so that the next start takes another port, or stop it with `kill 4812`, then run this command again
  ```

  Releasing the Leases of the Main worktree is the fix that stops nothing outside Procly, so it comes first whenever it helps: the next start draws the port again and falls back to the Pool or the Range while the declared port stays held. The holder is a process or a container, a running Service of the Main worktree, freed with `procly down <service>`, a Lease of another Worktree or Repository, freed by `procly worktree release` in that Worktree, or a Lease of a Pinned branch, which is never released, so release the Main worktree or declare another port. 2 Services that declare the same port are named too. The declared port counts as free only when nothing holds it at any address, as for every other port, so a connection left in `TIME_WAIT` holds it too. When what holds the port does not answer, the message says first that a port a Service released a moment ago frees itself within a minute, and `procly up` can be run again then, and otherwise how to find a live holder, with `procly worktree release` and `lsof -nP -iTCP:<port>`. When a process is found on the port, the message names it and never says that the port frees itself.
- A refused start moves nothing: `procly up` checks the Leases of every Service of its start order, those a Group covers included, before the first start and before any of them moves or yields, and `procly restart` checks them before it stops the Service, which keeps running on its Lease. `procly up` checks a Compose service only when it starts it, or moves its container.
- A running Service keeps its Lease until it stops, as it listens on it. So does a Service being started, from the moment `procly up`, `procly restart` or the start of its Group is granted its Leases until it is recorded as running: a `procly env` run meanwhile, or the Logical resources planned during the start of a Compose service, get the Lease it starts on, even when its declared port frees in between. A start that fails leaves the Lease as a stopped Service leaves it, and the next `procly env` or `procly up` may move it to the declared port. `procly status` prints `Lease web.http port 3001 differs from its declared port 3000, it moves there once web stops` under it, the document carries the Lease under `stale_leases`, and `procly doctor` fails its `leased_ports` check with `cd <worktree> && procly down web && procly up web` as the fix. For a Group, the Leases of the Services it covers are reported under the Group.

A declared port that was taken at the first grant under the same declaration is still a fallback as above, not an error: the Lease keeps its port silently while the declared port stays held, and moves once it is free. A Lease stored by procly 0.5.0 or older carries no declared port, so its declaration is unknown: it takes the current declaration as its own, moves to the declared port when that port is free, and otherwise keeps its port silently, as 0.5.0 did. A declaration edited while 0.5.0 ran is therefore not refused, only kept. Other Worktrees, the Pools, the Range and Pinned branches keep the behaviour described above.

#### When the declared port of a container changes

The container of a Shared or Logical Compose service holds the Leases of the Main worktree and can outlive the Worktrees that need it, so its Leases follow a changed declared port as soon as no Worktree needs it, also while its Grace period runs:

- The next `procly env` moves the Lease and leaves the container alone. The next `procly up` stops the container and starts it again on its new Leases, once the compose file is known to publish them, answers `started` and says so on stderr, or under `warnings` with `--json`:

  ```
  procly: warning: Lease db.db moved from port 5433 to port 42432, so the container of db, which no Worktree needed, was stopped and started again on it
  ```

- While another Worktree needs the container, the Lease stays, and `procly up` and `procly restart` fail with 125 and stop nothing, naming the Worktrees that need it and the command that lets it go in each:

  ```
  procly: the declared port of Port name db of service db changed from 5433 to 42432, but its container is still needed on port 5433 by /home/me/app-login: let it go with `cd /home/me/app-login && procly down db`, then run this command again
  ```

- While the Worktree asking is the only one that needs it, `procly up` is a Reuse on the old port, as for a running Process service, and says what moves it. `procly status` prints the same line in each Worktree that needs the container, and its document carries the Lease under the `stale_leases` of the Worktree. `procly restart` lets the container go first, so it moves it:

  ```
  Lease db.db port 5433 differs from its declared port 42432, it moves there once db stops: run `procly down db` in every Worktree that needs it, then `procly up db`
  ```

- The declaration that counts is the one of the Main worktree, whose compose file the container runs from, whichever Worktree starts it. A Worktree that declares other ports for the Service, as before it merges a change, gets the ports of the Main worktree in `procly env` and `procly up`, and `procly up` says so each time. A Port name the Main worktree alone declares is granted there too. While another Worktree needs a container on the old port, such a Worktree shares it as it is instead of being refused, since it did not ask for the change:

  ```
  procly: warning: this Worktree declares db = 5433 for the ports of service db and the Main worktree declares db = 42432: the container every Worktree shares runs on the ports of the Main worktree, declare the same ones here, as by merging its change
  ```

- A request of another Worktree moves such a Lease only when the Main worktree declares the Service. While the configuration of the Main worktree cannot be read, while it has no `procly.toml`, or while that file does not declare the Service, the Lease stays where it is, whatever the Worktree asking declares and whether the container runs, runs out its Grace period or stopped. That Worktree gets the port of the Lease from `procly env`, `procly up` and `procly restart`, and `procly env` and `procly up` say why when it declares another one, on stderr or under `warnings` with `--json`:

  ```
  procly: warning: Lease db.db stays on port 5433 although this Worktree declares port 42432: only the Main worktree moves the Leases of a container every Worktree shares, and /home/me/app/procly.toml does not declare service db, declare service db there to have them follow it
  ```

  The reason is `/home/me/app/procly.toml does not exist` for an absent file, and `its configuration cannot be read: invalid TOML in /home/me/app/procly.toml` for one that does not parse. In these 2 cases the request takes no port from any other Lease of the Main worktree either. A container that has no Lease yet gets the ports the Worktree asking declares. A Port name the Main worktree does not declare, for a Service it does declare, follows the same rule: its Lease stays.

- Only a changed declaration moves a container that runs. One on a fallback port keeps it during its Grace period, even once its declared port is free, and takes the declared port on its first start after it stopped.
- A container that stopped on its own, or through `docker compose stop`, is started on the Leases of a stopped Service, which `procly env` gives too, unless another Worktree still needs it.
- When the compose file did not follow the change and still publishes the old port, `procly up` fails with 125 and names the change instead of asking for a port to interpolate, and a container that runs is left alone:

  ```
  procly: the declared port of Port name db of service db changed from 5433 to 42432, but the compose service postgres still publishes port 5433: publish port 42432 there, or declare port 5433 again in /home/me/app/procly.toml
  ```

  The file is the one of the Main worktree, whichever Worktree asks. A compose file that is several changes of the declared port behind is told about the port it still publishes the same way.

- The Lease can therefore move before the container does, after a `procly env` or such a refusal. Until the container is started again or stops, `procly status` says so in the Main worktree, and its document carries the Lease under `moved_leases`:

  ```
  Lease db.db moved to port 42432 while the container of db was started on port 5433, the next `procly up db` starts it again on its Lease
  ```

An Isolated container of the Main worktree is needed by that Worktree alone and stops with `procly down`, so its Leases follow the declared port once it stopped, and `procly up` and `procly status` say so until then.

#### The variables of the Leases

The Service receives its Leases in its environment, after the environment of the `procly up` that started it, so they win over the caller's:

| Variable | Value |
| --- | --- |
| `PORT` | The Lease of the Port name the health check probes. |
| `PORT_<NAME>` | The Lease of each Port name, its name in uppercase, such as `PORT_HTTP`. |

Procly also sets `PROCLY=1` and `PROCLY_SERVICE`, the name of the Service, so that a script can tell it is supervised and by which entry. Both are set last, after the Derived variables.

Once something answers on the Lease the health check probes, or once the health timeout has passed, Procly reads the TCP ports the process tree of the Service listens on, that is every process of its session: the process group of its leader and those of the tasks it started in groups of their own. A process that left the session with `setsid` is not part of the Service. A Service that an older Daemon started is read through the process group of its leader only. When it listens on none of its Leases and on another port, `up` stops its process tree and exits with 4, a Port mismatch naming the port it listened on.

When the Lease the health check probes differs from the port its Port name declares, Procly also reads those ports while it waits for the health check, at most every 250 ms. As soon as the tree listens on that declared port, the one of the health check of the Service or of a Service its Group covers, and not on the Lease of that Service, `up` and `restart` stop it and exit with 4 rather than at the end of the health timeout: the Service read its port from a file of its own, or ignored `PORT`. For a Group, Procly first keeps reading for up to 10 s, whatever is left of the health timeout, until each Service it covers has listened on a port of its own, so that Services that bind a few seconds apart are all named with their ports. A covered Service still on no port of its own then is told as `api did not listen on a port of its own within 10 s, its Lease is port 24000`. The same wait follows a Port mismatch of a Group seen once something answers on its Leases or at the end of its health timeout, so `up` and `restart` report it up to 10 s later. A Service alone is reported at once. A port the tree opens early that is not the declared health port, such as a debugger or a fixed HMR port, decides nothing, and neither does a declared port that is the Lease of any Service of the Worktree. Where each health Lease is its declared port, as in the Main worktree unless that port was held when the Lease was granted, nothing is read early.

### What `procly up` prints

`procly up` names every Lease of the Service it reached, the one its health check probes first, then the others by Port name. A Lease prints as `<url> port <n>` when Procly knows the scheme of its port, and as `<port name> port <n>` otherwise, never as an `http` URL for a port that may not speak HTTP.

```console
$ procly up web
web started http://localhost:3000 port 3000
$ procly up mailpit
mailpit started smtp://localhost:1025 port 1025, http://localhost:8025 port 8025
$ procly up db
db started postgresql://localhost:5432 port 5432
$ procly up mysql
mysql started db port 3306
```

The scheme of a Lease is the first of these that applies:

- The scheme of the URL of the Driver of the Service, for the Lease that URL reads, such as `postgresql` for the bundled `postgres` Driver and `redis` for `redis`.
- For a Compose service without a `driver`, the scheme of the URL of the Driver that ships with Procly for its image, read from the compose file of the Main worktree as written, so that a Postgres is reached as `postgresql` whether or not `procly init` gave it a Driver. The images are the ones `procly init` recognizes, `postgres:17` or `ghcr.io/acme/postgis:16` for Postgres, and an image the compose file interpolates, such as `${DB_IMAGE}`, is not recognized.
- The Port name itself when it is `amqp`, `http`, `https`, `redis` or `smtp`, such as the `smtp` and `http` ports `procly init` declares for a Mailpit.
- `http` for the Lease the health check of a Process service probes, and for the Lease of an HTTP health check, one that sets `health.path` or `health.status`.

Up to v0.1, `procly up` printed an `http` URL and the port of the health check alone, whatever that port spoke. Since v0.2 the line names every Lease. Since the CLI output is public interface (ADR 0009), the change is recorded here: a Process service with a single Port name prints the same line as before unless that name is `https`, `smtp`, `redis` or `amqp`, in which case its URL has that scheme instead of `http`, a Service with several Port names gets one more `, <lease>` for each of the others, and a Compose service whose port has no known scheme, such as a MySQL, prints `mysql started db port 3306` where it printed `mysql started http://localhost:3306 port 3306`. A script that reads the port of the health check reads the number before the first comma. With `--json`, `url` and `urls` carry the same URLs, see [JSON output](json.md#up).

A Service found running is reached where it runs, whatever its Worktree reads now: `up` answers `reused` with the Leases it was started on, those of its Worktree even once that Worktree was switched to a Pinned branch, and a Port name declared since is left out until the Service starts again. For a Compose service they are the Leases among the ports its container publishes. A Lease declared [`foreign`](#a-port-for-a-test-runner) prints by its Port name, without a URL, since the Service does not listen on it.

When a Process service or a Group does not become healthy and something answers on a port of one of its Leases, `up` and `restart` name it on stderr after the output of the Service, with the command that stops or finds it: a container, a process started outside Procly, or the Job or Service of Procly that runs it, with its Worktree. A Shared container is named with the Worktrees that need it, and the command given is `docker stop <container>`, as in [`leased_ports`](doctor.md#the-checks). A Lease declared `foreign` is left out.

```text
procly: warning: port 24081 of its Lease is held by process 4812 node, which service api of /home/me/app-login runs, stop it with `cd /home/me/app-login && procly down api`
```

`procly restart` prints the line of `procly up` for the Service it restarted, with `restarted` where `up` says `started`, such as `web restarted http://localhost:3000 port 3000`, a Shared or Logical Compose service that was reached again keeping `reused`. Up to v0.5 it printed `started`, and the change is recorded here since the CLI output is public interface (ADR 0009). The lines of the Services it needs keep `reused` or `started`, and `procly restart --json` keeps an `outcome` of `started`, see [JSON output](json.md#restart).

`procly status` gives a running Service the same URLs, by the same rule. Its line shows the URL of the Lease its health check probes where it showed the port alone, then the URL of each other Lease whose scheme is known: `service web healthy https://localhost:3000 port 3000` where it printed `service web healthy port 3000` up to v0.5. A Lease of no known scheme keeps the line as it was. With `--json`, the Service carries them under `urls`, see [JSON output](json.md#status).

A Group has no Lease of its own, so its line names none. `procly up` and `procly status` follow it with a line for each Service it covers, with the Leases of that Service by the same rule, see [Groups](#groups):

```console
$ procly up dev
dev started
web started (via dev) http://localhost:3000 port 3000
api started (via dev) http://localhost:4000 port 4000
$ procly status
repository /home/me/app/.git
  worktree app (main) /home/me/app on main
    service dev healthy
      covers web http://localhost:3000 port 3000
      covers api http://localhost:4000 port 4000
    no jobs
```

### Services that serve HTTPS

A dev server that serves HTTPS only, such as `next dev --experimental-https` or an AdonisJS server with its own certificates, declares its port with the Port name `https`:

```toml
[services.web]
run = "next dev --experimental-https --port {ports.https}"
ports = { https = 3000 }
```

- `procly up`, `procly status`, their JSON, the MCP tools and the app give it an `https://localhost:<n>` URL, and the app opens that URL. An HTTPS server does not answer an `http://` URL, which is why the name matters.
- `procly up` and `procly restart` warn when a port they give an `http://` URL answers HTTPS. The Service starts and the URL stays as declared, the warning names the Port to rename, on stderr or in the `warnings` of [`up --json`](json.md#up):

  ```text
  procly: warning: port http of api (3333) answers HTTPS, so its http:// URL fails: rename the port to https in procly.toml
  ```

  To tell, Procly opens 1 connection to the port once the Service is healthy and sends the first message of a TLS connection, which a plain HTTP server refuses as a bad request. Most dev servers log nothing of it, `python3 -m http.server` logs 2 lines, one of which holds `Procly asks if this is TLS`. A port is asked once each time `procly up` or `procly restart` starts the Service, and once more after a restart of the Daemon. Procly does not ask a Compose service, a port declared `foreign`, nor a port an HTTP health check probes.
- The variables follow the Port name: the Service gets `PORT_HTTPS`, and a Group that covers it gets `PORT_<SERVICE>_HTTPS`, such as `PORT_WEB_HTTPS`.
- The health check stays the TCP connection. The HTTP check sends its `GET` in plain text, so a Service whose health check probes a Port named `https` and sets `health.path` or `health.status` is refused when the configuration loads, before anything starts, see [`[services.<name>.health]`](#servicesnamehealth).
- A Port named `https` gets no Portless alias, since only an `http://` URL is aliased, see [Portless aliases](#portless-aliases).

`procly init` proposes the Port name `https` for a `dev` script that passes `--experimental-https` or `--https`, see [Proposing a configuration](init.md#ports-named-in-a-script).

### Portless aliases

With `portless = true` in `[settings]`, `procly up` runs `portless alias <name> <port>` for each Lease it prints as an `http://` URL, so that you reach the Service by a name that does not change from one Worktree to the next. The setting is off by default, and nothing calls `portless` while it is.

The name of a Lease is:

| Where | The Service has 1 HTTP Lease | The Service has several |
| --- | --- | --- |
| The Main worktree | `<service>` | `<port-name>.<service>` |
| Any other Worktree | `<branch>.<service>` | `<branch>.<port-name>.<service>` |

The branch is the one the Worktree has checked out, or the Worktree slug on a detached `HEAD`. The Lease of a Pinned branch is named after that branch. Each part is a DNS label, so it is lowercase, and any run of characters other than a letter or a digit becomes one `-`: the branch `feature/E-59` gives `feature-e-59.web`. Portless adds its own suffix, `.localhost` by default, to the name.

```console
$ cd ../app-login
$ procly up web
web started http://localhost:24001 port 24001
$ portless list
http://login.web.localhost -> 24001
```

An alias lives as long as its Lease:

- `procly up` makes it again each time, whether the Service started or was already running.
- `procly down` keeps it, since the Lease stays with the Worktree (ADR 0006).
- `procly worktree release`, the expiry of the Lease and `procly gc --apply` remove it with `portless alias --remove <name>`. The Lease of a Pinned branch is not released by any of them, so its alias stays too.

Procly records each alias it makes, in the state directory, with the Lease that holds it. An alias is removed whatever the setting is when its Lease goes, so that turning Portless off never leaves a name pointing at a port another Worktree may get. A name is not scoped to a Repository, so 2 Repositories that both have a `web` in their Main worktree compete for `web`, and the last `procly up` wins.

Portless stays optional. Procly never starts the Portless proxy, and never runs `sudo`: it only runs `portless alias`, so the proxy is yours to start. When `portless` is not on the `PATH` of the Daemon, or a call fails, `procly up` prints one warning on stderr, `procly: warning: ...`, makes no more alias in that command and exits as it would without Portless. With `--json`, or through the MCP tool, the warning is in the `warnings` of the Service in the document and stderr stays empty, see [`up`](json.md#up). A removal that fails in `procly worktree release` or `procly gc --apply` is told the same way, once per command, and is in the `warnings` of their `--json` document. The grant of a Lease only logs it in the Daemon log. A call that does not answer within 10 seconds is a failed call: Procly kills `portless` with everything it started, makes no further call in that command, and the grant of a Lease never waits for a call under way. A removal that fails leaves the alias recorded and is tried again by the next removal, unless Portless answers that the alias does not exist, in which case the alias is gone and the record is dropped. `procly doctor` names the aliases no Lease holds with the command that removes each, see [Checking the installation](doctor.md). It also reports a missing `portless` when the setting is on.

## Derived variables

`[services.<name>.env]` declares environment variables whose value is a template. They exist so that every URL embedding a port follows the Lease, and so that identifiers such as cookie names differ between Worktrees, without Procly ever touching the `.env` of the Repository (ADR 0007).

```toml
[services.web.env]
API_URL = "http://localhost:{services.api.ports.http}"
SESSION_COOKIE = "web_{worktree.slug}"
```

| Placeholder | Replaced with |
| --- | --- |
| `{services.<service>.ports.<port name>}` | The Lease of that Port name of that Service in this Worktree, granted if the Service has none yet, whether it runs or not. |
| `{services.<service>.resources.<key>.url}` | The connection URL of that Logical resource of that Compose service in this Worktree, see [Logical resources and Drivers](#logical-resources-and-drivers). It reads the Lease of the Service, granted if it has none yet. |
| `{services.<service>.resources.<key>.name}` | The name of that Logical resource in this Worktree. |
| `{worktree.slug}` | The Worktree slug, such as `app_other` for a Worktree in `app-other`. |
| `{worktree.is_main}` | `true` in the Main worktree, `false` elsewhere. |

Every other brace is left as it is, so `${HOME}` and JSON survive. A brace that opens like a placeholder of Procly (`{worktree.`, `{services.` or `{ports.`) and names nothing is an error, so that a typo never reaches a process as a literal. The own Lease of a Service is written `{services.<its name>.ports.<port name>}` in a template, the shorter `{ports.<name>}` works in `run` only.

A name must be letters, digits and underscores, not starting with a digit. `PORT`, `PORT_*`, `PROCLY` and `PROCLY_SERVICE` are Procly's own and cannot be derived. An invalid template, a Service, a Port name or a resource that is not declared, or 2 Services giving one variable 2 different templates fail `procly up` and `procly env` with exit code 125, before any process starts.

The variables are injected into the environment of the Service, so they win over the same name in the environment of the caller and over the `.env` of the Repository, which no step of Procly reads or writes. This holds for AdonisJS, Next.js and `dotenv-cli`, see ADR 0007.

### Keeping a shared resource apart between Worktrees

A resource every Worktree reaches by the same name, such as the queues of a shared Redis or a message broker that no Logical resource gives each Worktree, is shared by every Worktree unless its name differs. The queue worker of each Worktree then takes the jobs of the others. A Derived variable built on `{worktree.slug}` gives each Worktree its own names, as `SESSION_COOKIE` does for cookies:

```toml
[services.worker.env]
QUEUE_NAMESPACE = "{worktree.slug}"
```

Declare it on every Service that uses the queues, the one that pushes jobs as well as the worker, and read it where the application names its queues, as a prefix of every queue name. Each Worktree then has queues of its own on the same broker. A database is the same case, and a [Logical resource](#logical-resources-and-drivers) gives each Worktree its own one by its Driver.

## `procly env`

`procly env <service>` prints the variables Procly injects into the Service, as `export NAME='value'` lines sorted by name: the Leases (`PORT`, `PORT_<NAME>`), the Derived variables, `PROCLY` and `PROCLY_SERVICE`. It does not start the Service and prints nothing of the environment of the caller. It grants the Leases the Service needs, so the values are the ones `procly up` injects.

```console
$ eval "$(procly env web)" && pnpm --filter web test
```

With `--json`, the variables are the object `variables`, in the same order. See [JSON output](json.md).

When the Lease of a shared container stays on another port than this Worktree declares because the Main worktree does not declare it, a warning on stderr says why, or `warnings` with `--json`, see [When the declared port of a container changes](#when-the-declared-port-of-a-container-changes).

```console
$ procly env --json web
{"schema_version":1,"service":"web","variables":{"PORT":"4101","PORT_HTTP":"4101","PROCLY":"1","PROCLY_SERVICE":"web"}}
```

## The Env file

Each `procly up` writes `.env.procly` at the root of the Worktree, for tools Procly does not launch, such as an IDE or a test runner. It holds the Derived variables of every Service of the Worktree, one `NAME=value` line each, quoted only where a dotenv parser needs it, and is readable by the user only. It leaves out `PORT`, `PORT_*`, `PROCLY` and `PROCLY_SERVICE`: those differ per Service, and `PROCLY=1` would tell a tool that Procly did not launch that it is supervised. This is why 2 Services cannot give one variable 2 templates. A value is quoted when a dotenv parser would misread it, with `\`, `"`, `$` and the line break escaped, so that the parsers that expand variables (Next.js, `dotenv-cli`) read back the value `procly env` prints. The file is rewritten only when its content changes, and it shows the configuration as of the last `procly up`: a Service that keeps running keeps the environment it started with.

## Git exclusion

The first `procly up` of a Worktree adds `.env.procly` and `procly.local.toml` to the git exclude file shared by the Worktrees of the Repository (`info/exclude` in the common git directory), as a Managed block:

```text
# >>> procly managed block: exclusions >>>
/.env.procly
/procly.local.toml
# <<< procly managed block: exclusions <<<
```

The rest of the file is kept byte for byte, and writing the block again changes nothing. Procly records the fingerprint of the content it wrote in `managed-blocks.json` of the state directory. A block whose content no longer matches was edited by you: it is left as it is and the Daemon log says so.

`procly agent install --local` writes this block too, and a second one for the files of a local install, see [A local install](agents.md#a-local-install).

`procly up --gitignore` writes the block to the `.gitignore` of the Worktree instead, a file git tracks, for a team that prefers it. A later `procly up` without the flag keeps using the `.gitignore` while it holds the block, so the lines never end up in both files. The block in the exclude file is not removed by `--gitignore`, it is harmless.

## `[services.<name>.health]`

Health is a TCP connection to the Lease of the Service, on `127.0.0.1` or `::1`, optionally followed by an HTTP `GET`.

The request always goes to the Lease, whatever a URL names. A URL gives the `Host` header of the request, its host and port as written, for a dev server that answers only on a host name of its own, and the path. Without a URL, the `Host` header is `localhost` with the Lease. Only `http://` is accepted, any other scheme, or a URL without a host, fails before anything starts.

The HTTP check does not speak TLS. A health check that probes a Port named `https` and sets `path` or `status` fails when the configuration loads, naming the Service and the Port: drop `path` and `status` to keep the TCP check, see [Services that serve HTTPS](#services-that-serve-https).

| Key | Default | Meaning |
| --- | --- | --- |
| `port` | the only Port name | The Port name to probe, required when the Service declares several. |
| `path` | none | The path of the HTTP check, such as `/api/health`, or an `http://` URL such as `http://app.localhost/api/health`. Setting `path` or `status` turns the HTTP check on, with `/` as the default path. |
| `status` | `200` | The status the HTTP check must answer. |
| `timeout` | `settings.health_timeout` | The health timeout of this Service. A Service without ports needs 2 s alive to become healthy, so with a `timeout` under 2 s it can never become healthy and `up` ends with exit 124. |

## `[services.<name>.restart]`

A Service that crashes after it was healthy is restarted, so a dev server that dies on a syntax error comes back once the file is fixed. The delay before each restart doubles: 1s, 2s, 4s, 8s, 16s with the defaults. Each restart is told in the Daemon log with its delay. A Service that stays healthy for a minute starts counting from the first restart again.

A Service that dies before it was ever healthy is not restarted, `procly up` tells you at once with exit 3. When the last restart crashes too, the Service ends as failed, `procly up` exits with 3 for the one that was waiting for it, and the next `procly up` starts it afresh. `procly down`, an idle stop and a health timeout never lead to a restart.

| Key | Default | Meaning |
| --- | --- | --- |
| `attempts` | `settings.restart_attempts` | How many restarts in a row are tried before giving up. `0` never restarts this Service. |
| `delay` | `settings.restart_delay` | The delay before the first restart. |

## `[services.<name>.idle]`

A Service that printed nothing and used under 1% of a CPU (averaged since it last did) for the idle timeout is stopped, with its whole process tree. This stops the dev servers that agents forgot. Procly reads CPU time with `ps`, which counts it in steps, a hundredth of a second on macOS and a whole second on Linux, so a single step is not taken for use. The stop is not followed by a restart, and the Daemon log says why. The next `procly up` starts the Service again.

| Key | Default | Meaning |
| --- | --- | --- |
| `stop` | `settings.idle_stop` | `false` keeps this Service running however long it stays idle. |
| `timeout` | `settings.idle_timeout` | How long this Service must be idle to be stopped. |

## `[pinned.<branch>]`

A Pinned branch, such as a long-lived `develop`. The Leases of a Worktree on that branch are bound to the branch name rather than to the Worktree, so a Worktree of the branch removed and recreated, even at another path, gets the same ports. They never expire. The Main worktree is the exception: it keeps Leases of its own whatever its branch, since its declared ports are already fixed. A detached `HEAD` is on no branch, so its Worktree gets Leases of its own too. Quote a branch name holding a `/`, such as `[pinned."release/1.0"]`.

| Key | Required | Meaning |
| --- | --- | --- |
| `ports` | no | Explicit ports by Service then Port name, such as `{ web = { http = 3200 } }`, for fixed addresses. An explicit port is taken whenever no other Lease and nothing else holds it, otherwise the Port name falls back to its Pool then the Range, and gets its explicit port back once it is free. A Port name without an explicit port gets its Lease as in any Worktree. Naming a Service or a Port name that is not declared is an error. |

## `[worktree]`

What `procly worktree init` does in a fresh Worktree, see [Preparing a Worktree](worktree-init.md). Lists replace the ones of the level below instead of adding to them.

| Key | Default | Meaning |
| --- | --- | --- |
| `copy` | none | Untracked files and directories to copy from the Main worktree when the Worktree lacks them, such as env files and local certificates. Paths are relative to the root of the Worktree, an absolute path or one climbing out with `..` is an error. |
| `setup` | none | Commands run once, in order, by `/bin/sh -c` at the root of the Worktree, with the environment of the `procly worktree init` that ran them. |

## Starting from a proposal

`procly init` proposes a `procly.toml` for a Repository that has none, from its `dev` scripts and its compose file, see [Proposing a configuration](init.md). A script that writes no port gets the `PORT` of its package's `.env.example`.

# Proposing a configuration

`procly init` reads the `dev` scripts of the `package.json` files and the compose file of a Worktree, with the `PORT` key of a package's `.env.example` and, for a Group over turbo, its `turbo.json`, and proposes a `procly.toml` for it. It is the way into Procly for a Repository that has none, see [Configuration](configuration.md) for what the file can declare.

```console
$ cd ~/code/acme
$ procly init
procly: the Group dev isolates a secondary Worktree only when each Service it covers reads its port from PORT_<SERVICE>_<NAME>, otherwise start the Services one by one, and web has port 3001 written in the dev script of apps/web/package.json.
# Proposed by `procly init`. Review it before you commit it, `procly up` starts what it declares.

# The Group dev isolates a secondary Worktree only when each Service it covers reads its port from PORT_<SERVICE>_<NAME>, otherwise start the Services one by one.
[services.dev]
run = "bun run dev"
covers = ["web"]

[services.web]
run = 'cd apps/web && export PATH="$PWD/node_modules/.bin:$PWD/../../node_modules/.bin:$PATH" && next dev --port {ports.http}'

[services.web.ports]
http = 3001
procly: wrote /home/me/code/acme/procly.toml
```

The proposal is printed on stdout and written to `procly.toml` at the root of the Worktree you run it in, whatever the directory you run it from. The status goes to stderr. Init reads the Worktree only, so it never starts the Daemon.

With `--json`, stdout holds 1 document with the `file`, the `toml` proposed and whether it was `written`, which is `false` when a `procly.toml` existed. See [JSON output](json.md).

```console
$ procly init --json
procly: the Service app has no port: none was found in its dev script nor in .env.example, declare one if the Service listens.
{"schema_version":1,"file":"/home/me/code/acme/procly.toml","toml":"# Proposed by `procly init`. Review it before you commit it, `procly up` starts what it declares.\n\n[services.app]\nrun = \"npm run dev\"\n","written":true}
```

When the Worktree has a `.config/wt.toml`, the Worktrunk config, that holds no Procly block yet, stderr also suggests `procly worktree hooks`, which makes Worktrunk run `procly worktree init` and `procly worktree release`, see [Worktrunk](worktree-init.md#worktrunk). Init writes nothing into that file.

A `procly.toml` that exists is never overwritten. The proposal is still printed, stderr says that the file was left as it is, and the command exits with 0. The file is created exclusively, so even one that appears while the proposal is made is kept. A Worktree with no `dev` script and no compose file gets nothing written and exits with 125, see [exit codes](exit-codes.md). Without a root `package.json`, stderr then says that no `package.json` with a `dev` script was found at the root nor among the files git tracks.

## Where init looks

Init reads the `package.json` at the root of the Worktree first. When there is one, init reads it and the workspaces it declares, as [Package scripts](#package-scripts) describes, and looks at no other `package.json`.

When the Worktree has no root `package.json`, such as a Rust workspace with a JavaScript package in `apps/desktop`, init looks below the root instead:

- Run from a directory whose tracked `package.json` has a `dev` script, init proposes a Service for that package alone.
- Run from the root, or from any other directory, init proposes a Service for every `package.json` with a `dev` script that git tracks, in the order of their directories. The list comes from `git ls-files`, so init reads only what git tracks: a `package.json` that is untracked or ignored, such as one in an ignored `node_modules`, is never read. A file git tracks is read wherever it sits, even in a `node_modules` added with `git add -f`.

Each of these packages becomes a Service the way a workspace package does: named after its package, run from its own directory, through the package manager of the lockfile in that directory, else of the one at the root, else npm. An `apps/desktop` with its own `bun.lock` gets `cd apps/desktop && bun run dev`.

A `package.json` in a directory that holds its own `procly.toml` belongs to a separate project, which that file declares. Init proposes no Service for it and says so on stderr:

```text
procly: sample/project/package.json has a dev script, but sample/project holds its own procly.toml, so it is a separate project and is not proposed.
```

The proposal declares what the Worktree states and leaves out what it would have to invent. Read it, then run `procly up`. Init proposes Services from nothing else, so a Repository that starts its servers through a `Procfile` or a `Makefile` gets no proposal for them.

## Package scripts

A package with a `dev` script becomes a Process service named after the package, without its scope (`@acme/web` is `web`). It runs from the root of the Worktree, through the package manager that its lockfile tells (`pnpm-lock.yaml`, `bun.lock` or `bun.lockb`, `yarn.lock`, else npm): `cd apps/web && pnpm run dev`.

A Worktree is a monorepo when it declares workspaces. Procly reads the `workspaces` of the root `package.json`, as a list or as a table with `packages`, and the `packages` of `pnpm-workspace.yaml`. A pattern is a path whose segments are names, a lone `*` for any directory or a lone `**` for any depth of them, such as `apps/*` or `packages/**`, and a `!` pattern leaves directories out. Hidden directories and `node_modules` are not looked into. A workspace package with a `dev` script becomes a Service, and the `dev` script of the root package becomes a Group named `dev` that covers all of them, so that the command the team already runs stays one command. A monorepo whose root has no `dev` script gets its Services and no Group.

A name that is taken gets a number, so a package called `dev` leaves `dev` to itself and the Group becomes `dev-2`.

### Ports named in a script

A `dev` script that names one port, with `--port 3001`, `--port=3001`, `-p 3001` or `PORT=3001`, gives its Service a Port name `http` declared at that port, which the Main worktree keeps. The package manager would run the script with the port written in it, so the proposal runs the script itself instead, with the number replaced by `{ports.http}` and the binaries of the package and of the root put on the `PATH`, as the package manager does. The script is not run through `npm run`, so its `predev` and `postdev` hooks do not run.

A script that also passes `--experimental-https` or `--https`, such as `next dev --experimental-https --port 3000` or `vite --https --port 5173`, serves HTTPS, so its Port name is `https` instead: the placeholder is `{ports.https}`, the Group that covers the Service reads `PORT_<SERVICE>_HTTPS`, and every surface gives the Lease an `https://` URL, see [Services that serve HTTPS](configuration.md#services-that-serve-https). A certificate path in the script, or the configuration file of a framework, is not read as a sign of HTTPS: name the port `https` yourself for such a server.

A port below 1024 and any other way of writing a port are not read from a script, and a script that names several different ports gets none of them taken. The Service then runs through the package manager.

### Ports named in a `.env.example`

When the `dev` script of a package writes no port as above, init reads the `PORT` key of the `.env.example` of that package. When the file assigns `PORT` several times, the last assignment that is a port number counts, as a dotenv loader keeps the last one. Its number becomes the declared port of the Service, under the Port name `http`, even when the script serves HTTPS: name it `https` yourself for such a server. The script is not rewritten, and a comment above the table of the Service says where the number comes from:

```toml
# port 3333 read from apps/api/.env.example
[services.api]
run = "cd apps/api && bun run dev"

[services.api.ports]
http = 3333
```

Init prints no other key of the `.env.example`, and never reads a `.env` file or any other Env file. A script that writes a port keeps it over the `.env.example`, and one that writes several different ports gets none from either. A `.env.example` that exists but cannot be read stops `init` with exit code 125, as an unreadable `package.json` does.

A package Service proposed with no port is named on stderr, with `--json` too, whether a Group covers it or not. A Group and a Compose service get no such line.

```text
procly: the Service web has no port: none was found in its dev script nor in apps/web/.env.example, declare one if the Service listens.
procly: the Service two has no port: its dev script writes several different ones, so none is taken, declare one if the Service listens.
```

To declare one, add `ports = { http = <port> }`, with the placeholder where the script reads its port if the Service does not read `PORT`, so that parallel Worktrees do not share it.

### Services that declare the same port

The Main worktree keeps the declared ports, so 2 Services cannot both bind the same one there. When several package Services are proposed with the same port, whether it was read from a `dev` script or from a `.env.example`, and whether a Group covers them or not, stderr names them, with `--json` too, and the file each read the port from, one line per port:

```text
procly: api and web both declare port 3000 (apps/api/.env.example, apps/web/package.json), the Main worktree can bind it only once
```

The proposal carries the same sentence as a comment above the first of those Services. The ports are proposed as the files state them, so change one before you start the Services. A Service proposed with no port is not counted, and neither is a Compose service.

### The root script of a monorepo

The Group runs the `dev` script of the root through the package manager, and a script that is one command (`turbo dev`, `pnpm -r --parallel dev`) is never judged. A script that lists commands, joined by `&`, `&&`, a semicolon or line breaks, or given as the arguments of `concurrently` (`npm:dev:web` is read as `npm run dev:web`), is read command by command. A command is recognised when it starts a dev server, the same commands the [Guard](agents.md) blocks. The Group then runs the recognised commands only, written as the script wrote them, and `concurrently` keeps its options and the entries of `--names` and `--prefix-colors` of the commands that stay. A `cd`, a `pushd`, an `export`, and a variable assignment only set the scene, so they stay while a command after them does, and they are never sent to the background. A `wait` stays while a command before it does. A redirection stays with its command.

Every command left out is named on stderr, with the reason, so that you add it on purpose if Procly should start it. When a command that a kept one waited for, through `&&`, a semicolon or a line break, is left out (`pnpm build && next dev`), stderr says so, since the kept command now starts at once. Scripts written with `||`, pipes or parentheses between their commands, and `concurrently` with options that group several letters (`-kc`), are not read, and the Group runs them as they are. When no command is recognised, no Group is proposed, stderr says so, and the Services are started one by one.

A Group covers exactly the Services its command starts, so once commands are left out it covers the Services of the ones that stay. A command is tied to a package by a filter (`--filter`, `-F`, `--workspace`, `yarn workspace`, turbo's `--filter`) that names the `name` of the package or its directory (`./apps/web`), by a directory option (`--dir`, `-C`, `--prefix`), or by the `cd` that precedes it. A command that runs the `dev` script of the whole Worktree (`turbo dev`, `pnpm -r dev`) covers every Service. The Services the Group does not cover stay declared, and `procly up` starts them on their own next to the Group. A kept command that names no package (`next dev` at the root), or names them with a pattern (`--filter "@acme/*"`, `--filter web...`), cannot be tied to one Service. Procly does not guess: stderr names the command and the reason, no Group is proposed, and the Services are started one by one.

A Group that runs the script as it is runs it with the Leases of the Services it covers. The Services it covers get their Leases in `PORT_<SERVICE>_<NAME>`, but a script that writes its port still binds that port in a Worktree other than the Main one, which `up` then reports as a Port mismatch. Point the root command at the Leases, or start the Services one by one, see [A Group whose Services read their port from a file](configuration.md#a-group-whose-services-read-their-port-from-a-file).

Every proposed Group comes with a comment right above its table, and one line on stderr that says the same:

```toml
# The Group dev isolates a secondary Worktree only when each Service it covers reads its port from PORT_<SERVICE>_<NAME>, otherwise start the Services one by one.
[services.dev]
run = "bun run dev"
covers = ["api", "web"]
```

When init sees a port written for a Service the Group covers, the line on stderr names the Service and where the port is written: in the `dev` script of its `package.json`, or as a `PORT` key of the `.env.example` of its package. A `.env` file, or any other Env file, is never read, since it may hold secrets and is not committed.

```text
procly: the Group dev isolates a secondary Worktree only when each Service it covers reads its port from PORT_<SERVICE>_<NAME>, otherwise start the Services one by one, and web has port 3001 written in apps/web/.env.example.
```

When the command the Group runs invokes turbo (`turbo dev`, `pnpm turbo run dev`), init also reads `turbo.json` at the root of the Worktree, else `turbo.jsonc`, comments tolerated. In strict mode turbo passes a task only the variables that file lists, so init looks for the port variables of the Group, for each task the command names, under `globalPassThroughEnv`, `globalEnv`, and the `passThroughEnv` and `env` of that task, under `tasks` or `pipeline`. The tasks the command names are the words after `run` or `watch`, or after `turbo` itself as in `turbo dev`, up to the first option. Write the tasks before the options for the check to run: `turbo run dev --filter web lint` names `dev` alone, and `turbo run --filter web dev` names no task, so it gets no line. Each entry is a pattern in which `*` stands for any run of characters, and an entry that starts with `!` takes out what it matches, whatever includes it. The variables pass when, for every task, an entry listed globally or for that task matches every `PORT_<SERVICE>_<NAME>` of the Services the Group covers, such as `PORT_*`, `*`, or the names one by one, and no `!` entry among them takes one of them out. With `turbo run dev lint` and `PORT_*` listed under `lint` alone, they do not pass, since `dev` does not get them. When those Services declare no port, there is no name to match, and only a wildcard that can match a `PORT_` variable passes, such as `PORT_*`, unless a `!` entry takes them all out. When the variables do not pass, a second line goes on stderr, and under the first one in the comment above the Group:

```text
procly: the Group dev runs turbo, and turbo.json does not pass PORT_* through to its tasks, add "PORT_*" to globalPassThroughEnv in turbo.json.
```

When a `!` entry takes out a variable that another entry lists, as with `["PORT_*", "!PORT_WEB_HTTP"]`, removing it is what passes the variable, so the line names the `!` entry and its key instead, such as `globalPassThroughEnv` or `tasks.dev.passThroughEnv`:

```text
procly: the Group dev runs turbo, and turbo.json excludes PORT_WEB_HTTP with "!PORT_WEB_HTTP" in globalPassThroughEnv, remove that entry.
```

A `!` entry over a variable that no entry lists, as with `["CI", "!PORT_WEB_HTTP"]`, is not named, since the variable would not pass without it either, and the line advises `PORT_*`. When a `!` entry takes out a listed variable and another variable is listed by no entry, as with `["PORT_WEB_*", "!PORT_WEB_HTTP"]` for the Services `api` and `web`, one line says both:

```text
procly: the Group dev runs turbo, and turbo.json excludes PORT_WEB_HTTP with "!PORT_WEB_HTTP" in globalPassThroughEnv and does not pass PORT_* through to its tasks, remove that entry and add "PORT_*" to globalPassThroughEnv in turbo.json.
```

The line names one `!` entry and one variable, the first found, even when several are taken out. When the covered Services declare no port, it says `the PORT_ variables` in place of a name.

A Group that does not run turbo gets no such line, nor does a Worktree with neither file, nor one whose file cannot be read or does not hold a JSON object, which never stops `init`. Neither does turbo in loose mode, which passes its tasks the whole environment: `"envMode": "loose"` at the top level of the file, or `--env-mode=loose` (or `--env-mode loose`) in the turbo command. Init changes neither file, see [the recipe for a turbo monorepo](configuration.md#a-turbo-monorepo). These limits remain:

- A root script that reaches turbo through another script is not seen to run it.
- A task written behind an option, as `lint` in `turbo run dev --filter web lint`, is not checked.
- The line may show although turbo passes the variables when they are listed under the task of one package, such as `web#dev`, or in the `turbo.json` of a package, or when Turborepo 1 infers a mode that passes them, since init reads none of these.
- Init applies a `!` entry to what any of the 4 keys lists. Whether Turborepo scopes it that way is not verified.

## The compose file

Procly looks for `compose.yaml`, `compose.yml`, `docker-compose.yaml` and `docker-compose.yml`, in that order, and reads the first as written, without Docker and without resolving its variables. Every service of the file becomes a Compose service of the same name, and nothing in the file is modified (ADR 0004).

`init` reads the root of the Worktree only. A compose file in a subdirectory, such as `apps/api/docker-compose.yml` in a monorepo, is declared by hand with `compose_file` in the `[settings]` of `procly.toml`, with its services as Compose services, see [The compose file](configuration.md#the-compose-file). `procly doctor` names that line when it finds such a file.

- A port published on a host port is declared under a Port name. The well-known port of a known technology has its usual name (`db` for Postgres, `redis`, `smtp` and `http` for Mailpit). A port that the compose file reads from `${PORT_<NAME>:-5432}` is named `<name>`. Any other is `port`, or `port_<container port>` among several.
- A port written `${DB_PORT:-5432}` is declared at its default, and `DB_PORT` is derived from the Lease of its Port name, so that the compose file keeps interpolating the variable it already has. A variable that 2 services read is derived for the first only, since the Env file holds one template for it.
- A service that publishes several ports gets the `health` port that its technology probes, else the first.
- Ports with no host port, ranges, UDP ports and variables without a default are left out.
- A TCP port left out because its host side is a variable with no default (`$DB_PORT`, `${DB_PORT}`, `${DB_PORT?message}` or `${DB_PORT:?message}`) is named on stderr, with `--json` too, as `procly: postgres publishes ${DB_PORT}, which has no default, declare its port in procly.toml`. The proposal carries the same sentence as a comment above the Compose service, one line per variable. `init` reads neither a `.env` nor the environment to resolve it. The line is written when the container side is one port, as a number or a variable, so a range gets none.

Known technologies run in the mode that keeps their data apart at the least cost, see [Logical resources and Drivers](configuration.md#logical-resources-and-drivers). A Postgres image (`postgres`, `postgis`, `pgvector`, `timescaledb` and `postgresql`) that publishes a port is proposed Logical when its `POSTGRES_USER` and `POSTGRES_PASSWORD` are unset or `postgres`, the credentials the bundled Driver builds its URLs with, otherwise it is Shared, with the Driver `postgres` and a `dev` resource named after its `POSTGRES_DB`. Without a `POSTGRES_DB`, or with one that names a maintenance database (`postgres`, `template0` or `template1`), the resource is named after the Repository instead: the directory name of its Main worktree, the same from every Worktree, lowercased into letters, digits and underscores (`acme-shop` gives `acme_shop`) and cut to 29 characters. A Repository called after a maintenance database gets `_dev` appended, and one with no usable name gets `app`. Stderr says which name was chosen and why, so that you review it. The Services that use the database still have to read it, for example `DATABASE_URL = "{services.postgres.resources.dev.url}"` in their `env`. Every other service is proposed Shared. A Redis image (`redis`, `redis-stack`) that publishes a port is Logical too, with the Driver `redis` and a resource `main`, which the Driver numbers, so no `name` is set. Valkey and KeyDB, which the bundled Driver is not written for, are Shared.

An image is recognised by its name alone, wherever it comes from and whatever its tag.

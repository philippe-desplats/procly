<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/procly-horizontal-couleur-sombre.svg">
  <img src="docs/brand/procly-horizontal-encre.svg" alt="Procly" height="64">
</picture>

**A local supervisor for coding agents, built for parallel git worktrees**

Agents call `procly up` instead of starting dev servers and containers themselves, so parallel agents and parallel worktrees never duplicate a process, a container or a port. Procly comes as a command line and a macOS desktop app over the same Daemon.

[![CI](https://github.com/philippe-desplats/procly/actions/workflows/ci.yml/badge.svg)](https://github.com/philippe-desplats/procly/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/philippe-desplats/procly?sort=semver)](https://github.com/philippe-desplats/procly/releases)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/License-MIT%20OR%20Apache--2.0-blue.svg)](#license)

<img src="docs/demo.gif" alt="Procly in action" width="720" />

</div>

2 agents in 2 worktrees of the same repository both run `npm run dev`. One gets `EADDRINUSE`, the other quietly takes another port that nothing else knows about, and the server the first agent started an hour ago is still running. Procly puts one authority in front of all of it.

## Why

Coding agents are good at starting servers and bad at keeping track of them. Each agent sees its own shell, not the dev server another agent left running, nor the worktree next door that declared the same port. Run several agents in parallel worktrees and you get duplicate servers, port collisions, containers started twice and processes nobody stops.

Procly is a single per-user Daemon that owns every Service, port and container across all your Repositories and Worktrees. A Service is declared once in `procly.toml`, and `procly up web` either starts it or answers that it already runs, with where to reach it. Each Worktree gets its own persistent ports, called Leases, so a second Worktree never fights the first one for port 3000. The agent gets one command, a stable exit code and a line it can read, and the Daemon does the bookkeeping.

## Features

- **One Daemon for everything**: a Service runs at most once per Worktree, and a second `procly up` is a Reuse of the running one, never a duplicate.
- **Persistent Leases per Worktree**: the Main worktree keeps the ports `procly.toml` declares, other Worktrees get a Pool port or one from the Range (`24000-24999` by default), and the port stays the same across restarts.
- **Derived variables**: URLs and names that embed a port or the Worktree follow the Lease, injected into the Service and mirrored in a git-excluded `.env.procly`. Your `.env` is never rewritten.
- **Health checks and Port mismatch**: `up` returns once a TCP or HTTP check passes on the Lease, and stops a Service that listens on another port than the one it was given.
- **Restart and idle stop**: a Service that crashes after it was healthy is restarted with backoff, and one that stays silent and idle for 30 minutes is stopped, so forgotten dev servers do not pile up.
- **Jobs**: `procly run` starts a bounded command deduplicated by its Fingerprint, and `procly wait` returns its real exit code.
- **Compose services**: Procly drives the compose file you already have through `docker compose` v2, never modifies it, and shares one container between Worktrees, counted by Worktree and stopped after a Grace period.
- **Logical resources**: a Driver gives each Worktree its own Postgres database or Redis index inside that one container. Postgres and Redis Drivers ship with Procly, and a new technology is a TOML file, such as the [Driver for an S3-compatible store](docs/configuration.md#example-a-driver-for-an-s3-compatible-store) in the docs.
- **Isolated mode, opt-in**: a Compose service set to `isolation = "isolated"` runs one container per Worktree instead, for an application that cannot share one, and its Retention policy declares what happens to that container and its volumes once the Worktree is removed.
- **Worktree lifecycle**: `procly worktree release` stops a Worktree's work and releases its Leases before you remove it, and `procly gc` lists the Orphans removed Worktrees left behind, which `gc --apply` deletes.
- **Groups**: keep your monorepo-wide dev command as one unit that covers several Services.
- **Agent steering, opt-in**: `procly agent install` writes a Rules block into `AGENTS.md` and a Guard into `.claude/settings.json`, a Claude Code hook that blocks a dev-server command and answers with the Procly command to run. `--agent codex` and `--agent cursor` install the same Guard for Codex and Cursor, in `.codex/hooks.json` and `.cursor/hooks.json`. `--local` steers only your own agents in a Repository whose team does not use Procly: the Guard goes into `.claude/settings.local.json`, the Rules come from the instructions of `procly mcp`, and nothing git tracks changes.
- **Reversible**: `procly off` makes the Guard and the Rules block stand aside, and `procly eject` removes everything Procly wrote into a Worktree, and `procly eject --repository` into the whole Repository.
- **Crash tolerant**: Services run in process groups of their own and outlive a crashed Daemon, which the next Daemon re-attaches. A launchd agent or systemd user unit can start the Daemon with your session.
- **Self-check**: `procly doctor` checks the installation and the Repository, and gives the command that fixes each problem.
- **Integrations**: `procly mcp` serves the Daemon verbs as MCP tools, `procly worktree hooks` makes Worktrunk run `worktree init` and `worktree release`, and with `portless = true` each HTTP Lease gets a Portless alias that does not change from one Worktree to the next.
- **Built for agents to parse**: stable exit codes, and a versioned `--json` document on every command but `guard` and `mcp`.
- **[Desktop app](#desktop-app) for macOS**: see what runs and what needs you across every Repository and Worktree, read the Output and act from the keyboard.

## Installation

Procly is one binary, `procly`, for macOS (Apple silicon and Intel) and Linux (x86_64 and arm64). It needs no runtime, and the Daemon starts on demand, from the first command that needs it. Windows is not supported.

### Homebrew

```sh
brew trust philippe-desplats/procly
brew install philippe-desplats/procly/procly
procly --version
```

Homebrew 7 refuses to load a formula or a cask from a tap that is not trusted, hence `brew trust philippe-desplats/procly` first. The formula lives in the tap [`philippe-desplats/homebrew-procly`](https://github.com/philippe-desplats/homebrew-procly) and installs the binary of the matching GitHub release.

On macOS 13 or newer, the desktop app has a cask of its own. It installs `Procly.app` and the `procly` command line it carries, so it replaces the formula: run `brew uninstall procly` first, otherwise `procly` stays the formula's.

```sh
brew trust philippe-desplats/procly
brew install --cask philippe-desplats/procly/procly-app
```

The bundle is signed and notarized, one per architecture, and `brew upgrade --cask procly-app` moves to a newer release. See [Installing Procly](docs/install.md).

### GitHub Releases

Each [release](https://github.com/philippe-desplats/procly/releases) carries one archive per platform and a `SHA256SUMS` file:

| Platform | Archive |
| --- | --- |
| macOS, Apple silicon | `procly-<version>-aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `procly-<version>-x86_64-apple-darwin.tar.gz` |
| Linux, arm64 | `procly-<version>-aarch64-unknown-linux-gnu.tar.gz` |
| Linux, x86_64 | `procly-<version>-x86_64-unknown-linux-gnu.tar.gz` |

```sh
version=0.8.0
target=aarch64-apple-darwin
base=https://github.com/philippe-desplats/procly/releases/download/v$version
curl -fsSLO $base/procly-$version-$target.tar.gz
curl -fsSLO $base/SHA256SUMS
grep " procly-$version-$target.tar.gz\$" SHA256SUMS | shasum -a 256 --check
tar -xzf procly-$version-$target.tar.gz
install procly-$version-$target/procly /usr/local/bin/procly
```

On Linux, `sha256sum --check` replaces `shasum -a 256 --check`. The Linux archives are built on Ubuntu 22.04 and need glibc 2.35 or newer.

### From source

`cargo install` needs Rust 1.99 or newer, the `rust-version` of the crate, and refuses an older compiler.

```sh
cargo install --locked --git https://github.com/philippe-desplats/procly --tag v0.8.0 --bin procly
```

Leave out `--tag` to install the head of `main`. From a clone, `rustup` uses the toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml), and `cargo install --locked --path crates/procly --bin procly` does the same. See [Installing Procly](docs/install.md) for the details.

### Optional tools

- `docker compose` v2, only for Compose services.
- `lsof` and a running Docker engine, for `procly status` to list Foreign processes and containers.
- [Portless](https://github.com/vercel-labs/portless), only with `portless = true` in `[settings]`, see [Portless aliases](docs/configuration.md#portless-aliases).
- [Worktrunk](https://github.com/max-sixty/worktrunk), only for `procly worktree hooks`, see [Worktrunk](docs/worktree-init.md#worktrunk).

## Usage

Declare your Services in `procly.toml` at the root of the Repository (or let `procly init` propose one), then:

```console
$ procly up web
api started http://localhost:24081 port 24081 (needed by web)
web started http://localhost:24080 port 24080
$ procly up web
api reused http://localhost:24081 port 24081 (needed by web)
web reused http://localhost:24080 port 24080
```

Run from another Worktree of the same Repository, the same command starts its own copy on its own Leases. The daily commands:

```sh
procly up web              # start web and what it needs, wait until healthy, print where to reach each of its ports
procly up                  # start every declared Service, each after what it needs
procly env web             # print the variables Procly injects into web, without starting it
procly logs web            # the recent output of web, without escape sequences unless on a terminal or with --color
procly logs --follow web   # the output of web as it arrives, until it ends or Ctrl-C
procly status              # the Services and Jobs of this Worktree, a declared Service that never ran as stopped
procly status --all        # every Worktree of every Repository the Daemon knows
procly status --dismiss-ended   # forget what the last Daemon stop ended in this Worktree, which status lists
procly down web            # stop web with its whole process tree
procly down                # stop every Service of this Worktree
procly restart web         # stop web and start it again with the environment of its last up, on the same Lease

job=$(procly run "npm test")   # start a Job, or find the same one running
procly wait "$job"             # print its output and exit with its exit code
```

Setting up a Repository and its Worktrees:

```sh
procly init                # propose a procly.toml from the dev scripts, the .env.example ports and the compose file
procly worktree init       # prepare a fresh Worktree: copy untracked files, run setup commands
procly worktree release    # before removing a Worktree: stop its work, release its Leases, delete its output directory (its logs), keep the rest of its data
procly worktree release --dry-run   # print what the release would do, change nothing
procly worktree hooks      # make Worktrunk run worktree init and release, in .config/wt.toml
procly agent install       # write the Rules block and the Guard, nothing is written without it
procly agent update        # bring them up to date after an upgrade of Procly or a change of the Services
procly off                 # make the Guard and the Rules block stand aside (procly on reverts)
procly eject               # remove everything Procly wrote into this Worktree (--repository: the whole Repository)
procly gc                  # list the Orphans removed Worktrees left behind (--apply deletes them)
procly doctor              # check the installation and this Repository, with the command that fixes each problem
procly unit install        # start the Daemon with your session (launchd or systemd)
procly daemon stop         # stop the Daemon and its Services, whatever version of Procly started it
procly mcp                 # serve run, wait, logs, up, down, env, status, worktree init and release, gc and doctor as MCP tools (docs/mcp.md)
```

Every command but `guard`, `mcp` and a bare `daemon` accepts `--json` and then prints one document carrying a `schema_version`. Exit codes are stable, so an agent can branch on them without parsing the output: 0 on success, 2 on a usage error, 3 when a Service ended before it was healthy, 4 on a Port mismatch, 5 on a conflict with something running outside Procly, 6 when `gc --apply` could not delete every Orphan, 7 when `doctor` found a problem, 124 on a timeout, 125 when Procly itself fails. See [Exit codes](docs/exit-codes.md) and [JSON output](docs/json.md).

To point your agents at Procly, run `procly agent install` once and commit what it writes. The Guard covers Claude Code: it reads each Bash call through a `PreToolUse` hook, lets unknown commands through without asking the Daemon, and denies a known dev-server or `docker compose up` command with the equivalent Procly command. See [Steering agents to Procly](docs/agents.md).

Agents that prefer MCP to a shell can use `procly mcp`, a stdio MCP server whose tools return the `--json` document of `run`, `wait`, `logs`, `up`, `down`, `env`, `status`, `worktree init`, `worktree release`, `gc` and `doctor`. You register it with your agent yourself, for example `claude mcp add procly -- procly mcp`, and Procly writes no agent configuration. See [The MCP server](docs/mcp.md).

## Desktop app

The desktop app, `Procly.app` for macOS 13 or newer, is for the developer who keeps an eye on several agents: see at a glance what runs and what needs you across your Repositories and Worktrees, read the Output of what broke, and act from the keyboard.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/desktop-overview-dark.png">
  <img src="docs/desktop-overview-light.png" alt="The Overview: what needs you, the tiles of each Worktree and the Output of a failed Service" width="720">
</picture>
</div>

- The sidebar lists your Repositories and their Worktrees, with the reason under a Worktree that needs you: a Service or a Job that failed, or a Foreign process. Doctor, Orphans and Settings sit at its foot.
- The Overview pins what needs you on top, then draws a tile for each Process service, Isolated Compose service, Job and Foreign process, grouped by Worktree.
- The Output drawer is docked under the tiles, with 1 tab that follows the selection and the tabs you pin. A new failure pins its own.
- The bottom bar shows the state of the Daemon and what Enter does for the selection.
- `⌘K` opens the Actions panel for the selection, its Worktree and Procly, and typing on a list filters it by name, Worktree or port.
- Doctor shows the checks of `procly doctor` with the command that fixes each problem, Orphans deletes the Orphans you tick, and Settings holds your preferences, such as the editor and the terminal to open a Worktree in.

<div align="center">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/desktop-actions-dark.png">
  <img src="docs/desktop-actions-light.png" alt="The Actions panel open over the screen of a Worktree" width="720">
</picture>
</div>

The app holds no logic of its own: it is a client of the same Daemon as the command line, over the same socket, and runs `procly doctor` and `procly daemon stop` through the copy of `procly` it embeds ([ADR 0009](docs/adr/0009-cli-is-the-contract.md), [ADR 0017](docs/adr/0017-the-desktop-app-is-a-workbench.md)). Its menu bar glyph shows when something needs you, and turns to an outline when the Daemon cannot be reached.

Install it with [its Homebrew cask](#homebrew).

## Try it without touching your setup

The repository ships a playground. It builds a throwaway `HOME` under `/tmp`, holding a copy of [`sample/project`](sample/project) as a git repository with a second Worktree, and runs a separate Daemon whose state directory is inside it, so your real Procly state is never touched. The sample Services need nothing but `python3`.

```sh
source sample/demo.sh            # builds procly with cargo, or uses the one on your PATH
procly up web                    # in ~/acme-shop, the Main worktree
cd ../acme-shop-checkout
procly up web                    # the same Services on other ports
procly status --all
procly_demo_cleanup              # stop the demo Daemon and remove the temp dir
```

See [`sample/README.md`](sample/README.md) for details and for regenerating the demo GIF with [VHS](https://github.com/charmbracelet/vhs).

## Configuration

`procly.toml` is versioned with the Repository and declares the Services the team shares. `procly.local.toml`, excluded from git, holds personal overrides for one Worktree, and `config.toml` in `$PROCLY_CONFIG_DIR`, else `$XDG_CONFIG_HOME/procly`, else `~/.config/procly`, holds personal `[settings]` for every Repository. The Daemon reads them again on every `procly up`, no restart needed.

```toml
[services.web]
run = "pnpm --filter web dev --port {ports.http}"   # {ports.http} is the Lease of this Worktree
ports = { http = 5173 }
needs = ["api"]

[services.web.env]
API_URL = "http://localhost:{services.api.ports.http}"

[services.api]
run = "pnpm --filter api dev --port {ports.http}"
ports = { http = { port = 4000, pool = [4100, 4101] } }   # a Pool for registered callback ports
needs = ["db"]

[services.api.env]
DATABASE_URL = "{services.db.resources.dev.url}"

[services.api.health]
path = "/health"

[services.db]
compose = "postgres"        # a service of the compose file you already have
driver = "postgres"         # one database per Worktree in the one container
ports = { db = 5432 }

[services.db.resources.dev]
name = "app"

[worktree]
copy = [".env"]             # copied from the Main worktree by `procly worktree init`
setup = ["pnpm install"]
```

An unknown key is an error, so a typo never goes unnoticed. [Configuration](docs/configuration.md) documents every key, Groups, Compose services, Drivers, Pinned branches and the `[settings]` table, such as `port_range`, `health_timeout` and `idle_timeout`.

## How it works

- The first `procly` command that needs the Daemon starts it, one per user (`procly init` and the Guard on a command it does not recognize never do), which listens on a Unix socket in its state directory (`$PROCLY_STATE_DIR`, else `$XDG_STATE_HOME/procly`, else `~/.local/state/procly`) and never on a TCP port. The CLI is a client of that socket.
- `procly up` resolves the Repository and the Worktree from the current directory, grants the Leases, starts the Service by `/bin/sh -c` in a session and a process group of their own with its Leases and Derived variables in the environment, and waits for its health check.
- Leases, running Services and containers are recorded as atomic JSON documents in the state directory. A Daemon that crashed leaves its Services running, and the next one re-attaches those still listening on their Lease and stops what is left of the others.
- Stopping a Service sends `SIGTERM`, or the [`stop_signal`](docs/configuration.md#how-a-service-is-stopped) it declares, to its process group, then to the other groups of its session once its leader has ended, waits until everything in the session is gone, and sends `SIGKILL` to every group of it that still has a process once the stop timeout has passed. A task that runs in a process group of its own, as every task of `turbo run dev` does, is stopped with it. The Daemon waits for the leader it started without reaping it: once the leader has ended it stays a zombie that keeps its pid, and the id of its session, until the whole tree is gone or has been killed, so that no other process can take them while the tree is looked for, and a process that a member starts as it is asked to stop is found too. For a Service it re-attached after a restart, the Daemon takes a process into the tree through the id of the session only while a listing shows the leader running with the start it recorded. Once that leader has ended the tree keeps the processes it knew, by pid and start, and what they started since while one of them is left, and a session whose members all ended is never taken in again, since the system may have given its id to another process by then. Four limits apply:
  - A process that calls `setsid` leaves the session, so it leaves the Service and survives `down`, with its port, and `procly status` then shows it as a Foreign process. Node's `child_process.spawn(..., { detached: true })` does this. The owner accepted this limit.
  - The leader of a Service is a session leader, so it can no longer call `setpgid` on itself: the call fails with `EPERM`. A tool that treats that failure as fatal no longer starts, which mostly concerns interactive shells with job control. `set -m` inside `run` still works. The owner accepted this limit too.
  - A Service that an older Daemon started, and a Service whose leader ended while no Daemon ran, are followed by their process group only. A task of theirs that runs in a process group of its own is not stopped with them. A Service the Daemon re-attached cannot be held like one it started, so a process that a member of it starts as it is asked to stop is not found if that member ends before the next listing, and the Daemon says in its log that it cannot tell it from another tree's.
  - When the Daemon cannot list the processes of the system, it signals the process group of the leader only, and nothing at all when it cannot tell that the leader is still the process it started either. A task in a group of its own is left running. A Service found running in that state with something answering on its Lease is kept as it was, never stopped on a guess, and `up` answers `reused` with a warning that the Daemon cannot tell that the Service is what answers, on stderr, or in the `warnings` of the Service in `up --json` and in the result of the MCP tool. A listener it has in a group of its own may show as a Foreign process in the meantime. The Service is judged again as soon as the processes can be listed, within a second without any request or at once by `up`. If its tree listens on its Lease it stays and is a Service like any other, and if not it is stopped as a Service that no longer listens on its Lease is, and the process holding the port is shown as a Foreign process and never signalled. A leader found running with the start it recorded that ends while the processes cannot be listed keeps its process group as the Service's, whether no listing has shown the tree yet or one showed it leading before the list turned unreadable: the Daemon signals it with `SIGKILL` as soon as it sees the leader end, and `down` does too. Only a listing that shows the leader gone ends this, and the tree then follows the processes it knew. Without a listing its session is not reached, so a listener in a group of its own keeps its port until someone stops it, and `procly status` shows it as a Foreign process. A leader recorded by an older Daemon without its start proves nothing once it ended, and its group is left alone. The one window left is that the system may have given the id of a group whose members all ended to another process, which is then signalled, since without a listing nothing tells that the group is still the Service's. A Service the Daemon started itself has no such window: its leader is held unreaped, and the Daemon sends `SIGKILL` to the group of the ended leader at once, without waiting for the other members of the group to stop on their own, since it cannot see them go.
- Compose services go through the `docker compose` v2 CLI and the compose file of the Repository, which Procly never modifies.

The structuring decisions are recorded in [`docs/adr/`](docs/adr), the vocabulary in [`GLOSSARY.md`](GLOSSARY.md). See also [The Daemon across crashes and sessions](docs/daemon.md), [Preparing a Worktree](docs/worktree-init.md), [Releasing a Worktree](docs/worktree-release.md), [Collecting Orphans](docs/gc.md), [Checking the installation](docs/doctor.md), [Proposing a configuration](docs/init.md), [Removing Procly from a Repository](docs/eject.md) and [The MCP server](docs/mcp.md).

## Development

```sh
make build        # cargo build --workspace --all-targets --locked
make check        # format check, Clippy and rustdoc with warnings denied, then the tests
make fmt          # apply the formatting
```

The tests drive the built binary, each against a Daemon of its own in a temporary state directory, so they never touch a Daemon you run. Tests that need Docker skip themselves when `docker compose` v2 is unavailable.

## Contributing

Bug reports, ideas and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md) for how to report issues, the contribution flow, and the requirements a change must meet to be merged.

## Security

See [SECURITY.md](SECURITY.md) for how to report a vulnerability, the threat model and the project's supply-chain posture.

## Acknowledgements

Procly reuses ideas from Portly, a local process supervisor for coding agents released under the MIT license: its proven mechanics for PTYs, process-group stop, restart backoff, health checks, waiting on a Job with its real exit code, and port-occupant and Docker-publisher lookup. Procly is not a fork of Portly and rewrites those mechanics in Rust, see [ADR 0001](docs/adr/0001-own-supervisor-single-authority.md) and [`NOTICE`](NOTICE). Thanks also to the authors of [`process-wrap`](https://github.com/watchexec/process-wrap), [`portable-pty`](https://github.com/wezterm/wezterm/tree/main/pty) and [Tokio](https://tokio.rs), which Procly is built on.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

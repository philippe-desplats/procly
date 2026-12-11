# Contributing to Procly

Thanks for taking the time to contribute. This document explains how to report issues, propose changes, and the requirements your contribution must meet to be merged.

## Reporting bugs and requesting features

Open a [GitHub issue](https://github.com/philippe-desplats/procly/issues). For a bug, include your OS and architecture, the output of `procly --version`, the `procly.toml` involved (or the smallest one that reproduces it), the exact command you ran with its exit code, and what you expected versus what happened. The end of `daemon.log`, in the state directory (`~/.local/state/procly` by default), often holds the reason. For security issues, do not open a public issue: follow [SECURITY.md](SECURITY.md) instead.

## Proposing a change

1. Fork the repository and create a branch from `main`.
2. Make your change, with tests for any new behavior or bug fix.
3. Make sure `make check` passes locally (see below).
4. Open a pull request describing what changed and why. Link the issue it addresses if there is one.

Small fixes (typos, docs, obvious bugs) can go straight to a pull request. For larger changes, open an issue first to discuss the direction before investing time. A change that reverses a decision recorded in [`docs/adr/`](docs/adr) needs a new ADR.

## Requirements for acceptable contributions

A contribution is merged only once it meets all of the following:

- **Checks**: `make check` passes. It runs `cargo fmt --all --check` and `oxfmt --check`, Clippy on every target with warnings denied (the `pedantic` group is on for the whole workspace), rustdoc with warnings denied, `oxlint` and `tsc --noEmit`, then the tests, Vitest and a check that the generated TypeScript types of the protocol are committed. The CI runs the same `make` targets on macOS and Linux.
- **Protocol types**: a change to a type of `crates/procly-client/src/protocol.rs` lands with its regenerated TypeScript types in `apps/desktop/src/protocol/`. `cargo test --workspace` writes them, commit the result, or `make test` fails ([ADR 0015](docs/adr/0015-react-bun-and-oxc-for-the-desktop-frontend.md)).
- **Lint exceptions**: silence a lint with `#[expect(<lint>, reason = "...")]` on the smallest item, never with a bare `#[allow]`, so the reason is recorded and the build fails once the exception is no longer needed. `unsafe_code` is denied, see [`docs/rules/rust.md`](docs/rules/rust.md).
- **Tests**: new behavior and bug fixes ship with tests. The CLI is the contract, so integration tests in `crates/procly/tests/` drive the built binary, each against a Daemon of its own with an isolated state directory, and never touch the state directory of a Daemon you run. Pure logic gets unit tests in its module. A test that needs Docker is named `docker_*` and skips itself when `docker compose` v2 is unavailable.
- **Vocabulary**: code, docs and messages use the terms of [`GLOSSARY.md`](GLOSSARY.md), such as Service, Job, Lease and Worktree, not their synonyms.
- **Contract**: exit codes and `--json` documents are a public interface. A change to [`docs/exit-codes.md`](docs/exit-codes.md) is a breaking change of the CLI, and an incompatible change to a JSON document bumps its `schema_version`, see [`docs/json.md`](docs/json.md). Update the docs under `docs/` in the same pull request as the behavior they describe.
- **Commits**: messages follow [Conventional Commits](https://www.conventionalcommits.org/), for example `feat: procly init proposes a procly.toml` or `fix: never lose Service output while the Daemon empties its output file`. The history uses `feat`, `fix`, `docs`, `test`, `refactor` and `perf`, with `ci` and `chore` for workflows and tooling.
- **Cross-platform**: Procly targets macOS and Linux, on arm64 and x86_64. Keep platform-specific code behind `cfg` attributes or runtime checks, and never assume a tool of one platform is present on the other.
- **No AI or vendor attribution** in commits, code comments, or documentation.

## Local development

The toolchain is pinned in [`rust-toolchain.toml`](rust-toolchain.toml), and `rustup` installs it with `rustfmt` and Clippy on the first build.

`make check` also needs what the desktop app in `apps/desktop/` uses, even for a change that only touches the Daemon:

- [bun](https://bun.sh), the one package manager of the app, at the version `packageManager` pins in `apps/desktop/package.json`. Run `bun install --frozen-lockfile` in `apps/desktop` once and after each change of `bun.lock`. Only `bun.lock` counts, `package-lock.json` and `pnpm-lock.yaml` are ignored by git.
- Node, at the LTS version of `apps/desktop/.node-version`, because Vitest runs on it.
- On Linux, the system packages Tauri links against: `libwebkit2gtk-4.1-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`, `libxdo-dev` and `libssl-dev`.

A fresh clone builds with `cargo` alone, but the app it builds shows a placeholder page until `bun run build` has run in `apps/desktop`.

The app starts and restarts the Daemon with the `procly` beside its own executable. Run from the workspace, that is `target/debug/procly`, so build the CLI (`cargo build -p procly`) before using "Start the Daemon". `make bundle` builds a bundle that embeds the CLI as a sidecar, see `docs/rules/tauri.md`.

`make e2e` builds the app with the `e2e` feature and drives its real window against an isolated Daemon, see [ADR 0016](docs/adr/0016-end-to-end-tests-drive-the-built-app-through-webdriver.md). The app runs under a temporary `HOME`, so its settings, its Seen set, its window state and its webview caches stay out of yours. The runner needs `node` on the `PATH`, Bun alone cannot run it, and `make e2e` stops at once when `node` is missing. It is not part of `make check`, it opens a window, so run it on a machine where you can spare the display. On Linux it needs a display, run it as `xvfb-run --auto-servernum make e2e`. The CI runs it on every pull request. A run removes its temporary directories when it ends, so set `PROCLY_E2E_ARTIFACTS` to a directory to keep there the Daemon log, the output it captured and the app log of a failed run. The CI does, and uploads them as an artifact of the failed job.

```sh
make build        # cargo build --workspace --all-targets --locked
make fmt          # apply the formatting
make check        # what the CI runs, run it before pushing
make test-chunks  # the Rust tests in 3 chunks that all run, with one total, for a loaded machine
make e2e          # end-to-end tests of the desktop app, they open its window
```

The project rules live in [`docs/rules/`](docs/rules): [`rust.md`](docs/rules/rust.md) for crate layout, errors, async and tests, [`processes.md`](docs/rules/processes.md) for spawning, stopping and output capture. The API of `process-wrap` and `portable-pty` at the pinned versions is vendored under [`docs/reference/`](docs/reference/README.md), regenerated with `make docs`.

To try your build without touching your real Procly state, use the self-contained playground, which builds this checkout:

```sh
source sample/demo.sh
procly up web
procly_demo_cleanup
```

## License

Procly is licensed under either of the [MIT license](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.

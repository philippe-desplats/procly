# One entry point for local checks and CI, so both run exactly the same commands.
# `make check` is what to run before pushing.

CARGO ?= cargo
BUN ?= bun
APP ?= apps/desktop

.PHONY: check build fmt fmt-check lint test docs

check: fmt-check lint test

build:
	$(CARGO) build --workspace --all-targets --locked

fmt:
	$(CARGO) fmt --all
	cd $(APP) && $(BUN) run fmt

fmt-check:
	$(CARGO) fmt --all --check
	cd $(APP) && $(BUN) run fmt:check

lint:
	$(CARGO) clippy --workspace --all-targets --locked -- -D warnings
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --workspace --no-deps --locked
	cd $(APP) && $(BUN) run lint

# `cargo test` exports the TypeScript types of the protocol (ADR 0015), so a protocol change the frontend has not
# followed shows up as a diff here, a new type as an untracked file.
test:
	$(CARGO) test --workspace --locked
	cd $(APP) && $(BUN) run test
	git diff --exit-code $(APP)/src/protocol
	test -z "$$(git ls-files --others --exclude-standard $(APP)/src/protocol)" || { echo "untracked protocol types, commit them"; exit 1; }

# The Rust tests of `test` in 3 chunks, each with `--no-fail-fast`, then one total. For a loaded machine, where the whole
# suite can outlast 10 minutes and `test` stops at the first red test binary. It runs neither the app tests nor the checks
# on the generated protocol types, and `check` does not use it. scripts/test-chunks.sh says which binary is in which
# chunk, a new file under `crates/procly/tests/` goes to chunk 3. scripts/test-test-chunks.sh tests that script.
#
# Measured on 2026-12-10 on an 18 core Mac that was not idle, 1536 tests, test binaries already built. The load is the
# 1 minute load average at the start and at the end of the chunk:
#   chunk 1: 123 s, load 12 to 15
#   chunk 2: 117 s, load 15 to 24
#   chunk 3: 134 s, load 24 to 25
.PHONY: test-chunks

test-chunks:
	CARGO="$(CARGO)" bash scripts/test-chunks.sh

docs:
	python3 scripts/vendor-docs.py

# The app embeds the CLI as a sidecar (`Procly.app/Contents/MacOS/procly`). The sidecar is declared in
# `tauri.bundle.conf.json`, not in `tauri.conf.json`: Tauri copies a declared sidecar over `target/<profile>/procly`
# at every build of the app, which is the CLI the tests run. Everything that builds a bundle goes through `bundle`.
# `PROFILE=release` embeds an optimised CLI, `TAURI_ARGS` goes to `tauri build` (`--bundles app`, `--features e2e`).
PROFILE ?= debug
TRIPLE := $(shell rustc --print host-tuple)
SIDECAR := $(APP)/src-tauri/binaries/procly-$(TRIPLE)
TAURI_ARGS ?=

.PHONY: sidecar bundle

sidecar:
	$(CARGO) build --package procly --locked $(if $(filter release,$(PROFILE)),--release)
	mkdir -p $(dir $(SIDECAR))
	cp target/$(PROFILE)/procly $(SIDECAR)

bundle: sidecar
	cd $(APP) && $(BUN) run tauri build $(if $(filter debug,$(PROFILE)),--debug) --config src-tauri/tauri.bundle.conf.json $(TAURI_ARGS)

# The end-to-end tests (ADR 0016) drive the real app, built with the `e2e` feature, against a real Daemon. They are not
# part of `check`. The runner isolates the Daemon in temporary directories and the app finds its `procly` beside its
# executable, so the build goes through `bundle` like every build that embeds the CLI. A macOS bundle is an `.app`,
# Linux has no `app` bundle type and runs the executable the build leaves in `target`.
ifeq ($(shell uname -s),Darwin)
E2E_BUNDLES := --bundles app
E2E_APP := $(CURDIR)/target/debug/bundle/macos/Procly.app/Contents/MacOS/procly-desktop
else
E2E_BUNDLES := --no-bundle
E2E_APP := $(CURDIR)/target/debug/procly-desktop
endif

.PHONY: e2e

# The runner, WebdriverIO, runs on Node, which has to be on the `PATH`: run by Bun 1.4.3 alone it fails with "The
# superclass is not a constructor". The app runs under a temporary `HOME` the runner makes (`e2e/environment.ts`).
e2e:
	@command -v node >/dev/null || { echo "make e2e needs node on the PATH, see CONTRIBUTING.md"; exit 1; }
	$(MAKE) bundle TAURI_ARGS="--features e2e $(E2E_BUNDLES)"
	cd $(APP) && PROCLY_E2E_APP="$(E2E_APP)" PROCLY_E2E_TEST_SERVER="$(CURDIR)/target/debug/procly-test-server" $(BUN) run e2e

# The scripts the release workflow runs, see docs/releasing.md. Needs nothing but bash.
.PHONY: test-release-scripts

test-release-scripts:
	bash scripts/test-release-scripts.sh

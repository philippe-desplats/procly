mod ansi;
mod client;
mod config;
mod daemon;
mod daemon_stop;
mod derived;
mod doctor;
mod driver;
mod duration;
mod envfile;
mod follow;
mod guard;
mod init;
mod json;
mod lifeline;
mod mcp;
mod output;
mod placeholder;
mod ports;
mod printable;
mod proposal;
mod shell;
mod status;
mod topology;
mod unit;

use std::fmt::Write as _;
use std::io::{IsTerminal as _, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::Context as _;
use clap::{Args, Parser, Subcommand, ValueEnum};
// The protocol, the start of processes and the state directory live in `procly-client`, shared with the desktop app,
// and keep their paths in this crate.
use procly_client::{protocol, spawn, state_dir};

use crate::ansi::Sequences;
use crate::protocol::{
    BlockOutcome, BlockReport, CheckStatus, Conflict, EjectReport, ErrorKind, Held, HooksOutcome, InitReport, JobEnd,
    KeptBecause, KeptLease, Killed, LeaseHeld, Occupant, ReleaseReport, Released, Request, Response, ServiceEnd,
    Spared, StartOutcome, StopSignal, Stopped, UpService, Written,
};
use crate::state_dir::StateDir;

/// The exit code of `wait` for a Job killed on timeout, and of `up` for a Service never healthy, the one
/// `timeout(1)` uses.
const EXIT_TIMEOUT: u8 = 124;
/// How many lines of output `up` prints when a Service fails to become healthy.
const OUTPUT_TAIL_LINES: usize = 20;
/// The exit code of `up` for a Service that ended before it became healthy.
const EXIT_SERVICE_ENDED: u8 = 3;
/// The exit code of `up` for a Service whose process listened on another port than its Lease.
const EXIT_PORT_MISMATCH: u8 = 4;
/// The exit code of `up` for a Compose service whose Leases or container name are held by what runs outside Procly,
/// or for a Group asked to start over a Service it covers that runs on its own, and of `worktree hooks` for a hook the
/// Worktrunk config sets already.
const EXIT_CONFLICT: u8 = 5;
/// The exit code of `gc --apply` when some Orphan could not be deleted.
const EXIT_GC_FAILED: u8 = 6;
/// The exit code of `doctor` when some check found a problem.
const EXIT_DOCTOR_FAILED: u8 = 7;
/// The exit code of a command that failed in Procly itself, the one `timeout(1)` uses for its own failures.
const EXIT_PROCLY_FAILURE: u8 = 125;

/// The arguments of `logs`. Its `--json` says what it prints with `--follow`, which is no longer one document.
#[derive(Debug, Args)]
#[command(mut_arg("json", |json| json.help(
    "Print one JSON document carrying a `schema_version` on stdout instead of text, and with --follow, one JSON \
     document per line (NDJSON). A command that fails still reports on stderr and exits with the same code. See \
     docs/json.md."
)))]
struct LogsArgs {
    #[command(flatten)]
    json: JsonFlag,
    /// Stream the output as it arrives, until the Job or the Service ends or Ctrl-C.
    #[arg(long)]
    follow: bool,
    /// Keep the terminal escape sequences of the output, colours included, also through a pipe and with --json.
    /// Without it they are kept only in text written on a terminal.
    #[arg(long)]
    color: bool,
    job_or_service: String,
}

/// The flag that turns the text of a command into one JSON document.
#[derive(Debug, Clone, Copy, Args)]
struct JsonFlag {
    /// Print one JSON document carrying a `schema_version` on stdout instead of text. A command that fails still
    /// reports on stderr and exits with the same code. See docs/json.md.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Parser)]
#[command(
    name = "procly",
    version,
    about,
    after_help = "Exit codes: 0 on success, 2 on a usage error, 3 when `up` or `restart` finds the Service ended \
                  before it was healthy, 4 when `up` or `restart` finds a Port mismatch, 5 when `up` or `restart` finds \
                  a conflict, with what runs outside Procly or because a Group is asked to start over a Service it \
                  covers that runs on its own, and for a Group nothing is started or stopped, 6 when `gc --apply` could not delete \
                  every Orphan, 7 when `doctor` found a problem, 124 when `wait` finds the Job timed out or `up` or `restart` \
                  waited past the health timeout, 125 when Procly itself fails, otherwise `wait` exits with the Job's own code (128 + N for a Job killed by \
                  signal N) and `worktree init` with the code of the setup command that failed. See \
                  docs/exit-codes.md."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Start a Job running a shell command in the current directory, print its identifier on stdout, and on stderr
    /// `started`, or `reused` when the same command already runs in the same Worktree and directory.
    Run {
        /// Kill the Job's whole process tree once it has run this long, as a number followed by `ms`, `s`, `m`, `h` or `d`
        /// (`500ms`, `90s`, `5m`, `1h`), a bare number meaning seconds. `procly wait` then exits with 124.
        #[arg(long, default_value = "30m", value_parser = duration::parse)]
        timeout: Duration,
        #[command(flatten)]
        json: JsonFlag,
        /// The command, run by `/bin/sh -c`.
        command: String,
    },
    /// Start a declared Service of the current Worktree, or find it running, wait until it is healthy and print
    /// its name, `started` or `reused`, then each of its Leases, by its URL when its scheme is known and by its Port
    /// name otherwise, on one line. A Service covered by a Group that runs is
    /// `reused (via <group>)`. Without a Service, start every declared Service no Group covers, one line each.
    #[command(
        after_help = "Exit codes: 0 when the Service is healthy, 3 when it stopped before it became healthy \
                            (it exited, was killed by a signal, was stopped by `procly down` or for being idle, or kept crashing \
                            until Procly gave up restarting it), 4 when it listened on another port than its Lease \
                            (Port mismatch) and its process tree was stopped, 5 on a conflict, when what it needs is held \
                            outside Procly or a Group is asked to start over a Service it covers that runs on its own, \
                            with the command that frees it, which Procly never runs, and for a Group nothing is started \
                            or stopped, 124 when it \
                            did not become healthy \
                            within its health timeout and its process tree was stopped, 125 when Procly itself \
                            fails. See docs/exit-codes.md."
    )]
    Up {
        /// Exclude the files Procly generates through the `.gitignore` of the Worktree, as a Managed block, instead
        /// of the git exclude file shared by the Repository.
        #[arg(long)]
        gitignore: bool,
        #[command(flatten)]
        json: JsonFlag,
        service: Option<String>,
    },
    /// Print the variables Procly injects into a Service of the current Worktree as shell exports: its Leases, its
    /// Derived variables, `PROCLY=1` and `PROCLY_SERVICE`. Without starting it, nor the environment of the caller.
    #[command(
        after_help = "Run a one-off command with the environment of a Service: `eval \"$(procly env web)\"`. \
                      Exit codes: 0 on success, 125 when Procly itself fails, such as for a Service that is not \
                      declared or a Derived variable that cannot be rendered. See docs/exit-codes.md."
    )]
    Env {
        #[command(flatten)]
        json: JsonFlag,
        service: String,
    },
    /// Stop a Service of the current Worktree, or all of its Services without an argument, with their whole
    /// process trees. The Daemon logs who asked. A Compose service is let go of instead: its container keeps
    /// running while another Worktree needs it, then stops after its Grace period.
    Down {
        #[command(flatten)]
        json: JsonFlag,
        service: Option<String>,
    },
    /// Restart a Service of the current Worktree with the environment of its last `up`, which the Daemon holds in
    /// memory, not the environment of this shell: stop it if it runs, start the Services it needs that do not run,
    /// start it again on the same Lease and wait until it is healthy. Prints what `up` of the Service prints. A Service
    /// covered by a Group that runs is restarted through its Group.
    #[command(
        after_help = "The Daemon holds no environment for a Service a previous Daemon started, nor after a Worktree \
                      release: run `procly up <service>` from a shell in the Worktree first. Exit codes: those of \
                      `procly up`, 0 when the Service is healthy, 3 when it stopped before it became healthy, 4 on a \
                      Port mismatch, 5 on a conflict, when what it needs is held outside Procly or a Group is asked to \
                      start over a Service it covers that runs on its own, with the command that frees it, which Procly \
                      never runs, and for a Group nothing is started or stopped, also when there is no environment to \
                      restart with, 124 past its health timeout, 125 when Procly itself fails, such as for a Service \
                      with no environment to restart with and no Group to refuse. See docs/exit-codes.md."
    )]
    Restart {
        #[command(flatten)]
        json: JsonFlag,
        service: String,
    },
    /// Wait for a Job to end, print its output and exit with its exit code (124 on timeout).
    Wait {
        #[command(flatten)]
        json: JsonFlag,
        job: String,
    },
    /// Print the recent output of a running or ended Job, or of a Service of the current Worktree.
    #[command(
        after_help = "A Job identifier printed by `procly run` names that Job, any other name a Service of the current \
                      Worktree, whose output is kept across a restart of the Daemon. For a Service a running Group \
                      covers, it is the output of the Group, and a line on stderr names the Group, or the `group` key \
                      with `--json`. Escape sequences are left out unless stdout is a terminal, always \
                      with `--json`, and `--color` keeps them. The output of a Compose service \
                      is the last 1000 lines of its container, read with `docker compose logs`. With `--follow` the \
                      output streams as it arrives, through the automatic restarts of a Service, until the Job or the Service \
                      ends or Ctrl-C, and `--json` then prints one JSON object per line, ended by an `ended` line \
                      that Ctrl-C never prints. A Compose service cannot be followed, the error gives the \
                      `docker compose logs -f` command to run. Exit codes: 0 on success, also on Ctrl-C, 125 when \
                      Procly itself fails, such as for a name that is neither a Job nor a Service. See \
                      docs/exit-codes.md and docs/json.md."
    )]
    Logs(LogsArgs),
    /// Print the Repository, the current Worktree, its Services and its Jobs. A declared Service that never ran is
    /// `stopped`.
    Status {
        /// Report every Worktree of every Repository the Daemon knows, not only the current one.
        #[arg(long)]
        all: bool,
        /// Forget the Services and Jobs a Daemon stop ended in the current Worktree, then print the status. It
        /// starts and stops nothing.
        #[arg(long, conflicts_with = "all")]
        dismiss_ended: bool,
        /// Print JSON carrying a `schema_version`, instead of compact text.
        #[arg(long)]
        json: bool,
    },
    /// Prepare a Worktree, or run its Worktree release before it is removed.
    Worktree {
        #[command(subcommand)]
        command: WorktreeCommand,
    },
    /// Manage the Session unit, which starts the Daemon with your session: a launchd agent on macOS, a systemd user
    /// unit on Linux. Without it, the first command of a session starts the Daemon on demand.
    Unit {
        #[command(subcommand)]
        command: UnitCommand,
    },
    /// Steer coding agents to Procly: write the Rules block into the instruction file of the current Worktree, and the
    /// Guard into its Claude Code settings. Nothing is written unless you run this.
    Agent {
        #[command(subcommand)]
        command: AgentCommand,
    },
    /// Make the Guards and Rules blocks of this Repository stand aside, so that its agents start dev servers and
    /// containers as they did before Procly. Nothing is removed, `procly on` brings them back.
    Off {
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Bring back the Guards and Rules blocks of this Repository after `procly off`.
    On {
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Remove everything Procly wrote into this Worktree: stop its Services, Jobs and Isolated containers, then take
    /// out its Rules blocks, Guard and Env file that nobody edited, and print what was removed and what was left.
    /// What every Worktree of the Repository shares, such as the exclusion lines of the git exclude file, and what
    /// belongs to another Worktree are left as they are, and printed with why. `--repository` ejects every Worktree
    /// and what they share. Docker volumes and Logical resources are kept. A Managed block you edited is left as it
    /// is, and a prompt describing what to undo in it is printed.
    #[command(
        after_help = "Exit codes: 0 when the Worktree is ejected, also when blocks were left because you edited them, \
                      125 when Procly itself fails, such as for a container that cannot be stopped or the agent \
                      CLI of `--agent` failing, in which case what eject removed stays removed. See docs/eject.md and \
                      docs/exit-codes.md."
    )]
    Eject {
        /// Eject every Worktree of the Repository instead of this one: stop the Services, Jobs and containers of all
        /// of them, whoever uses them, and remove what Procly wrote into each, the exclusion lines of the git exclude
        /// file included. The Services and Jobs of the other Worktrees it will stop are listed before it stops them.
        #[arg(long)]
        repository: bool,
        /// Hand the prompt to your own coding agent in its non-interactive mode, from the current directory, instead
        /// of printing it. Without this flag no agent is ever run. With `--json`, the standard output of the agent
        /// goes to stderr.
        #[arg(long, value_enum)]
        agent: Option<AgentCli>,
        #[command(flatten)]
        json: JsonFlag,
    },
    /// List the Orphans of every Repository, what removed Worktrees left behind: the Leases, the Logical resources,
    /// the output directories, the setup directories, the Isolated containers and their volumes of each Worktree git
    /// no longer lists. `--repository` limits it to the Repository of this Worktree. Nothing is deleted without
    /// `--apply`.
    #[command(
        after_help = "A Worktree git still lists, even one marked prunable, never counts as removed, and nothing a Pinned \
                      branch holds is an Orphan. Exit codes: 0 when every Orphan is listed, or deleted with \
                      `--apply`, 6 when `--apply` could not delete some of them, each failure on stderr, 125 when \
                      Procly itself fails. See docs/gc.md and docs/exit-codes.md."
    )]
    Gc {
        /// Delete the Orphans, dropping each Logical resource through its Driver in its running container and freeing
        /// its index, reporting each deletion and each failure and going on after a failure. The Daemon logs every
        /// deletion and who asked.
        #[arg(long)]
        apply: bool,
        /// List, and delete with `--apply`, only the Orphans of the Repository holding the current directory, from its
        /// Main worktree or any other. Outside a git Repository it fails with 125 and deletes nothing.
        #[arg(long)]
        repository: bool,
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Check that Procly can work here: `docker compose` v2, the Daemon and its version, the Session unit, the state
    /// documents, the `procly.toml` of the current Worktree and the Drivers it names, the Guard, Portless, the
    /// Worktrunk hooks, the ports Leases hold, the Orphans and the Portless aliases. Each problem comes with the
    /// command that fixes or diagnoses it, and nothing is changed or run.
    #[command(
        after_help = "Run the commands it names yourself, or hand them to your coding agent with `--agent`. Exit codes: \
                      0 when every check passed, was skipped because it does not apply here, or is only a warning, 7 \
                      when some check found a problem, also when `--agent` was handed them, 125 when Procly itself \
                      fails, such as for the agent CLI of `--agent` failing. See docs/doctor.md and docs/exit-codes.md."
    )]
    Doctor {
        /// Hand a prompt listing the problems and the command that fixes or diagnoses each to your own coding agent
        /// in its non-interactive mode, from the current directory. Without this flag no command is ever run, and when
        /// every check passed no agent is started. The standard output of the agent goes to stderr. With `--json`,
        /// the prompt is in the document unless it was handed to the agent.
        #[arg(long, value_enum)]
        agent: Option<AgentCli>,
        /// The caller has not the environment of a shell, as the desktop app: a check that depends on that environment
        /// can pass, and is skipped instead of failing.
        #[arg(long, hide = true)]
        no_shell_env: bool,
        #[command(flatten)]
        json: JsonFlag,
    },
    /// The agent hook that blocks the dev-server and compose commands Procly runs instead, and answers with the
    /// Procly command to run. It reads the call of the agent on its standard input and always exits 0.
    #[command(
        after_help = "Registered by `procly agent install` as a PreToolUse hook of Claude Code or Codex, or a \
                      beforeShellExecution hook of Cursor. A command it does not know is let through without asking \
                      the Daemon, and so is every command while the Repository is off or when the Daemon cannot \
                      answer. See docs/agents.md."
    )]
    Guard {
        /// The agent that runs the hook, which sets the input it reads and the answer it prints.
        #[arg(long, value_enum, default_value_t = AgentArg::Claude)]
        agent: AgentArg,
    },
    /// Propose a `procly.toml` for this Worktree from the `dev` scripts of its `package.json` files and its compose
    /// file, print it on stdout and write it to the root of the Worktree. A `procly.toml` that exists is never
    /// overwritten. A script that writes no port gets the `PORT` of its package's `.env.example`.
    #[command(
        after_help = "Exit codes: 0 when the proposal is printed, also when a procly.toml existed and was left as it \
                      is, 125 when Procly itself fails, such as for a Worktree with no dev script and no compose \
                      file, a package.json or compose file that cannot be read, or a directory that is not in a \
                      git Repository. See docs/init.md and docs/exit-codes.md."
    )]
    Init {
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Serve the verbs of the Daemon as MCP tools over stdio, for agents that prefer MCP to a shell. Each tool takes
    /// the arguments of its command plus an optional working directory and returns the `--json` document of that
    /// command. Procly writes no agent configuration, see docs/mcp.md.
    #[command(
        after_help = "Register it with your agent, for example `claude mcp add procly -- procly mcp`. The tools are \
                      run, wait, logs, up, down, env, status, worktree_init, worktree_release, gc and doctor. A command \
                      that fails is a tool error carrying its exit code and its stderr. See docs/mcp.md."
    )]
    Mcp,
    /// Run the Daemon in the foreground, or stop it with `daemon stop`. Every other command starts it on demand.
    #[command(
        args_conflicts_with_subcommands = true,
        after_help = "Exit codes: 0 for `daemon stop`, also when no Daemon runs, 125 when the Daemon is still there \
                      after 10 s or Procly itself fails. See docs/daemon.md."
    )]
    Daemon {
        #[command(subcommand)]
        command: Option<DaemonCommand>,
    },
    /// Append the standard input to the output file of a Service, keeping it bounded. The Daemon starts it.
    #[command(hide = true)]
    OutputFile { path: PathBuf },
}

/// A coding agent the Guard is installed for, or answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum AgentArg {
    /// Claude Code, through `.claude/settings.json`, or `.claude/settings.local.json` with `--local`.
    Claude,
    /// Codex, through `.codex/hooks.json`.
    Codex,
    /// Cursor, through `.cursor/hooks.json`.
    Cursor,
}

impl From<AgentArg> for protocol::Agent {
    fn from(agent: AgentArg) -> Self {
        match agent {
            AgentArg::Claude => Self::Claude,
            AgentArg::Codex => Self::Codex,
            AgentArg::Cursor => Self::Cursor,
        }
    }
}

/// A coding agent CLI that `eject --agent` and `doctor --agent` can hand a prompt to, with the arguments that make it
/// answer the prompt once and exit.
#[derive(Debug, Clone, Copy, ValueEnum)]
enum AgentCli {
    /// `claude -p <prompt>`
    Claude,
    /// `codex exec <prompt>`
    Codex,
    /// `gemini -p <prompt>`
    Gemini,
    /// `opencode run <prompt>`
    Opencode,
}

impl AgentCli {
    fn program(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Opencode => "opencode",
        }
    }

    /// The arguments before the prompt.
    fn non_interactive(self) -> &'static [&'static str] {
        match self {
            Self::Claude | Self::Gemini => &["-p"],
            Self::Codex => &["exec"],
            Self::Opencode => &["run"],
        }
    }
}

#[derive(Debug, Subcommand)]
enum AgentCommand {
    /// Write the Rules block into `AGENTS.md` (or `CLAUDE.md` when that is the only instruction file) and the Guard
    /// into `.claude/settings.json`, both inside the current Worktree. Run it again to update them, a block you
    /// edited is left as it is.
    #[command(
        after_help = "Exit codes: 0 when the blocks are written, also when they already were or were left as they are \
                      because you edited them, 125 when Procly itself fails, such as for a settings file that is not \
                      JSON or an instruction file outside the Worktree. See docs/agents.md and docs/exit-codes.md."
    )]
    Install {
        /// The instruction file for the Rules block, inside the Worktree. Defaults to `AGENTS.md`, then `CLAUDE.md`,
        /// and to none with `--local`.
        #[arg(long)]
        file: Option<PathBuf>,
        /// Write nothing git tracks: the Guard goes into `.claude/settings.local.json`, no instruction file is written
        /// unless `--file` names one, since agents get the Rules from `procly mcp`, and the files written are excluded
        /// from git in the shared exclude file.
        #[arg(long)]
        local: bool,
        /// An agent to install the Guard for, `claude`, `codex` or `cursor`, repeated for several. Claude Code alone
        /// without it.
        #[arg(long = "agent", value_enum)]
        agents: Vec<AgentArg>,
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Bring the Rules blocks and the Guards already in the current Worktree up to date, after an upgrade of Procly or
    /// a change of the declared Services. Nothing is added and nothing you removed is put back, and a block you edited
    /// is left as it is. Upgrading Procly itself goes through your package manager.
    #[command(
        after_help = "Exit codes: 0 when everything is up to date, also when nothing was installed or a block was left \
                      as it is because you edited it, 125 when Procly itself fails, such as for a configuration that \
                      cannot be read. See docs/agents.md and docs/exit-codes.md."
    )]
    Update {
        #[command(flatten)]
        json: JsonFlag,
    },
}

#[derive(Debug, Subcommand)]
enum WorktreeCommand {
    /// Make a fresh Worktree ready: copy the untracked files listed in `[worktree] copy` from the Main worktree
    /// when the Worktree lacks them, then run the `[worktree] setup` commands that have not succeeded yet.
    #[command(
        after_help = "Exit codes: 0 when the Worktree is ready, also when there was nothing to do, the exit code of \
                      the first setup command that failed (128 + N when killed by signal N, 124 past its time limit), \
                      which runs again on the next init, 125 when Procly itself fails. See docs/exit-codes.md."
    )]
    Init {
        #[command(flatten)]
        json: JsonFlag,
        /// The Worktree to prepare, or any directory in it. Defaults to the current directory.
        path: Option<PathBuf>,
    },
    /// Run the Worktree release, before the Worktree is removed: stop its Services and Jobs with their whole process
    /// trees, let go of its Compose services as `down` does, and release its Leases so that another Worktree can be
    /// granted their ports at once. The Leases of a Pinned branch are kept, and so is every Logical resource, which
    /// `procly gc` lists once the Worktree is removed. No data of the Worktree is deleted, only the output directory of
    /// its Services once nothing of it runs any more, which holds their logs. It then applies the Retention policy of
    /// the Isolated containers of the Worktrees already removed, which deletes a container and its volumes once its
    /// policy says so. The Daemon logs who asked. With `--dry-run`, print what the release would stop, let go of,
    /// release, apply and delete, and change nothing.
    #[command(
        after_help = "Run it from the pre-remove hook of a worktree manager. Running it again, or in a Worktree Procly \
                      never saw, prints `nothing to release`. `--dry-run` prints the same report with `would stop`, \
                      `would release`, `would apply` and `would delete`, and stops, releases and deletes nothing. \
                      Exit codes: 0 when the Worktree is released, also when \
                      there was nothing to release, 125 when Procly itself fails, such as for a directory that is not \
                      in a git Repository. See docs/worktree-release.md and docs/exit-codes.md."
    )]
    Release {
        #[command(flatten)]
        json: JsonFlag,
        /// Print what the release would do instead of doing it: nothing is stopped, released or written.
        #[arg(long)]
        dry_run: bool,
        /// The Worktree to release, or any directory in it. Defaults to the current directory.
        path: Option<PathBuf>,
    },
    /// Write a Managed block into the Worktrunk config of the current Worktree, `.config/wt.toml`, so that Worktrunk
    /// runs `procly worktree init` when it creates a Worktree and `procly worktree release` before it removes one.
    /// Run it again to find it in place. A block you edited is left as it is, and `procly eject` takes it out.
    #[command(
        after_help = "Exit codes: 0 when the block is written, also when it already was or was left as it is because \
                      you edited it, 5 when `pre-start` or `pre-remove` is already set outside the block, in which \
                      case nothing is written and the lines of both hooks are printed on stdout, 125 when Procly itself fails, such as for a `.config/wt.toml` that is not TOML or a directory \
                      that is not in a git Repository. Worktrunk asks you to approve project hooks the first time \
                      it runs them. See docs/worktree-init.md and docs/exit-codes.md."
    )]
    Hooks {
        #[command(flatten)]
        json: JsonFlag,
    },
}

#[derive(Debug, Subcommand)]
enum DaemonCommand {
    /// Stop the running Daemon with `SIGTERM`, which stops its Services and its Jobs, and wait until it has gone. It
    /// never speaks the protocol, so it stops a Daemon of any version of Procly, and it never sends `SIGKILL`.
    Stop {
        #[command(flatten)]
        json: JsonFlag,
    },
}

#[derive(Debug, Subcommand)]
enum UnitCommand {
    /// Write the Session unit and have the session manager start the Daemon now and with every session, restarting
    /// it if it crashes. Run it again after moving the procly executable or the state directory.
    Install {
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Print where the Session unit is, whether it is installed, whether it starts the Daemon with the session and
    /// whether that Daemon runs now.
    Inspect {
        #[command(flatten)]
        json: JsonFlag,
    },
    /// Stop the Daemon the Session unit started, with its Services, and remove the unit. The next command starts a
    /// Daemon on demand again.
    Remove {
        #[command(flatten)]
        json: JsonFlag,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // A command of `procly mcp` stops with it. The Daemon outlives everything, and a server watches no server.
    if !matches!(cli.command, Command::Daemon { command: None } | Command::Mcp) {
        #[expect(
            unsafe_code,
            reason = "`watch` edits the environment, which is only sound before any thread starts"
        )]
        // SAFETY: nothing above started a thread. `Cli::parse` reads the arguments and the environment on the one
        // thread of the process, and only the Daemon and the server build a Tokio runtime, both excluded here.
        unsafe {
            lifeline::watch();
        }
    }
    match execute(cli.command) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("procly: {error:#}");
            ExitCode::from(EXIT_PROCLY_FAILURE)
        }
    }
}

fn execute(command: Command) -> anyhow::Result<ExitCode> {
    // A hook that fails must not stop the agent, so the Guard answers for itself.
    if let Command::Guard { agent } = command {
        return Ok(guard_hook(agent.into()));
    }
    // The writer of an output file outlives the Daemon, it needs nothing from the state directory.
    if let Command::OutputFile { path } = &command {
        daemon::write_output(path)?;
        return Ok(ExitCode::SUCCESS);
    }
    // Init reads the Worktree only, so it never starts the Daemon and needs nothing from the state directory.
    if let Command::Init { json } = &command {
        return init(json.json);
    }
    // Every tool of the MCP server runs a command of its own, which resolves the state directory and starts the Daemon.
    if let Command::Mcp = command {
        mcp::serve()?;
        return Ok(ExitCode::SUCCESS);
    }
    let state = StateDir::resolve()?;
    match command {
        Command::Run { timeout, json, command } => {
            let cwd = std::env::current_dir().context("cannot read the current directory")?;
            let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
            let request = Request::Run {
                command,
                cwd,
                env: caller_env(),
                timeout_ms,
            };
            match client::send(&state, &request)? {
                // The identifier alone on stdout, so that `procly wait "$(procly run …)"` works.
                Response::Run { job, outcome } if json.json => json::print(&json::Run { job: &job, outcome })?,
                Response::Run { job, outcome } => {
                    println!("{job}");
                    eprintln!("{}", outcome.as_str());
                }
                other => return unexpected(other),
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Up {
            gitignore,
            json,
            service,
        } => up(&state, service, gitignore, json.json),
        Command::Env { json, service } => env(&state, &service, json.json),
        Command::Down { json, service } => down(&state, service, json.json),
        Command::Restart { json, service } => restart(&state, service, json.json),
        Command::Wait { json, job } => wait(&state, &job, json.json),
        Command::Logs(args) => logs(&state, &args),
        Command::Status {
            all,
            dismiss_ended,
            json,
        } => status_report(&state, all, dismiss_ended, json),
        Command::Worktree {
            command: WorktreeCommand::Init { json, path },
        } => worktree_init(&state, path, json.json),
        Command::Worktree {
            command: WorktreeCommand::Release { json, dry_run, path },
        } => worktree_release(&state, path, dry_run, json.json),
        Command::Worktree {
            command: WorktreeCommand::Hooks { json },
        } => worktree_hooks(&state, json.json),
        Command::Unit { command } => unit(&state, &command),
        Command::Agent {
            command:
                AgentCommand::Install {
                    file,
                    local,
                    agents,
                    json,
                },
        } => agent_install(&state, file, local, &agents, json.json),
        Command::Agent {
            command: AgentCommand::Update { json },
        } => agent_update(&state, json.json),
        Command::Off { json } => switch(&state, true, json.json),
        Command::On { json } => switch(&state, false, json.json),
        Command::Eject {
            repository,
            agent,
            json,
        } => eject(&state, repository, agent, json.json),
        Command::Gc {
            apply,
            repository,
            json,
        } => gc(&state, apply, repository, json.json),
        Command::Doctor {
            agent,
            no_shell_env,
            json,
        } => doctor(&state, agent, !no_shell_env, json.json),
        Command::Init { .. } => unreachable!("init is answered before the state directory is resolved"),
        Command::Guard { .. } => unreachable!("the Guard is answered before the state directory is resolved"),
        Command::Mcp => unreachable!("the MCP server is served before the state directory is resolved"),
        Command::OutputFile { .. } => unreachable!("the output file is written before the state directory is resolved"),
        Command::Daemon { command } => daemon(&state, command.as_ref()),
    }
}

/// Runs the Daemon in the foreground, or `daemon stop`, which signals the Daemon instead of asking it.
fn daemon(state: &StateDir, command: Option<&DaemonCommand>) -> anyhow::Result<ExitCode> {
    let Some(DaemonCommand::Stop { json }) = command else {
        daemon::run(state)?;
        return Ok(ExitCode::SUCCESS);
    };
    let json = json.json;
    let outcome = daemon_stop::run(state)?;
    if json {
        json::print(&outcome)?;
    } else {
        match outcome {
            daemon_stop::DaemonStop::NotRunning { .. } => eprintln!("procly: no Daemon running"),
            daemon_stop::DaemonStop::Stopped { pid, .. } => eprintln!("procly: Daemon (pid {pid}) stopped"),
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Prints the recent output of the Job or the Service `job_or_service`, or with `follow` its output as it arrives.
fn logs(state: &StateDir, args: &LogsArgs) -> anyhow::Result<ExitCode> {
    let (job_or_service, json) = (args.job_or_service.as_str(), args.json.json);
    let mut sequences = Sequences::new(args.color, json, std::io::stdout().is_terminal());
    if args.follow {
        return follow::run(state, job_or_service, json, sequences);
    }
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let request = Request::Logs {
        name: job_or_service.to_owned(),
        cwd,
        env: caller_env(),
        follow: false,
    };
    match client::send(state, &request)? {
        Response::Logs { output, group } => {
            let output = sequences.filter(&output);
            if json {
                json::print(&json::Logs {
                    name: job_or_service,
                    output: &output,
                    group: group.as_deref(),
                })?;
            } else {
                if let Some(group) = group {
                    eprintln!("{}", covered_note(job_or_service, &group));
                }
                print(&output)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        other => unexpected(other),
    }
}

/// The line of stderr that tells a reader of `logs` why the output of other processes of the Group shows up for
/// `service`.
fn covered_note(service: &str, group: &str) -> String {
    format!(
        "procly: {service} is covered by the Group {group}, this is the output of {group}, every process it started \
         included"
    )
}

/// The environment of this command, handed to the Job or Service it starts. Variables that are not UTF-8 are left out.
fn caller_env() -> Vec<(String, String)> {
    std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

/// The last `lines` lines of `output`.
fn tail(output: &str, lines: usize) -> &str {
    let start = output
        .trim_end_matches('\n')
        .rmatch_indices('\n')
        .nth(lines.saturating_sub(1))
        .map_or(0, |(newline, _)| newline + 1);
    &output[start..]
}

/// Runs `up`, printing where to reach the healthy Service, or why it is not.
fn up(state: &StateDir, service: Option<String>, gitignore: bool, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let request = Request::Up {
        service,
        cwd,
        env: caller_env(),
        gitignore,
    };
    answer_up(state, &request, json)
}

/// Runs `status`, printing the report as text or as one JSON document, once the list of what a Daemon stop ended
/// in the current Worktree is forgotten with `dismiss_ended`.
fn status_report(state: &StateDir, all: bool, dismiss_ended: bool, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let request = if dismiss_ended {
        Request::DismissEnded { cwd }
    } else {
        Request::Status { cwd, all }
    };
    match client::send(state, &request)? {
        Response::Status(report) => {
            print(&if json {
                status::json(&report)
            } else {
                status::text(&report)
            })?;
            Ok(ExitCode::SUCCESS)
        }
        other => unexpected(other),
    }
}

/// Runs `restart`, printing what `up` of the Service prints.
fn restart(state: &StateDir, service: String, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    answer_up(state, &Request::Restart { service, cwd }, json)
}

/// Sends `request`, an `up` or a Restart, and prints where to reach the healthy Service, or why it is not.
fn answer_up(state: &StateDir, request: &Request, json: bool) -> anyhow::Result<ExitCode> {
    match client::send(state, request)? {
        Response::Up {
            service,
            outcome,
            via,
            port,
            url,
            ports,
            needs,
            urls,
            warnings,
            covers,
        } => {
            let requested = UpService {
                service,
                outcome,
                via,
                port,
                url,
                ports,
                urls,
                warnings,
                covers,
            };
            let restart = matches!(request, Request::Restart { .. });
            up_reached(&requested, &needs, restart, json)
        }
        Response::UpAll { services } => up_all(&services, json),
        Response::Unhealthy {
            service,
            end,
            output,
            needed_by,
            warnings,
            ..
        } => up_unhealthy(service, end, &output, needed_by, &warnings, json),
        Response::Conflict {
            service,
            conflicts,
            needed_by,
        } => {
            if json {
                json::print(&json::Up::Conflict {
                    service: &service,
                    needed_by: needed_by.as_deref(),
                    conflicts: &conflicts,
                })?;
            }
            Ok(conflicted(service, &conflicts, needed_by))
        }
        // The message is on stderr whatever the kind, such as a Group refused over the Services it covers that run on
        // their own, whose message names the commands that free them, and there is no document, as for a failure.
        Response::Error { message, kind } => {
            eprintln!("procly: {message}");
            Ok(ExitCode::from(error_exit(kind)))
        }
        other => unexpected(other),
    }
}

/// The exit code of an error answer to `up` or a Restart, by its kind: 5 for a Conflict the caller resolves, 125 for a
/// failure of Procly, which an error without a kind is, and one of a kind this procly does not know.
fn error_exit(kind: Option<ErrorKind>) -> u8 {
    match kind {
        Some(ErrorKind::Conflict) => EXIT_CONFLICT,
        Some(ErrorKind::Unknown) | None => EXIT_PROCLY_FAILURE,
    }
}

/// Prints the Service `up` was asked for, healthy, after the `needs` it brought up first. The text of a `restart` says
/// that the Service asked for was `restarted`, its document keeps the outcome of `up`. Each Service a Group covers
/// follows the line or the row of its Group.
fn up_reached(requested: &UpService, needs: &[UpService], restart: bool, json: bool) -> anyhow::Result<ExitCode> {
    // With `--json` the document carries the warnings, an agent that calls the MCP tool never reads stderr.
    if json {
        let services = needs
            .iter()
            .flat_map(with_covers)
            .map(|need| json::Reached::new(need, Some(&requested.service)))
            .chain(with_covers(requested).map(|up| json::Reached::new(up, None)))
            .collect();
        json::print(&json::Up::Healthy { services })?;
        return Ok(ExitCode::SUCCESS);
    }
    warn(needs.iter().chain([requested]));
    // Stdout is the requested Service alone, with the Services it covers, what it needed is told on stderr.
    for need in needs.iter().flat_map(with_covers) {
        eprintln!("{} (needed by {})", reached_line(need), requested.service);
    }
    for up in with_covers(requested) {
        if restart {
            println!("{}", restarted_line(up));
        } else {
            println!("{}", reached_line(up));
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Prints every Service `up` brought up or found running, since every Service was asked for, in the order they came up.
fn up_all(services: &[UpService], json: bool) -> anyhow::Result<ExitCode> {
    if json {
        let services = services
            .iter()
            .flat_map(with_covers)
            .map(|up| json::Reached::new(up, None))
            .collect();
        json::print(&json::Up::Healthy { services })?;
        return Ok(ExitCode::SUCCESS);
    }
    warn(services);
    for up in services.iter().flat_map(with_covers) {
        println!("{}", reached_line(up));
    }
    Ok(ExitCode::SUCCESS)
}

/// The Service `up` reached, followed by each Service it covers when it is a Group.
fn with_covers(up: &UpService) -> impl Iterator<Item = &UpService> {
    std::iter::once(up).chain(&up.covers)
}

/// Prints why a Service is not healthy, on stderr and, with `json`, in a document on stdout.
fn up_unhealthy(
    service: String,
    end: ServiceEnd,
    output: &str,
    needed_by: Option<String>,
    warnings: &[String],
    json: bool,
) -> anyhow::Result<ExitCode> {
    let (why, code) = unhealthy(&service, &end);
    if json {
        json::print(&json::Up::Unhealthy {
            service: &service,
            needed_by: needed_by.as_deref(),
            end,
            output: tail(output, OUTPUT_TAIL_LINES),
            warnings,
        })?;
    }
    let service = match needed_by {
        Some(needed_by) => format!("{service}, needed by {needed_by},"),
        None => service,
    };
    if output.is_empty() {
        eprintln!("procly: service {service} {why}, it printed nothing");
    } else {
        eprintln!("procly: service {service} {why}, its recent output:");
        eprint!("{}", tail(output, OUTPUT_TAIL_LINES));
    }
    // With `--json` the document carries the warnings, and stderr keeps to why the Service is not healthy.
    if !json {
        // After the output, so that what holds the port is the last thing read.
        warn_all(warnings);
    }
    Ok(ExitCode::from(code))
}

/// Why the Service `service` is not healthy, after its name, and the exit code of `up` for it.
fn unhealthy(service: &str, end: &ServiceEnd) -> (String, u8) {
    match *end {
        ServiceEnd::Exited { code } => (
            format!("exited with code {code} before it became healthy"),
            EXIT_SERVICE_ENDED,
        ),
        ServiceEnd::Signaled { signal } => (
            format!("was killed by signal {signal} before it became healthy"),
            EXIT_SERVICE_ENDED,
        ),
        ServiceEnd::Stopped => (
            "was stopped by procly down before it became healthy".to_owned(),
            EXIT_SERVICE_ENDED,
        ),
        ServiceEnd::Idle { timeout_ms } => (
            format!(
                "was stopped after {} idle",
                duration::format(Duration::from_millis(timeout_ms))
            ),
            EXIT_SERVICE_ENDED,
        ),
        ServiceEnd::Failed { restarts } => (
            format!("kept crashing, it was restarted {restarts} times and is not restarted again"),
            EXIT_SERVICE_ENDED,
        ),
        ServiceEnd::PortMismatch {
            leased,
            actual,
            ref services,
            ref unattributed,
        } => (
            match status::by_service(service, services, unattributed) {
                Some(by_service) => format!(
                    "listens on ports other than the Leases of the Services it covers (Port mismatch): {by_service}, \
                     its process tree was stopped"
                ),
                None => format!(
                    "listens on port {actual} instead of its Lease, port {leased} (Port mismatch), its process \
                     tree was stopped"
                ),
            },
            EXIT_PORT_MISMATCH,
        ),
        // Ends a Daemon finds when it restarts, which `up` never waits on, since it starts the Service again.
        ServiceEnd::Lost | ServiceEnd::Orphaned { .. } | ServiceEnd::NotListening { .. } => (
            "ended when the Daemon restarted, before it became healthy".to_owned(),
            EXIT_SERVICE_ENDED,
        ),
        ServiceEnd::HealthTimeout {
            timeout_ms,
            starting_ms,
        } => (
            format!(
                "did not become healthy within {}",
                status::health_timeout(timeout_ms, starting_ms)
            ),
            EXIT_TIMEOUT,
        ),
    }
}

/// Prints the conflicts that keep a Service from starting, one per line.
fn conflicted(service: String, conflicts: &[Conflict], needed_by: Option<String>) -> ExitCode {
    let service = match needed_by {
        Some(needed_by) => format!("{service}, needed by {needed_by},"),
        None => service,
    };
    eprintln!("procly: service {service} needs what runs outside Procly, which Procly never stops:");
    for conflict in conflicts {
        eprintln!("  {}", conflict_line(conflict));
    }
    ExitCode::from(EXIT_CONFLICT)
}

/// What holds what a Service needs, and how to stop it.
fn conflict_line(conflict: &Conflict) -> String {
    let occupant = match &conflict.occupant {
        Occupant::Container { name, .. } => format!("container {name}"),
        Occupant::Process { pid, command } => format!("process {pid} {command}"),
        Occupant::Unknown { container: true, .. } => "a container Docker did not name in time".to_owned(),
        Occupant::Unknown { .. } => "something Procly cannot name".to_owned(),
    };
    let what = match &conflict.held {
        // Docker did not tell where the container it did not name comes from.
        Held::Port { port } if matches!(conflict.occupant, Occupant::Unknown { container: true, .. }) => {
            format!("port {port} of its Lease is held by {occupant}")
        }
        Held::Port { port } => format!("port {port} of its Lease is held by {occupant} started outside Procly"),
        Held::ContainerName { name } => {
            format!("container name {name} is held by a container compose did not create for this service")
        }
        Held::Service { ports, leased } => {
            let service = match &conflict.occupant {
                Occupant::Container {
                    service: Some(service), ..
                } => format!("compose service {service}"),
                _ => "its compose service".to_owned(),
            };
            format!(
                "{service} already runs outside Procly in {occupant}, publishing {} instead of its {}",
                status::ports_text(ports),
                match leased.as_slice() {
                    [port] => format!("Lease, port {port}"),
                    leased => format!("Leases, {}", status::ports_text(leased)),
                }
            )
        }
    };
    match (&conflict.stop, &conflict.held, &conflict.occupant) {
        (Some(stop), Held::ContainerName { .. }, _) => format!("{what}, stop and remove it with `{stop}`"),
        (Some(stop), ..) => format!("{what}, stop it with `{stop}`"),
        (None, _, Occupant::Unknown { find, .. }) => format!("{what}, find it with `{find}`"),
        (None, ..) => what,
    }
}

/// Runs `env`, printing one `export` line per variable.
fn env(state: &StateDir, service: &str, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    match client::send(
        state,
        &Request::Env {
            service: service.to_owned(),
            cwd,
        },
    )? {
        Response::Env { variables, warnings } => {
            if json {
                json::print(&json::Env {
                    service,
                    variables: json::Variables(&variables),
                    warnings: &warnings,
                })?;
            } else {
                warn_all(&warnings);
                print(&envfile::exports(&variables))?;
            }
            Ok(ExitCode::SUCCESS)
        }
        other => unexpected(other),
    }
}

/// Tells on stderr what went wrong for the Services `up` reached without failing it.
fn warn<'a>(services: impl IntoIterator<Item = &'a UpService>) {
    warn_all(services.into_iter().flat_map(|up| &up.warnings));
}

/// Tells each warning on stderr, as `procly: warning: ...`.
fn warn_all<'a>(warnings: impl IntoIterator<Item = &'a String>) {
    for warning in warnings {
        eprintln!("procly: warning: {warning}");
    }
}

/// Where to reach a Service that is up: its name, `started` or `reused` and the Group it runs in when it is covered
/// by one, then each of its Leases, by its URL when its scheme is known and by its Port name otherwise.
fn reached_line(up: &UpService) -> String {
    line_with_outcome(up, up.outcome.as_str())
}

/// As [`reached_line`], for the Service a `restart` was asked for, which reads `restarted` once it was started over.
fn restarted_line(up: &UpService) -> String {
    match up.outcome {
        StartOutcome::Started => line_with_outcome(up, "restarted"),
        StartOutcome::Reused => reached_line(up),
    }
}

/// As [`reached_line`], with `outcome` as the word that tells how the Service turned out.
fn line_with_outcome(up: &UpService, outcome: &str) -> String {
    let service = &up.service;
    let outcome = match &up.via {
        Some(group) => format!("{outcome} (via {group})"),
        None => outcome.to_owned(),
    };
    // The Lease the health check probes first, then the others by Port name.
    let (health, others): (Vec<_>, Vec<_>) = up.ports.iter().partition(|&(_, &port)| Some(port) == up.port);
    let leases: Vec<String> = health
        .into_iter()
        .chain(others)
        .map(|(port_name, port)| match up.urls.get(port_name) {
            Some(url) => format!("{url} port {port}"),
            None => format!("{port_name} port {port}"),
        })
        .collect();
    if leases.is_empty() {
        return format!("{service} {outcome}");
    }
    format!("{service} {outcome} {}", leases.join(", "))
}

/// Runs `down`, printing one line per Service.
fn down(state: &StateDir, service: Option<String>, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let request = Request::Down {
        service: service.clone(),
        cwd,
    };
    match client::send(state, &request)? {
        Response::Down {
            stopped,
            released,
            killed,
        } if json => {
            json::print(&json::Down {
                service: service.as_deref(),
                stopped: &stopped,
                released: &released,
                killed: killed.iter().map(|killed| killed.service.as_str()).collect(),
            })?;
            Ok(ExitCode::SUCCESS)
        }
        Response::Down {
            stopped,
            released,
            killed,
        } => {
            match service {
                Some(service) if stopped.is_empty() && released.is_empty() => println!("{service} not running"),
                None if stopped.is_empty() && released.is_empty() => println!("no services running"),
                _ => {
                    for service in stopped {
                        println!("{service} stopped");
                    }
                    for released in &released {
                        println!("{}", let_go(released, false));
                    }
                }
            }
            for killed in &killed {
                eprintln!("procly: {}", killed_line(killed));
            }
            Ok(ExitCode::SUCCESS)
        }
        other => unexpected(other),
    }
}

/// Why the stop of a Service took the whole stop timeout, with the key that may end the wait for one `SIGTERM` did not
/// stop.
fn killed_line(killed: &Killed) -> String {
    let Killed {
        service,
        signal,
        timeout_ms,
    } = killed;
    let timeout = duration::format(Duration::from_millis(*timeout_ms));
    let advice = match signal {
        StopSignal::Sigterm => ", if Ctrl-C stops it, set stop_signal = \"SIGINT\" on it in procly.toml",
        StopSignal::Sigint => "",
    };
    format!("{service} did not stop on {signal} within {timeout} and was killed{advice}")
}

/// Runs `unit install`, `unit inspect` or `unit remove`, without asking the Daemon, which the unit starts.
fn unit(state: &StateDir, command: &UnitCommand) -> anyhow::Result<ExitCode> {
    let unit = unit::Unit::resolve(state)?;
    let path = unit.path.display();
    match command {
        UnitCommand::Install { json } => {
            unit.install()?;
            if json.json {
                json::print(&json::UnitInstalled {
                    path: &unit.path,
                    installed: true,
                })?;
            } else {
                println!("installed {path}");
            }
        }
        UnitCommand::Inspect { json } => {
            let inspection = unit.inspect()?;
            if json.json {
                json::print(&json::UnitInspection {
                    path: &unit.path,
                    installed: inspection.installed,
                    starts_with_session: inspection.enabled,
                    daemon_running: inspection.running,
                })?;
            } else {
                let yes_no = |yes| if yes { "yes" } else { "no" };
                println!("unit {path}");
                println!("installed {}", yes_no(inspection.installed));
                println!("starts with the session {}", yes_no(inspection.enabled));
                println!("daemon running {}", yes_no(inspection.running));
            }
        }
        UnitCommand::Remove { json } => {
            let removed = unit.remove()?;
            if json.json {
                json::print(&json::UnitRemoved {
                    path: &unit.path,
                    removed,
                })?;
            } else if removed {
                println!("removed {path}");
            } else {
                println!("not installed {path}");
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// What `down` tells about a Compose service the Worktree let go of: whether its container keeps running for others,
/// or when it stops. With `dry_run` it tells what the release would do instead.
fn let_go(released: &Released, dry_run: bool) -> String {
    let Released {
        service,
        others,
        grace_ms,
    } = released;
    let (release, stops) = if dry_run {
        ("would release", "it would stop")
    } else {
        ("released", "it stops")
    };
    match others {
        0 => format!(
            "{service} {release}, {stops} after {} unless a Worktree needs it again",
            duration::format(Duration::from_millis(*grace_ms))
        ),
        1 => format!("{service} {release}, 1 other Worktree still needs it"),
        _ => format!("{service} {release}, {others} other Worktrees still need it"),
    }
}

/// Runs `agent install`, printing what became of the Rules block and of the Guard.
fn agent_install(
    state: &StateDir,
    file: Option<PathBuf>,
    local: bool,
    agents: &[AgentArg],
    json: bool,
) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let file = file.map(|file| cwd.join(file));
    let agents = agents.iter().map(|agent| (*agent).into()).collect();
    match client::send(
        state,
        &Request::AgentInstall {
            cwd,
            file,
            local,
            agents,
        },
    )? {
        Response::AgentInstall(report) => {
            // A Guard of Claude Code already installed stays in its file, which may not be the one the flag asks for.
            if let Some(guard) = &report.guard
                && guard.file.ends_with(daemon::SETTINGS_LOCAL) != local
            {
                eprintln!(
                    "procly: the Guard stays in {}, where it was installed, run `procly eject` then `procly agent \
                     install{}` to move it",
                    printable::path_line(&guard.file),
                    if local { " --local" } else { "" }
                );
            }
            agent_install_report(&report, json)
        }
        other => unexpected(other),
    }
}

/// Prints what `agent install` did, as text or as the JSON document.
fn agent_install_report(report: &protocol::InstallReport, json: bool) -> anyhow::Result<ExitCode> {
    if json {
        json::print(report)?;
        return Ok(ExitCode::SUCCESS);
    }
    let rules: Vec<_> = report.rules.iter().chain(&report.cursor_rules).collect();
    print_steering(&rules, &report.guards, report.off);
    Ok(ExitCode::SUCCESS)
}

/// Runs `agent update`.
fn agent_update(state: &StateDir, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    match client::send(state, &Request::AgentUpdate { cwd })? {
        Response::AgentUpdate(report) if json => {
            json::print(&report)?;
            Ok(ExitCode::SUCCESS)
        }
        Response::AgentUpdate(report) => {
            if report.rules.is_empty() && report.guards.is_empty() {
                eprintln!(
                    "procly: this Worktree holds no Rules block and no Guard to update, `procly agent install` writes \
                     them"
                );
            }
            print_steering(&report.rules.iter().collect::<Vec<_>>(), &report.guards, report.off);
            Ok(ExitCode::SUCCESS)
        }
        // What a Daemon from before the request answers, which an upgrade leaves running.
        Response::Error { message, .. } if message.contains("unknown variant `agent_update`") => Err(anyhow::anyhow!(
            "the Daemon that runs is older than this procly and knows no update, stop it with `procly daemon stop`, \
             with its Services and Jobs, and run this command again"
        )),
        other => unexpected(other),
    }
}

/// Prints one line per Rules block and per Guard, and on stderr that the blocks stand aside when the Repository is
/// `off`.
fn print_steering(rules: &[&BlockReport], guards: &[protocol::GuardReport], off: bool) {
    for block in rules {
        print_block("rules", block);
    }
    for guard in guards {
        print_block(
            "guard",
            &BlockReport {
                file: guard.file.clone(),
                outcome: guard.outcome,
            },
        );
    }
    // An edited block says what the developer wrote there.
    if off && rules.iter().any(|block| block.outcome != BlockOutcome::Edited) {
        eprintln!("procly: this Repository is off, the Rules block says so, `procly on` turns it back on");
    }
}

/// Runs `off` or `on`, printing the new state and what became of the Rules blocks.
fn switch(state: &StateDir, off: bool, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    match client::send(state, &Request::Switch { cwd, off })? {
        Response::Switched(report) if json => {
            json::print(&report)?;
            Ok(ExitCode::SUCCESS)
        }
        Response::Switched(report) => {
            println!("{}", if report.off { "off" } else { "on" });
            for block in &report.rules {
                print_block("rules", block);
            }
            Ok(ExitCode::SUCCESS)
        }
        other => unexpected(other),
    }
}

/// Runs `init`, printing the proposal on stdout and on stderr whether it was written.
fn init(json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let report = init::propose(&cwd)?;
    // The notes are not in the document, so `--json` keeps them on stderr too.
    for note in &report.notes {
        eprintln!("procly: {note}");
    }
    if json {
        json::print(&report)?;
        return Ok(ExitCode::SUCCESS);
    }
    print(&report.toml)?;
    eprintln!("{}", proposal_file_line(&report.file, report.written));
    Ok(ExitCode::SUCCESS)
}

/// The line of stderr that says whether `init` wrote the proposal to `file`, on one line whatever the directory of the
/// Worktree is called.
fn proposal_file_line(file: &Path, written: bool) -> String {
    let file = printable::path_line(file);
    if written {
        format!("procly: wrote {file}")
    } else {
        format!("procly: {file} exists already, left as it is, the proposal above is not written")
    }
}

/// Runs `wait`, printing the output of the Job once it ends and exiting with its exit code.
fn wait(state: &StateDir, job: &str, json: bool) -> anyhow::Result<ExitCode> {
    match client::send(state, &Request::Wait { job: job.to_owned() })? {
        Response::Ended { output, end } => {
            if json {
                json::print(&json::Wait {
                    job,
                    exit_code: job_exit_code(end),
                    end,
                    output: &output,
                })?;
            } else {
                print(&output)?;
            }
            Ok(exit_code(job, end))
        }
        other => unexpected(other),
    }
}

/// Runs `gc`, printing each Orphan, or with `apply` each deletion on stdout and each failure on stderr. With
/// `repository`, only those of the Repository holding the current directory.
fn gc(state: &StateDir, apply: bool, repository: bool, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let request = Request::Gc {
        cwd,
        apply,
        repository,
        only: None,
    };
    let report = match client::send(state, &request)? {
        Response::Gc(report) => report,
        other => return unexpected(other),
    };
    let code = if report.applied && report.failed() {
        ExitCode::from(EXIT_GC_FAILED)
    } else {
        ExitCode::SUCCESS
    };
    if json {
        json::print(&report)?;
        return Ok(code);
    }
    for skipped in &report.skipped {
        eprintln!(
            "procly: cannot list the Worktrees of {}, nothing of it is an Orphan: {}",
            skipped.repository.display(),
            skipped.error
        );
    }
    warn_all(&report.warnings);
    if report.orphans.is_empty() {
        println!(
            "{}",
            if repository {
                "no Orphans in this Repository"
            } else {
                "no Orphans"
            }
        );
        return Ok(code);
    }
    if !report.applied {
        for orphan in &report.orphans {
            println!("{}", orphan.describe());
        }
        let (of, command) = if repository {
            (" of this Repository", "procly gc --repository --apply")
        } else {
            ("", "procly gc --apply")
        };
        eprintln!(
            "procly: {}{of}, `{command}` deletes {}",
            orphans_count(report.orphans.len()),
            if report.orphans.len() == 1 { "it" } else { "them" }
        );
        return Ok(code);
    }
    for orphan in &report.orphans {
        match &orphan.error {
            None => println!("deleted {}", orphan.describe()),
            Some(error) => eprintln!("procly: cannot delete {}: {error}", orphan.describe()),
        }
    }
    let failed = report.orphans.iter().filter(|orphan| orphan.error.is_some()).count();
    if failed > 0 {
        eprintln!(
            "procly: {failed} of {} could not be deleted",
            orphans_count(report.orphans.len())
        );
    }
    Ok(code)
}

/// Runs `doctor`, printing each check with the command that fixes its problem, and exiting with 7 when some check
/// found one. `--agent` hands the problems and their commands to the coding agent, which is the only way a command
/// is ever run. `shell_env` is whether this command has the environment of a shell.
fn doctor(state: &StateDir, agent: Option<AgentCli>, shell_env: bool, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let report = doctor::run(state, &cwd, shell_env);
    let prompt = doctor::prompt(&report);
    let handed_to = agent.filter(|_| prompt.is_some());
    // The document comes before the agent runs, so that it exists even when the agent fails.
    if json {
        json::print(&json::Doctor::new(
            &report,
            prompt.as_deref().filter(|_| handed_to.is_none()),
            handed_to.map(AgentCli::program),
        ))?;
    } else {
        print(&doctor::text(&report))?;
    }
    let Some(prompt) = &prompt else {
        if let (Some(agent), false) = (agent, json) {
            eprintln!(
                "procly: no check failed, so there is nothing to hand to {}",
                agent.program()
            );
        }
        return Ok(ExitCode::SUCCESS);
    };
    let failed = report
        .checks
        .iter()
        .filter(|check| check.status == CheckStatus::Failed)
        .count();
    let checks = if failed == 1 { "check" } else { "checks" };
    if let Some(agent) = agent {
        if !json {
            eprintln!("procly: {failed} {checks} failed, handing them to {}", agent.program());
        }
        // Stdout holds the checks or the document alone.
        let status = hand_to_agent(agent, prompt, true)?;
        if !status.success() {
            anyhow::bail!(
                "{} exited with {status}, the problems above are left as they are",
                agent.program()
            );
        }
    } else if !json {
        eprintln!("procly: {failed} {checks} failed, the commands above fix or diagnose them and doctor ran none");
    }
    Ok(ExitCode::from(EXIT_DOCTOR_FAILED))
}

/// Runs the coding agent in its non-interactive mode on `prompt`, from the current directory, and waits for it.
/// Its standard output goes to stderr when `stdout_to_stderr`, for a command whose standard output holds a document.
fn hand_to_agent(agent: AgentCli, prompt: &str, stdout_to_stderr: bool) -> anyhow::Result<std::process::ExitStatus> {
    let mut command = std::process::Command::new(agent.program());
    command.args(agent.non_interactive()).arg(prompt);
    if stdout_to_stderr {
        command.stdout(std::io::stderr());
    }
    command
        .status()
        .with_context(|| format!("cannot run {}, is it installed and on the PATH?", agent.program()))
}

/// `1 Orphan` or `3 Orphans`.
fn orphans_count(count: usize) -> String {
    match count {
        1 => "1 Orphan".to_owned(),
        _ => format!("{count} Orphans"),
    }
}

/// Runs `eject`, printing what was stopped, removed, left and spared, then the prompt for what was left, which `--agent`
/// hands to the coding agent instead.
fn eject(state: &StateDir, repository: bool, agent: Option<AgentCli>, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    if repository && !json {
        // What it is about to stop for the other Worktrees comes first. The document of `--json` lists it afterwards.
        match client::send(state, &Request::EjectPreview { cwd: cwd.clone() })? {
            Response::Eject(preview) => print(&eject_preview(&preview))?,
            other => return unexpected(other),
        }
    }
    let report = match client::send(state, &Request::Eject { cwd, repository })? {
        Response::Eject(report) => report,
        other => return unexpected(other),
    };
    // The document comes before the agent runs, so that it exists even when the agent fails.
    if json {
        let handed_to = agent.filter(|_| report.prompt.is_some());
        json::print(&json::Eject {
            stopped: &report.stopped,
            jobs: &report.jobs,
            removed: &report.removed,
            left: &report.left,
            spared: &report.spared,
            prompt: report.prompt.as_deref().filter(|_| handed_to.is_none()),
            agent: handed_to.map(AgentCli::program),
        })?;
    } else {
        print(&eject_summary(&report))?;
    }
    let Some(prompt) = &report.prompt else {
        if let (Some(agent), false) = (agent, json) {
            eprintln!(
                "procly: nothing was left, so there is no prompt to hand to {}",
                agent.program()
            );
        }
        return Ok(ExitCode::SUCCESS);
    };
    match agent {
        None => {
            if !json {
                eprintln!(
                    "procly: {} edited, left as it is, the prompt below describes what to undo, `procly eject \
                     --agent <cli>` hands it to your coding agent",
                    items_were(report.left.len())
                );
                print(&format!("\n{prompt}"))?;
            }
            Ok(ExitCode::SUCCESS)
        }
        Some(agent) => {
            if !json {
                eprintln!("procly: handing the prompt to {}", agent.program());
            }
            // With `--json`, stdout holds the document alone.
            let status = hand_to_agent(agent, prompt, json)?;
            if status.success() {
                Ok(ExitCode::SUCCESS)
            } else {
                anyhow::bail!(
                    "{} exited with {status}, what it was to undo is left as it is",
                    agent.program()
                )
            }
        }
    }
}

/// `1 item was` or `3 items were`, for the items eject left.
fn items_were(count: usize) -> String {
    match count {
        1 => "1 item was".to_owned(),
        _ => format!("{count} items were"),
    }
}

/// What the line of a Service says of it, `verb` being `stopped` once it is and `will stop` before.
fn stopped_line(verb: &str, stopped: &Stopped) -> String {
    match &stopped.worktree {
        Some(worktree) if stopped.isolated => format!(
            "{verb} {} of {} (Isolated Compose service, its container and volumes are kept)",
            stopped.service,
            worktree.display()
        ),
        Some(worktree) => format!("{verb} {} of {}", stopped.service, worktree.display()),
        None => format!("{verb} {} (Compose service, its volumes are kept)", stopped.service),
    }
}

/// One line per Service and Job of another Worktree that `eject --repository` is about to stop.
fn eject_preview(report: &EjectReport) -> String {
    let mut text = String::new();
    for stopped in &report.stopped {
        let _ = writeln!(text, "{}", stopped_line("will stop", stopped));
    }
    for job in &report.jobs {
        let _ = match &job.worktree {
            Some(worktree) => writeln!(
                text,
                "will stop job {} of {}, {}",
                job.job,
                worktree.display(),
                job.command
            ),
            None => writeln!(text, "will stop job {}, {}", job.job, job.command),
        };
    }
    text
}

/// One line per Service and Job stopped, per file removed, per file left and per item spared, then what eject never
/// touches.
fn eject_summary(report: &EjectReport) -> String {
    let mut text = String::new();
    for stopped in &report.stopped {
        let _ = writeln!(text, "{}", stopped_line("stopped", stopped));
    }
    for job in &report.jobs {
        let _ = match &job.worktree {
            Some(worktree) => writeln!(
                text,
                "stopped job {} of {}, {}",
                job.job,
                worktree.display(),
                job.command
            ),
            None => writeln!(text, "stopped job {}, {}", job.job, job.command),
        };
    }
    for removed in &report.removed {
        let deleted = if removed.deleted && removed.kind != Written::EnvFile {
            ", the file held nothing else and was deleted"
        } else {
            ""
        };
        let _ = writeln!(
            text,
            "removed {} {}{deleted}",
            removed.kind.as_str(),
            removed.file.display()
        );
    }
    for left in &report.left {
        let _ = writeln!(text, "left {} {}, edited", left.kind.as_str(), left.file.display());
    }
    for spared in &report.spared {
        let _ = match spared {
            Spared::Service { service, worktree } => {
                writeln!(
                    text,
                    "kept {service} of {}, it runs for another Worktree",
                    worktree.display()
                )
            }
            Spared::Job { job, command, worktree } => {
                writeln!(
                    text,
                    "kept job {job} of {}, {command}, it runs for another Worktree",
                    worktree.display()
                )
            }
            Spared::ComposeService { service, .. } => {
                writeln!(
                    text,
                    "kept {service} (Compose service), other Worktrees still need its container"
                )
            }
            Spared::File {
                written,
                file,
                shared: true,
            } => writeln!(
                text,
                "kept {} {}, shared with the other Worktrees git lists, `procly eject --repository` removes it",
                written.as_str(),
                file.display()
            ),
            Spared::File {
                written,
                file,
                shared: false,
            } => writeln!(
                text,
                "kept {} {}, written for another Worktree",
                written.as_str(),
                file.display()
            ),
        };
    }
    text.push_str("left Docker volumes and Logical resources\n");
    text.push_str("left the files copied by worktree init and the state of the Daemon, Leases and off\n");
    text
}

/// Runs the Guard for the hook of `agent`: reads the call of the agent on stdin and, for a command it knows while the
/// Repository is not off, denies it with the Procly command to run, in the words of the agent. Whatever else happens, the command is let
/// through, since a Guard that breaks must not break the agent.
fn guard_hook(agent: protocol::Agent) -> ExitCode {
    // Every way out but a denial lets the command through, in the words the agent reads as an allow.
    let allow = || {
        if let Some(allowance) = guard::allowance(agent) {
            println!("{allowance}");
        }
        ExitCode::SUCCESS
    };
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        return allow();
    }
    let Some(call) = guard::call_of(agent, &input) else {
        return allow();
    };
    let Some(recognized) = guard::recognize(&call.command) else {
        return allow();
    };
    let asked = StateDir::resolve().map_err(anyhow::Error::from).and_then(|state| {
        let cwd = match call.cwd {
            Some(cwd) => cwd,
            None => std::env::current_dir().context("cannot read the current directory")?,
        };
        client::send(&state, &Request::Guard { cwd })
    });
    match asked {
        Ok(Response::Guard {
            off: false,
            directory,
            root,
            services,
            compose_file,
        }) => {
            let reason = guard::reason(
                &recognized,
                &services,
                directory.as_deref(),
                &root,
                compose_file.as_deref(),
            );
            println!("{}", guard::render(agent, &reason));
            return ExitCode::SUCCESS;
        }
        Ok(Response::Guard { off: true, .. }) => {}
        Ok(Response::Error { message, .. }) => eprintln!("procly guard: {message}, letting the command through"),
        Ok(other) => eprintln!("procly guard: unexpected answer {other:?}, letting the command through"),
        Err(error) => eprintln!("procly guard: {error:#}, letting the command through"),
    }
    allow()
}

/// One line on stdout for a Managed block, and on stderr why one the user edited was left as it is.
fn print_block(name: &str, block: &BlockReport) {
    println!("{name} {} {}", block.file.display(), block.outcome.as_str());
    if block.outcome == BlockOutcome::Edited {
        eprintln!(
            "procly: the {name} block in {} was edited, left as it is",
            block.file.display()
        );
    }
}

/// Runs `worktree init`, printing one line per file copied and per setup command run.
fn worktree_init(state: &StateDir, path: Option<PathBuf>, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let path = path.map_or(cwd.clone(), |path| cwd.join(path));
    let request = Request::WorktreeInit {
        path,
        env: caller_env(),
    };
    match client::send_with_progress(state, &request, print_setup_progress)? {
        Response::WorktreeInit(report) if json => {
            json::print(&json::WorktreeInit::Ready { report: &report })?;
            Ok(ExitCode::SUCCESS)
        }
        Response::WorktreeInit(report) => {
            if report.copied.is_empty() && report.ran.is_empty() {
                println!("nothing to do");
            }
            print_init(&report);
            Ok(ExitCode::SUCCESS)
        }
        Response::SetupFailed {
            report,
            command,
            end,
            output,
        } => {
            if json {
                json::print(&json::WorktreeInit::SetupFailed {
                    report: &report,
                    command: &command,
                    end,
                    output: tail(&output, OUTPUT_TAIL_LINES),
                })?;
            } else {
                print_init(&report);
            }
            let (why, code) = match end {
                JobEnd::Exited { code } => (
                    format!("exited with code {code}"),
                    u8::try_from(code).unwrap_or(EXIT_PROCLY_FAILURE),
                ),
                JobEnd::Signaled { signal } => (
                    format!("was killed by signal {signal}"),
                    u8::try_from(128 + signal).unwrap_or(EXIT_PROCLY_FAILURE),
                ),
                JobEnd::TimedOut { timeout_ms } => (
                    format!(
                        "ran past {}, its process tree was killed",
                        duration::format(Duration::from_millis(timeout_ms))
                    ),
                    EXIT_TIMEOUT,
                ),
            };
            let retry = "it will run again on the next worktree init";
            if output.is_empty() {
                eprintln!("procly: setup command `{command}` {why}, it printed nothing, {retry}");
            } else {
                eprintln!("procly: setup command `{command}` {why}, {retry}, its recent output:");
                eprint!("{}", tail(&output, OUTPUT_TAIL_LINES));
            }
            Ok(ExitCode::from(code))
        }
        other => unexpected(other),
    }
}

/// Runs `worktree release`, printing one line per Service, Job, Compose service and Lease it released, then one per
/// Lease and Logical resource it kept. With `dry_run` the lines say what it would do.
fn worktree_release(state: &StateDir, path: Option<PathBuf>, dry_run: bool, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let path = path.map_or(cwd.clone(), |path| cwd.join(path));
    match client::send(state, &Request::WorktreeRelease { path, dry_run })? {
        Response::WorktreeRelease(report) if json => {
            json::print(&json::WorktreeRelease::new(&report, dry_run))?;
            Ok(ExitCode::SUCCESS)
        }
        Response::WorktreeRelease(report) => {
            print(&release_summary(&report, dry_run))?;
            warn_all(&report.warnings);
            Ok(ExitCode::SUCCESS)
        }
        other => unexpected(other),
    }
}

/// Runs `worktree hooks`, printing what became of the block, or the lines to add when a hook is set already.
fn worktree_hooks(state: &StateDir, json: bool) -> anyhow::Result<ExitCode> {
    let cwd = std::env::current_dir().context("cannot read the current directory")?;
    let report = match client::send(state, &Request::WorktreeHooks { cwd })? {
        Response::WorktreeHooks(report) => report,
        other => return unexpected(other),
    };
    if json {
        json::print(&report)?;
    } else {
        match report.outcome {
            HooksOutcome::Written | HooksOutcome::Unchanged => {
                println!("{} {}", report.outcome.as_str(), report.file.display());
            }
            HooksOutcome::Edited => {
                println!("{} {}", report.outcome.as_str(), report.file.display());
                eprintln!(
                    "procly: the Worktrunk hooks block in {} was edited, left as it is",
                    report.file.display()
                );
            }
            // Stdout holds only the lines, so that they can be pasted or appended as they are: the line of a hook
            // that is set goes into that hook, the line of a hook that is not set is added.
            HooksOutcome::Conflict => {
                let unset = report.unset();
                let mut advice = format!(
                    "procly: {} already sets {}, nothing was written. Make the hook that is set already run the \
                     Procly command, which the lines below name.",
                    report.file.display(),
                    report.set.join(" and ")
                );
                if !unset.is_empty() {
                    let _ = write!(advice, " {} is not set, add its line as it is.", unset.join(" and "));
                }
                eprintln!("{advice}");
                for line in &report.lines {
                    println!("{line}");
                }
            }
        }
    }
    Ok(if report.outcome == HooksOutcome::Conflict {
        ExitCode::from(EXIT_CONFLICT)
    } else {
        ExitCode::SUCCESS
    })
}

/// What `worktree release` prints: what it stopped, let go of and released, or `nothing to release`, then what it kept.
/// With `dry_run` it says what it would stop and would release.
fn release_summary(report: &ReleaseReport, dry_run: bool) -> String {
    let (stopped, released) = if dry_run {
        ("would stop", "would release")
    } else {
        ("stopped", "released")
    };
    let mut text = String::new();
    if report.released_nothing() {
        text.push_str("nothing to release\n");
    }
    for service in &report.services {
        let _ = writeln!(text, "{service} {stopped}");
    }
    for job in &report.jobs {
        let _ = writeln!(text, "job {job} {stopped}");
    }
    for released in &report.compose_services {
        let _ = writeln!(text, "{}", let_go(released, dry_run));
    }
    for LeaseHeld {
        service,
        port_name,
        port,
    } in &report.leases
    {
        let _ = writeln!(text, "lease {service}.{port_name} port {port} {released}");
    }
    if let Some(directory) = &report.deleted_output_directory {
        let deleted = if dry_run { "would delete" } else { "deleted" };
        let _ = writeln!(text, "output directory {} {deleted}", directory.display());
    }
    for KeptLease { lease, reason } in &report.kept_leases {
        let LeaseHeld {
            service,
            port_name,
            port,
        } = lease;
        let _ = match reason {
            KeptBecause::PinnedBranch { branch } => writeln!(
                text,
                "lease {service}.{port_name} port {port} kept for Pinned branch {branch}"
            ),
            KeptBecause::ContainerRunning => writeln!(
                text,
                "lease {service}.{port_name} port {port} kept, its container still runs"
            ),
        };
    }
    for resource in &report.logical_resources {
        let _ = writeln!(
            text,
            "Logical resource {} of {} ({}) kept, `procly gc --repository` lists it once the Worktree is removed",
            resource.name, resource.service, resource.driver
        );
    }
    let applied = if dry_run { "would apply" } else { "applied" };
    for retention in &report.retention {
        let _ = writeln!(
            text,
            "Retention policy {} of {} {applied} to the Isolated container of the removed Worktree {}",
            retention.policy,
            retention.service,
            retention.worktree.display()
        );
    }
    text
}

/// One line on stderr for a setup command still running, so that a long setup shows it is alive. Stdout, and with it the
/// JSON document, stays as it is.
fn print_setup_progress(progress: &Response) {
    if let Response::SetupProgress {
        command,
        elapsed_ms,
        log,
    } = progress
    {
        let elapsed = duration::format(Duration::from_secs(elapsed_ms / 1000));
        eprintln!(
            "procly: setup command `{command}` still running after {elapsed}, log: {}",
            log.display()
        );
    }
}

fn print_init(report: &InitReport) {
    for path in &report.missing {
        eprintln!("procly: {path} is not in the Main worktree, nothing to copy");
    }
    for path in &report.copied {
        println!("copied {path}");
    }
    for command in &report.ran {
        println!("ran {command}");
    }
}

/// The exit code of `wait` for a Job that ended as `end`.
fn job_exit_code(end: JobEnd) -> u8 {
    match end {
        JobEnd::Exited { code } => u8::try_from(code).unwrap_or(EXIT_PROCLY_FAILURE),
        // The shell convention, so `wait` exits as the command would have in a terminal.
        JobEnd::Signaled { signal } => u8::try_from(128 + signal).unwrap_or(EXIT_PROCLY_FAILURE),
        JobEnd::TimedOut { .. } => EXIT_TIMEOUT,
    }
}

fn exit_code(job: &str, end: JobEnd) -> ExitCode {
    if let JobEnd::TimedOut { timeout_ms } = end {
        let timeout = duration::format(Duration::from_millis(timeout_ms));
        eprintln!("procly: job {job} timed out after {timeout}, its process tree was killed");
    }
    ExitCode::from(job_exit_code(end))
}

fn print(output: &str) -> anyhow::Result<()> {
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(output.as_bytes())
        .and_then(|()| stdout.flush())
        .context("cannot write to stdout")
}

fn unexpected(response: Response) -> anyhow::Result<ExitCode> {
    match response {
        Response::Error { message, .. } => Err(anyhow::anyhow!(message)),
        other => Err(anyhow::anyhow!("unexpected answer from the daemon: {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::StartOutcome;

    #[test]
    fn a_line_break_in_the_path_of_the_proposal_file_does_not_break_the_line_that_names_it() {
        let file = Path::new("/work/a\nb/procly.toml");

        assert_eq!(proposal_file_line(file, true), "procly: wrote /work/a b/procly.toml");
        assert_eq!(
            proposal_file_line(file, false),
            "procly: /work/a b/procly.toml exists already, left as it is, the proposal above is not written"
        );
    }

    #[test]
    fn an_error_of_a_kind_this_procly_does_not_know_keeps_its_message_and_exits_with_125() {
        let line = format!(
            "{{\"version\":{},\"response\":\"error\",\"message\":\"cannot start group dev\",\"kind\":\"some_future_kind\"}}",
            crate::protocol::PROTOCOL_VERSION
        );

        let Ok(Response::Error { message, kind }) = crate::protocol::decode::<Response>(&line) else {
            panic!("an error of an unknown kind decodes: {line}");
        };

        assert_eq!(message, "cannot start group dev");
        assert_eq!(kind, Some(ErrorKind::Unknown));
        assert_eq!(error_exit(kind), EXIT_PROCLY_FAILURE);
        assert_eq!(error_exit(None), EXIT_PROCLY_FAILURE);
        assert_eq!(error_exit(Some(ErrorKind::Conflict)), EXIT_CONFLICT);
    }

    #[test]
    fn the_tail_keeps_the_last_lines_with_their_newlines() {
        assert_eq!(tail("one\ntwo\nthree\n", 2), "two\nthree\n");
        assert_eq!(tail("one\ntwo\nthree", 2), "two\nthree");
    }

    #[test]
    fn a_released_container_tells_who_still_needs_it_or_when_it_stops() {
        let released = |others| Released {
            service: "db".to_owned(),
            others,
            grace_ms: 300_000,
        };
        assert_eq!(
            let_go(&released(0), false),
            "db released, it stops after 5m unless a Worktree needs it again"
        );
        assert_eq!(
            let_go(&released(1), false),
            "db released, 1 other Worktree still needs it"
        );
        assert_eq!(
            let_go(&released(2), false),
            "db released, 2 other Worktrees still need it"
        );
    }

    fn reached(port: Option<u16>, ports: &[(&str, u16)], urls: &[(&str, &str)]) -> UpService {
        UpService {
            service: "mailpit".to_owned(),
            outcome: StartOutcome::Started,
            via: None,
            port,
            url: None,
            ports: ports.iter().map(|&(name, port)| (name.to_owned(), port)).collect(),
            urls: urls
                .iter()
                .map(|&(name, url)| (name.to_owned(), url.to_owned()))
                .collect(),
            warnings: Vec::new(),
            covers: Vec::new(),
        }
    }

    #[test]
    fn the_line_of_a_service_reached_gives_each_lease_its_url_or_its_port_name_the_health_port_first() {
        assert_eq!(
            reached_line(&reached(
                Some(1025),
                &[("http", 8025), ("smtp", 1025)],
                &[("http", "http://localhost:8025"), ("smtp", "smtp://localhost:1025")],
            )),
            "mailpit started smtp://localhost:1025 port 1025, http://localhost:8025 port 8025"
        );
        assert_eq!(
            reached_line(&reached(
                Some(4101),
                &[("admin", 4102), ("http", 4101)],
                &[("http", "http://localhost:4101")]
            )),
            "mailpit started http://localhost:4101 port 4101, admin port 4102"
        );
        assert_eq!(
            reached_line(&reached(Some(5433), &[("db", 5433)], &[])),
            "mailpit started db port 5433"
        );
        assert_eq!(reached_line(&reached(None, &[], &[])), "mailpit started");
    }

    #[test]
    fn the_tail_of_a_short_output_is_all_of_it() {
        assert_eq!(tail("one\ntwo\n", 20), "one\ntwo\n");
        assert_eq!(tail("", 20), "");
    }
}

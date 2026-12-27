//! The versioned request and response protocol spoken over the Daemon socket.
//!
//! One connection carries one request, then the responses to it, each a single line of JSON.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A Worktree as the protocol carries it. Discovering it through `git` is the business of the CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct Worktree {
    /// The root directory of the Worktree, canonicalized.
    pub path: PathBuf,
    pub slug: String,
    /// Whether this is the Main worktree, the first entry of `git worktree list`.
    pub main: bool,
}

/// Bumped on any incompatible change, the Daemon refuses a request carrying another version.
pub const PROTOCOL_VERSION: u32 = 27;

#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "request", rename_all = "snake_case")]
pub enum Request {
    /// Starts a Job and answers as soon as it is spawned, or answers with the running Job of the same Fingerprint.
    Run {
        command: String,
        cwd: PathBuf,
        /// The environment of the requesting command, so the Job sees the caller's `PATH` and not the Daemon's.
        env: Vec<(String, String)>,
        timeout_ms: u64,
    },
    /// Answers once the Job has ended. An ended Job the Daemon no longer keeps, evicted by its bound or forgotten by a
    /// Worktree release, is an unknown Job and answers [`Response::Error`].
    Wait { job: String },
    /// Answers the recent output of the Job `name`, or else of the Service `name` of the Worktree holding `cwd`. An
    /// ended Job that was evicted is no longer found, as for [`Request::Wait`]. The
    /// output of a Compose service is the one of its container, read with `docker compose` in the environment the
    /// container started with while it runs, else in the one of the last `Up` of the Service, else in `env`. For a
    /// Service a running Group covers, it is the output of the Group, which [`Response::Logs`] then names.
    ///
    /// With `follow`, the answer is a stream: [`Response::Logs`] with the backlog, then [`Response::Output`] as output
    /// arrives, through the automatic restarts of a Service that crashed, then [`Response::LogsEnded`] once the Job
    /// or the Service has ended. A reader too slow to keep up gets [`Response::OutputDropped`] in place of what it
    /// missed, the Daemon never waits for it. The client sends nothing after its request, and cancels by closing the
    /// connection, or only its writing half. A Compose service cannot be followed, and answers [`Response::Error`]
    /// with the `docker compose logs -f` command to run instead.
    Logs {
        name: String,
        cwd: PathBuf,
        /// The environment of the requesting command, as for `Up`.
        env: Vec<(String, String)>,
        /// False when absent.
        #[serde(default)]
        follow: bool,
    },
    /// Starts a declared Service of the Worktree holding `cwd`, or finds it running, and answers once it is healthy.
    /// Without `service`, starts every declared Service that no Group covers.
    Up {
        service: Option<String>,
        cwd: PathBuf,
        /// The environment of the requesting command, as for `Run`.
        env: Vec<(String, String)>,
        /// Writes the exclusion of the generated files to the `.gitignore` of the Worktree and not to the shared git
        /// exclude file, unless a block of Procly already sits in the `.gitignore`.
        gitignore: bool,
    },
    /// The variables Procly injects into the Service `service` of the Worktree holding `cwd`, without starting it.
    Env { service: String, cwd: PathBuf },
    /// Stops a Service of the Worktree holding `cwd`, or every Service of it without `service`, and answers once
    /// their trees are gone.
    Down { service: Option<String>, cwd: PathBuf },
    /// The Topology and the Jobs of the Worktree holding `cwd`, or of every Worktree with `all`.
    Status { cwd: PathBuf, all: bool },
    /// Prepares the Worktree holding `path`: copies the listed files from the Main worktree, then runs the setup
    /// commands it has not run yet, and answers once they have ended.
    WorktreeInit {
        path: PathBuf,
        /// The environment of the requesting command, handed to the setup commands as for `Run`.
        env: Vec<(String, String)>,
    },
    /// Writes the Rules block into the instruction file of the Worktree holding `cwd`, and the Guard into its Claude
    /// Code settings.
    AgentInstall {
        cwd: PathBuf,
        /// The instruction file for the Rules block, inside the Worktree. Without it, `AGENTS.md` or `CLAUDE.md`, and
        /// no instruction file at all with `local`.
        file: Option<PathBuf>,
        /// A local install, that writes nothing git tracks: the Guard goes into the personal Claude Code settings,
        /// and the files it writes are excluded from git. False when absent.
        #[serde(default)]
        local: bool,
        /// The agents to install the Guard for. Empty when absent, which means Claude Code alone.
        #[serde(default)]
        agents: Vec<Agent>,
    },
    /// Brings the Rules blocks and the Guards the Worktree holding `cwd` already has up to date, and adds none. A Daemon
    /// older than the request refuses it as malformed, so it needs no bump of [`PROTOCOL_VERSION`].
    AgentUpdate { cwd: PathBuf },
    /// Makes the Guards and Rules blocks of the Repository holding `cwd` stand aside, or stand again with `off` unset.
    Switch { cwd: PathBuf, off: bool },
    /// Asks whether the Guard of the Repository holding `cwd` stands, once it met a command it knows.
    Guard { cwd: PathBuf },
    /// Asks for the Rules block the MCP server hands an agent as its instructions, for the Worktree holding `cwd`.
    Steering { cwd: PathBuf },
    /// Stops the Services, Jobs and Isolated containers of the Worktree holding `cwd` and removes what Procly wrote
    /// into that Worktree, apart from the Managed blocks that were edited. What every Worktree shares and what belongs
    /// to another Worktree is left, and reported as spared. With `repository`, it does the same for every Worktree of
    /// the Repository and for what they share.
    Eject { cwd: PathBuf, repository: bool },
    /// Answers with an [`EjectReport`] that lists, in `stopped` and `jobs`, the Services and Jobs of the Worktrees other
    /// than the one holding `cwd` that an `Eject` with `repository` would stop, and stops and changes nothing.
    EjectPreview { cwd: PathBuf },
    /// Lists the Orphans of every Repository, and deletes them with `apply`. `cwd` names the requester in the Daemon
    /// log. With `repository`, false when absent, it is limited to the Orphans of the Repository holding `cwd`, and
    /// fails when no Repository holds it. With `only`, absent when not given, it is limited to the Orphans it lists:
    /// the Daemon deletes those that still are Orphans, and reports the others as not deleted, with the reason in their
    /// `error`.
    Gc {
        cwd: PathBuf,
        apply: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        repository: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        only: Option<Vec<OrphanId>>,
    },
    /// Runs the Worktree release of the Worktree holding `path`: stops its Services and Jobs, lets go of its Compose
    /// services and releases its Leases, apart from those of a Pinned branch, and answers once their trees are gone.
    /// With `dry_run`, false when absent, it answers with what the release would do and changes nothing.
    WorktreeRelease {
        path: PathBuf,
        #[serde(default)]
        dry_run: bool,
    },
    /// Runs the checks only the Daemon can answer, and tells which version it is.
    Doctor,
    /// Writes the Worktrunk hooks block into the `.config/wt.toml` of the Worktree holding `cwd`, unless a hook is
    /// already set outside it.
    WorktreeHooks { cwd: PathBuf },
    /// Restarts the Service `service` of the Worktree holding `cwd` with the environment of its last `Up`, which the
    /// Daemon holds in memory, and answers as `Up` does for one Service. It stops the Service if it runs, starts the
    /// Services it needs that do not run, and restarts a Service a Group covers through its Group. Without a held
    /// environment, answers `Error`.
    Restart { service: String, cwd: PathBuf },
    /// Forgets the [`EndedByDaemonStop`] of the Worktree holding `cwd`, and answers as `Status` without `all` does, the
    /// list gone. It starts and stops nothing. A Daemon older than the request refuses it as malformed, so it needs no
    /// bump of [`PROTOCOL_VERSION`].
    DismissEnded { cwd: PathBuf },
}

#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "response", rename_all = "snake_case")]
pub enum Response {
    Run {
        job: String,
        outcome: StartOutcome,
    },
    Ended {
        output: String,
        end: JobEnd,
    },
    Logs {
        output: String,
        /// The running Group the output is the one of, when [`Request::Logs`] asked for a Service it covers. Left out
        /// otherwise, and absent from the answers of a Daemon that predates it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group: Option<String>,
    },
    Status(StatusReport),
    /// The Service is healthy.
    Up {
        service: String,
        outcome: StartOutcome,
        port: Option<u16>,
        url: Option<String>,
        /// Every Lease of the Service, by Port name.
        ports: BTreeMap<String, u16>,
        /// The Group running it, when the Service was covered by a Group that runs and nothing was started.
        via: Option<String>,
        /// The Services it needs, in the order `up` brought them up.
        needs: Vec<UpService>,
        /// Where to reach each Lease whose scheme Procly knows, by Port name.
        urls: BTreeMap<String, String>,
        /// What went wrong without failing `up`, such as a Portless alias that could not be made.
        warnings: Vec<String>,
        /// As the `covers` of [`UpService`], when the Service is a Group.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        covers: Vec<UpService>,
    },
    /// Every Service `up` without a Service brought up or found running, in the order it brought them up.
    UpAll {
        services: Vec<UpService>,
    },
    /// The Service ended before it became healthy.
    Unhealthy {
        service: String,
        outcome: StartOutcome,
        end: ServiceEnd,
        /// The recent output of the Service, to tell why.
        output: String,
        /// The Service that needs this one, when `up` was asked for that one instead.
        needed_by: Option<String>,
        /// What holds a port of a Lease of the Service, one line each. Empty from a Daemon older than the key.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<String>,
    },
    /// The variables Procly injects into the Service, by name.
    Env {
        variables: Vec<(String, String)>,
        /// What is worth knowing of its Leases, one line each. Left out when empty, and in the answer of a Daemon older
        /// than the key.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<String>,
    },
    /// The Services `down` stopped, by name, and the Compose services it let go of.
    Down {
        stopped: Vec<String>,
        released: Vec<Released>,
        /// The ones among `stopped` that only the `SIGKILL` of the stop timeout ended. Left out when empty, and in the
        /// answer of a Daemon older than the key.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        killed: Vec<Killed>,
    },
    /// The Worktree is prepared.
    WorktreeInit(InitReport),
    /// A setup command is still running: sent as often as `settings.setup_progress_interval` while `worktree init`
    /// waits, before its final answer.
    SetupProgress {
        command: String,
        /// How long the command has run, in milliseconds.
        elapsed_ms: u64,
        /// The file the output of the setup commands is appended to, which outlives a failure.
        log: PathBuf,
    },
    /// A setup command failed, and the ones after it were not run.
    SetupFailed {
        report: InitReport,
        command: String,
        end: JobEnd,
        /// The recent output of the command, to tell why.
        output: String,
    },
    /// The Rules block and the Guard are written, or were already.
    AgentInstall(InstallReport),
    /// The Rules blocks and the Guards of the Worktree are up to date, the edited ones apart.
    AgentUpdate(UpdateReport),
    /// The Repository is Off or On, and its Rules blocks say so.
    Switched(SwitchReport),
    /// Whether the Guard stands for the Repository, and the Services it declares for the Worktree.
    Guard {
        off: bool,
        /// The directory asked about, relative to the root of its Worktree (empty at the root, where a dev command of
        /// the whole Repository runs), `None` when it cannot be placed.
        directory: Option<PathBuf>,
        /// The root of the Worktree, which a compose file given with an absolute path is placed against.
        root: PathBuf,
        services: Vec<GuardService>,
        /// The compose file `settings.compose_file` declares, relative to `root`, `None` when the Worktree declares
        /// none and Procly runs the compose file at its root.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        compose_file: Option<PathBuf>,
    },
    /// The lines of the Rules block for the Worktree asked about, `None` when nothing is to be steered there: outside
    /// a Repository, in a Repository that is Off, or in a Worktree that declares no Service.
    Steering {
        lines: Option<Vec<String>>,
    },
    /// The Worktree, or with `repository` the Repository, is ejected.
    Eject(EjectReport),
    /// The Orphans `gc` found, and what became of each with `apply`.
    Gc(GcReport),
    /// The Worktree is released.
    WorktreeRelease(ReleaseReport),
    /// What the Daemon found when it ran its checks.
    Doctor(DaemonChecks),
    /// What became of the Worktrunk hooks block.
    WorktreeHooks(HooksReport),
    Error {
        message: String,
        /// What kind of refusal the error is, when the caller can act on it rather than Procly having failed. Left out
        /// for a failure of Procly itself, and absent from the answers of a Daemon that predates it, which read the
        /// same.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<ErrorKind>,
    },
    /// What the Service needs is held outside Procly, which never stops it.
    Conflict {
        service: String,
        conflicts: Vec<Conflict>,
        /// The Service that needs this one, when `up` was asked for that one instead.
        needed_by: Option<String>,
    },
    /// Output the Job or the Service printed after the backlog of a followed [`Request::Logs`].
    Output {
        text: String,
    },
    /// Output a followed [`Request::Logs`] did not carry, as its reader was too slow to keep up.
    OutputDropped {
        bytes: u64,
    },
    /// The Job or the Service of a followed [`Request::Logs`] has ended, and every line of its output was sent.
    LogsEnded,
}

/// What kind of refusal a [`Response::Error`] carries, which `procly` exits with its own code for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// A Conflict the caller resolves with the commands the message names: a Group asked to start over a Service it
    /// covers that runs on its own. Nothing is started or stopped, unless that Service was started by another request
    /// while this one ran.
    Conflict,
    /// A kind this side does not know, sent by a newer peer, read as a failure of Procly with its message kept. Thanks
    /// to it, a new kind needs no bump of [`PROTOCOL_VERSION`].
    #[serde(other)]
    Unknown,
}

/// Something started outside Procly that holds what a Service needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct Conflict {
    /// What the Service needs and the occupant holds.
    pub held: Held,
    /// What holds it.
    pub occupant: Occupant,
    /// The command that frees what the Service needs, which Procly never runs itself. `None` when the occupant
    /// cannot be named.
    pub stop: Option<String>,
}

/// What an occupant holds that a Service needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Held {
    /// The port of a Lease of the Service.
    Port { port: u16 },
    /// The name the container of the Compose service gets.
    ContainerName { name: String },
    /// The Compose service itself, whose container runs with matching labels but publishes `ports` instead of the
    /// Leases `leased`.
    Service { ports: Vec<u16>, leased: Vec<u16> },
}

/// What holds a port or a name, as Docker and `lsof` tell it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Occupant {
    /// A container, with its compose labels when it has them.
    Container {
        name: String,
        project: Option<String>,
        service: Option<String>,
    },
    /// A process outside any container, `command` being its name as `lsof` prints it.
    Process { pid: i32, command: String },
    /// Something answers on the port that neither Docker nor `lsof` can name, with the command that finds it: a
    /// process of another user, found by `lsof` with more rights, or a container Docker did not name in time.
    Unknown {
        find: String,
        /// Whether a container very likely holds the port: only the Docker engine listens on it, and `docker ps` did
        /// not name the container in time. `find` is then the `docker ps` command that finds it. Left out when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        container: bool,
    },
}

/// A dev process or container running in a Worktree that Procly did not start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ForeignProcess {
    /// A process listening on TCP ports, whose working directory is in the Worktree.
    Process { pid: i32, command: String, ports: Vec<u16> },
    /// A running container of a compose project whose directory is in the Worktree.
    Container {
        name: String,
        project: String,
        service: String,
        ports: Vec<u16>,
    },
}

/// What a request to write a Managed block did to the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum BlockOutcome {
    /// The block was added or updated.
    Written,
    /// The file already held exactly this block.
    Unchanged,
    /// The block holds something Procly did not write, so it was left as it is.
    Edited,
}

impl BlockOutcome {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Written => "written",
            Self::Unchanged => "unchanged",
            Self::Edited => "edited",
        }
    }
}

/// A coding agent the Guard can be installed for, each through the hook its own configuration declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum Agent {
    /// Claude Code, through a `PreToolUse` hook of `.claude/settings.json` or `.claude/settings.local.json`.
    Claude,
    /// Codex, through a `PreToolUse` hook of `.codex/hooks.json`.
    Codex,
    /// Cursor, through a `beforeShellExecution` hook of `.cursor/hooks.json`.
    Cursor,
}

impl Agent {
    /// The name the CLI takes in `--agent` and prints.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
        }
    }
}

/// The Guard of one agent and what became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct GuardReport {
    pub agent: Agent,
    pub file: PathBuf,
    pub outcome: BlockOutcome,
}

/// A Managed block and what became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct BlockReport {
    pub file: PathBuf,
    pub outcome: BlockOutcome,
}

/// What `agent install` wrote.
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct InstallReport {
    /// `None` for a local install that names no instruction file, since the Rules reach the agents through the MCP
    /// server then.
    pub rules: Option<BlockReport>,
    /// The Guard of Claude Code, `None` when `--agent` leaves Claude Code out.
    pub guard: Option<BlockReport>,
    /// The Guard of every agent asked for, Claude Code included.
    #[serde(default)]
    pub guards: Vec<GuardReport>,
    /// Whether the Repository is Off, in which case the Rules block says so.
    pub off: bool,
    /// Whether the install is local, writing nothing git tracks.
    #[serde(default)]
    pub local: bool,
    /// The Rules block in the rule Cursor always applies, `.cursor/rules/procly.mdc`, which only a local install
    /// writes, for Cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_rules: Option<BlockReport>,
}

/// What `agent update` found in the Worktree and did to it. Both lists are empty when nothing was installed there.
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct UpdateReport {
    /// Whether the Repository is Off, in which case the Rules blocks say so.
    pub off: bool,
    pub rules: Vec<BlockReport>,
    pub guards: Vec<GuardReport>,
}

/// What `off` and `on` did to the Rules blocks of the Repository.
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct SwitchReport {
    pub off: bool,
    pub rules: Vec<BlockReport>,
}

/// What kind of file or text Procly wrote into a Repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum Written {
    /// The Rules block of an instruction file.
    Rules,
    /// The Guard of the Claude Code settings.
    Guard,
    /// The Managed block excluding the generated files from git.
    Exclusions,
    /// The Managed block excluding the files of a local install from git.
    LocalExclusions,
    /// The Env file of a Worktree.
    EnvFile,
    /// The Managed block of the Worktrunk config that runs `worktree init` and `worktree release`.
    WorktrunkHooks,
}

impl Written {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rules => "rules",
            Self::Guard => "guard",
            Self::Exclusions => "exclusions",
            Self::LocalExclusions => "local exclusions",
            Self::EnvFile => "env file",
            Self::WorktrunkHooks => "worktrunk hooks",
        }
    }
}

/// Something `eject` removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct Removed {
    pub kind: Written,
    pub file: PathBuf,
    /// Whether the file held nothing else, so that it was deleted with it.
    pub deleted: bool,
}

/// Something `eject` left as it is because the developer edited it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct Left {
    pub kind: Written,
    pub file: PathBuf,
}

/// A Service `eject` stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct Stopped {
    pub service: String,
    /// The Worktree it ran for, `None` for a Compose service whose container belongs to the Repository.
    pub worktree: Option<PathBuf>,
    /// Whether it is a Compose service whose container belongs to `worktree`, an Isolated one. Left out when not, so
    /// that the report of the other Services reads as it did before Isolated ones.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub isolated: bool,
}

/// A Job `eject` stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct StoppedJob {
    pub job: String,
    pub command: String,
    /// The Worktree it ran in, `None` for a Job that ran outside any Repository.
    pub worktree: Option<PathBuf>,
}

/// Something `eject` did not touch because it is not the Worktree it ran for to take out: it belongs to another
/// Worktree, or every Worktree of the Repository shares it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Spared {
    /// A Service that runs for another Worktree.
    Service { service: String, worktree: PathBuf },
    /// A Job that runs for another Worktree.
    Job {
        job: String,
        command: String,
        worktree: PathBuf,
    },
    /// A Compose service whose container other Worktrees still need, which the Worktree let go of.
    ComposeService { service: String, others: usize },
    /// A file Procly wrote. `shared` tells it is one every Worktree of the Repository shares, such as the git exclude
    /// file, and not the file of another Worktree.
    File {
        written: Written,
        file: PathBuf,
        shared: bool,
    },
}

/// What `eject` did to a Worktree, or with `repository` to every Worktree of a Repository.
#[derive(Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct EjectReport {
    pub stopped: Vec<Stopped>,
    pub jobs: Vec<StoppedJob>,
    pub removed: Vec<Removed>,
    pub left: Vec<Left>,
    /// What it did not touch and why, empty with `repository`, and for a Repository of one Worktree.
    pub spared: Vec<Spared>,
    /// What to undo in the `left` items, written for a coding agent. `None` when nothing was left.
    pub prompt: Option<String>,
}

/// A healthy Service `up` brought up or found running.
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct UpService {
    pub service: String,
    pub outcome: StartOutcome,
    /// The Group running it, as for [`Response::Up`].
    pub via: Option<String>,
    pub port: Option<u16>,
    pub url: Option<String>,
    /// Every Lease of the Service, by Port name, the one `port` is the health check's among them.
    pub ports: BTreeMap<String, u16>,
    /// Where to reach each Lease whose scheme Procly knows, by Port name, the one `url` is among them.
    pub urls: BTreeMap<String, String>,
    /// What went wrong without failing `up`, such as a Portless alias that could not be made.
    pub warnings: Vec<String>,
    /// For a Group, each Service it covers, in the order it covers them, reached through it with its outcome. Left
    /// out when empty: for any other Service, and in the answer of a Daemon older than the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<UpService>,
}

/// The signal that asks the processes of a Service to stop, before the `SIGKILL` of the stop timeout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "UPPERCASE")]
pub enum StopSignal {
    #[default]
    Sigterm,
    Sigint,
}

impl std::fmt::Display for StopSignal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Sigterm => "SIGTERM",
            Self::Sigint => "SIGINT",
        })
    }
}

/// A Service that did not stop on its stop signal and was killed at the stop timeout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct Killed {
    pub service: String,
    /// The signal it did not stop on.
    pub signal: StopSignal,
    /// How long it was given to stop.
    pub timeout_ms: u64,
}

/// A Compose service a Worktree let go of, whose container keeps running while another Worktree needs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct Released {
    pub service: String,
    /// How many other Worktrees still need the container.
    pub others: usize,
    /// How long the container keeps running once no Worktree needs it.
    pub grace_ms: u64,
}

/// What a Worktree release did to a Worktree.
#[derive(Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ReleaseReport {
    pub worktree: PathBuf,
    /// The Services it stopped, by name.
    pub services: Vec<String>,
    /// The Jobs it stopped, by identifier.
    pub jobs: Vec<String>,
    /// The Compose services the Worktree let go of.
    pub compose_services: Vec<Released>,
    /// The Leases it released, whose ports any Worktree can be granted now.
    pub leases: Vec<LeaseHeld>,
    /// The Leases of the Worktree it kept.
    pub kept_leases: Vec<KeptLease>,
    /// The Logical resources of the Worktree, which a Worktree release never drops.
    pub logical_resources: Vec<KeptResource>,
    /// The Retention policies it applied, or for a dry run would apply, to the Isolated containers of the Worktrees
    /// already removed. Empty from a Daemon that does not report them.
    #[serde(default)]
    pub retention: Vec<AppliedRetention>,
    /// The output directory of the Worktree it deleted, or for a dry run would delete, once nothing of the Worktree
    /// runs any more: the one `procly gc` would list once the Worktree is removed. `None` when it is kept, already
    /// gone, or from a Daemon that does not delete it.
    #[serde(default)]
    pub deleted_output_directory: Option<PathBuf>,
    /// What went wrong without failing the release, such as a Portless alias that could not be removed.
    pub warnings: Vec<String>,
}

/// The Retention policy a Worktree release applied, or for a dry run would apply, to the Isolated container of a
/// Worktree already removed, whose deletion is due: at once for `delete`, once its delay has passed for a delay. A delay
/// that has not passed yet is not applied, nor reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct AppliedRetention {
    /// The removed Worktree the container belongs to.
    pub worktree: PathBuf,
    /// The Compose service the container runs.
    pub service: String,
    /// The policy as `procly.toml` declares it: `delete`, or a delay such as `7d`.
    pub policy: String,
}

impl ReleaseReport {
    /// Whether nothing was stopped, let go of nor released, no Retention policy applied and no output directory deleted,
    /// as for a second release or a Worktree Procly never saw. A policy may delete an Isolated container and its
    /// volumes, which is not nothing.
    #[must_use]
    pub fn released_nothing(&self) -> bool {
        self.services.is_empty()
            && self.jobs.is_empty()
            && self.compose_services.is_empty()
            && self.leases.is_empty()
            && self.retention.is_empty()
            && self.deleted_output_directory.is_none()
    }
}

/// The port one Port name of one Service holds through its Lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct LeaseHeld {
    pub service: String,
    pub port_name: String,
    pub port: u16,
}

/// A Lease a Worktree release kept, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct KeptLease {
    #[serde(flatten)]
    pub lease: LeaseHeld,
    #[serde(flatten)]
    pub reason: KeptBecause,
}

/// Why a Worktree release kept a Lease.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum KeptBecause {
    /// The Lease is bound to the Pinned branch `branch` the Worktree is on, so that it survives the Worktree.
    PinnedBranch { branch: String },
    /// The container of the Compose service still runs on it, for the other Worktrees or its Grace period.
    ContainerRunning,
}

/// A Logical resource a Worktree release kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct KeptResource {
    /// The Compose service whose container holds it.
    pub service: String,
    pub driver: String,
    /// The key of the resource in the configuration.
    pub resource: String,
    /// Its name in the container.
    pub name: String,
}

/// Why a Service ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServiceEnd {
    Exited {
        code: i32,
    },
    Signaled {
        signal: i32,
    },
    /// The Service did not become healthy within `timeout_ms`, the health timeout it declares, and its whole process
    /// tree, or its container, was stopped.
    HealthTimeout {
        timeout_ms: u64,
        /// For a Compose service, how much of `timeout_ms` starting its container took, `docker compose up --wait` and
        /// the checks before it, at most `timeout_ms`, until the probes began. Absent for a Process service, and from a
        /// Daemon older than the key.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        starting_ms: Option<u64>,
    },
    /// `down` stopped the Service.
    Stopped,
    /// The Service printed nothing and used almost no CPU for `timeout_ms`, and was stopped.
    Idle {
        timeout_ms: u64,
    },
    /// The Service crashed again after being restarted `restarts` times, which is as often as it may be.
    Failed {
        restarts: u32,
    },
    /// The process group of the Service listened on `actual` and not on its Lease `leased`, and its whole process
    /// tree was stopped. `leased` and `actual` belong to one Service, the one `services` finds on its declared port
    /// when there is one.
    PortMismatch {
        leased: u16,
        actual: u16,
        /// The Service, or each Service a Group covers, with its Lease and the ports seen for it. Empty when sent by
        /// a Daemon from before it was added.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        services: Vec<ServicePorts>,
        /// The ports the tree listened on that are no Lease and no declared port of any of those Services.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unattributed: Vec<u16>,
    },
    /// A previous Daemon started the Service, and its process ended without the Daemon of now being able to wait
    /// for it, so its exit code is unknown.
    Lost,
    /// The leader of the process group had ended when the Daemon restarted, and the rest of the group, which held
    /// the leased `port` when it is set, was stopped.
    Orphaned {
        pgid: i32,
        port: Option<u16>,
    },
    /// The process group still ran when the Daemon restarted, but no longer listened on its Lease `port`, so it was
    /// stopped instead of being re-attached.
    NotListening {
        port: u16,
    },
}

/// One Service of a Port mismatch: its Lease, and the ports its tree was seen listening on that are a Lease or a
/// declared port of this Service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ServicePorts {
    pub service: String,
    /// The Lease its health check probes.
    pub leased: u16,
    /// Sorted. Its declared port without `leased` is what a Port mismatch looks like for it, `leased` alone is no
    /// mismatch, and none means it listened on no port of its own.
    pub seen: Vec<u16>,
}

/// Whether a start request started new work or ended in Reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum StartOutcome {
    Started,
    Reused,
}

impl StartOutcome {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Reused => "reused",
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct StatusReport {
    pub repositories: Vec<RepositoryStatus>,
    /// Jobs started in a directory outside any Repository.
    pub jobs_outside_repositories: Vec<JobStatus>,
    /// With `all`, every Lease the report gives to no Worktree and to no Repository, such as the one of a removed
    /// Worktree that has no row, and those of a Repository that is not listed. So a port a Foreign process holds is
    /// told as leased wherever its Lease belongs. Left out when empty, without `all`, when the Leases cannot be read,
    /// and by a Daemon older than the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unlisted_leases: Vec<LeaseHeld>,
}

#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct RepositoryStatus {
    pub git_common_dir: PathBuf,
    pub worktrees: Vec<WorktreeStatus>,
    /// Every Lease bound to a Pinned branch of the Repository, whether a Worktree has that branch checked out or not,
    /// so that its port is known once no Worktree does. Left out when empty, so that the status of a Repository without
    /// any reads as it did before the key, when the Leases cannot be read, and by a Daemon older than the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_leases: Vec<LeaseHeld>,
}

#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct WorktreeStatus {
    #[serde(flatten)]
    pub worktree: Worktree,
    /// The branch checked out in the Worktree, as the short name git lists it under. Left out on a detached `HEAD`,
    /// for a Worktree git no longer lists, and in a Repository without a branch to report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Whether `git worktree list` still lists the Worktree. A Worktree the Daemon ran something in, and that git
    /// no longer lists, is reported with `false`.
    pub listed: bool,
    /// Why `git` told nothing of the Worktree, which then has no `branch` and counts as `listed`. Left out when git
    /// answered, and by a Daemon older than the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_unreadable: Option<String>,
    pub services: Vec<ServiceStatus>,
    pub jobs: Vec<JobStatus>,
    /// What runs in the Worktree without Procly having started it. Left out when empty, so that the status of a
    /// Worktree without any reads as it did before Foreign processes were reported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub foreign: Vec<ForeignProcess>,
    /// The Isolated containers Procly runs for the Worktree. Left out when empty, so that the status of a Worktree
    /// without any reads as it did before Isolated containers were reported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub containers: Vec<ContainerStatus>,
    /// The Leases of the containers the Worktree needs that are not on their declared port because the Main worktree
    /// changed it since. A container keeps its Lease as long as a Worktree needs it, and the next `up` after that moves
    /// it. Left out when empty, and by a Daemon older than the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale_leases: Vec<StaleLease>,
    /// The Leases of the Worktree that moved while the container of their Service did not, as `procly env` moves one
    /// during the Grace period of the container, or an `up` that then failed. The next `up` starts the container again
    /// on them. Left out when empty, and by a Daemon older than the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moved_leases: Vec<MovedLease>,
    /// Every Lease the Worktree holds, main and secondary Port names, whether its Service runs or not: its own and,
    /// outside the Main worktree, those of the Pinned branch checked out in it. Empty when it holds none. `None`, and
    /// left out, from a Daemon older than the key and when the Leases cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leases: Option<Vec<LeaseHeld>>,
    /// What a Daemon ended in the Worktree as it stopped, which nothing started again since. Left out when there is
    /// none, and by a Daemon older than the key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_by_daemon_stop: Option<EndedByDaemonStop>,
}

/// The Services and Jobs that ran in a Worktree when its Daemon was told to stop, and that the stop ended. A Service
/// leaves the list once it is started again by any path, and all of it goes once it is dismissed, with
/// [`Request::DismissEnded`], or the Worktree is released. Procly starts none of them on its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct EndedByDaemonStop {
    /// The Services, by name, a Group under its own name and not under those of the Services it covers.
    pub services: Vec<String>,
    /// The Services the Groups of `services` covered, which ran through them and start again with them. Left out when
    /// empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covered: Vec<String>,
    /// The Jobs that never finished.
    pub jobs: Vec<InterruptedJob>,
    /// The command that starts `services` again from any directory. Left out when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_command: Option<String>,
}

/// A Job that a Daemon stop interrupted. The next Daemon does not know its `id`, which only tells it from the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct InterruptedJob {
    pub id: String,
    pub command: String,
    pub cwd: PathBuf,
}

/// An Isolated container Procly started or adopted for a Worktree, which runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ContainerStatus {
    /// The name of the Compose service in `procly.toml`.
    pub service: String,
    /// The compose project of the Worktree the container belongs to.
    pub project: String,
    /// The service of the compose file it runs.
    pub compose: String,
    /// The Lease its health check probes.
    pub port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct ServiceStatus {
    pub service: String,
    pub port: Option<u16>,
    /// Whether a previous Daemon started the Service, and this one found it running when it started.
    pub reattached: bool,
    /// When the Service last started, in milliseconds since the Unix epoch. An automatic restart sets it again. For
    /// a Service a previous Daemon started, it is when this Daemon found it running.
    pub started_at: u64,
    /// Whether the Daemon holds the environment of the last `up` of the Service, which a `Restart` replays. The
    /// environment itself is never part of the status.
    pub restartable: bool,
    /// The Leases of the running Service, or of the Services a Group covers, that differ from their declared port in
    /// the Main worktree. A running Service keeps its Lease, which moves to the declared port once it stops. Left out
    /// when empty, so that the status of a Service on its declared ports reads as it did before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale_leases: Vec<StaleLease>,
    /// Where to reach each Lease of the running Service whose scheme Procly knows, by Port name, as the `urls` of
    /// [`UpService`] give them. Left out when empty: for an ended Service, a Group, a port of no known scheme, and in
    /// the status of a Daemon older than the key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub urls: BTreeMap<String, String>,
    /// Each Service the running Group covers, in the order it covers them, with its Leases and where to reach them.
    /// Left out when empty: for an ended Group, any other Service, and in the status of a Daemon older than the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub covers: Vec<CoveredService>,
    #[serde(flatten)]
    pub state: ServiceState,
}

/// A Service a running Group covers, as the status of the Group lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct CoveredService {
    pub service: String,
    /// The Lease its health check probes, if it has a Port name.
    pub port: Option<u16>,
    /// Every Lease of the Service, by Port name.
    pub ports: BTreeMap<String, u16>,
    /// Where to reach each Lease whose scheme Procly knows, by Port name, as the `urls` of [`UpService`] give them.
    pub urls: BTreeMap<String, String>,
}

/// A Lease of the Main worktree that differs from the declared port of its Port name, kept while its Service runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct StaleLease {
    pub service: String,
    pub port_name: String,
    /// The port of the Lease.
    pub port: u16,
    /// The port `procly.toml` declares for the Port name.
    pub declared: u16,
}

/// A Lease the container of its Compose service was not started on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct MovedLease {
    pub service: String,
    pub port_name: String,
    /// The port of the Lease.
    pub port: u16,
    /// The port the container was started on.
    pub started_on: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ServiceState {
    Starting,
    Healthy,
    /// The process crashed and its restart is waiting out the delay.
    Restarting,
    Ended {
        end: ServiceEnd,
    },
    /// A declared Service that has no row, shown as `stopped`, which is not the end [`ServiceEnd::Stopped`] of a
    /// Service that did run. The Daemon sends one for each such Service of each Worktree git lists in a status, read
    /// from its `procly.toml`, with no port, no start time, and neither re-attached nor restartable. A Daemon of
    /// [`PROTOCOL_VERSION`] 23 or before sends none.
    #[serde(rename = "stopped")]
    NeverStarted,
}

/// A declared Service, as the Guard matches a command it blocks against it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct GuardService {
    pub name: String,
    /// The command of a Process service or a Group.
    pub run: Option<String>,
    /// The service of the compose file a Compose service maps to.
    pub compose: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct JobStatus {
    pub id: String,
    pub command: String,
    pub cwd: PathBuf,
    #[serde(flatten)]
    pub state: JobState,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobState {
    Running,
    Ended { end: JobEnd },
}

/// What `worktree init` changed in a Worktree.
#[derive(Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct InitReport {
    /// The listed paths that were copied, as listed.
    pub copied: Vec<String>,
    /// The listed paths the Main worktree does not hold.
    pub missing: Vec<String>,
    /// The setup commands that ran and succeeded.
    pub ran: Vec<String>,
}

/// How a Job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobEnd {
    Exited {
        code: i32,
    },
    Signaled {
        signal: i32,
    },
    /// The Job reached its timeout and its whole process tree was killed.
    TimedOut {
        timeout_ms: u64,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Envelope<T> {
    pub version: u32,
    #[serde(flatten)]
    pub body: T,
}

impl<T> Envelope<T> {
    pub fn new(body: T) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            body,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("malformed message: {0}")]
    Malformed(#[from] serde_json::Error),
    #[error("protocol version {0} is not supported, this procly speaks version {PROTOCOL_VERSION}")]
    Version(u32),
}

/// Decodes one line, checking the version before the body so that a newer peer gets a clear answer.
///
/// # Errors
///
/// [`DecodeError::Version`] when the line carries another protocol version, [`DecodeError::Malformed`] when it is not
/// a message of this one.
pub fn decode<T: for<'de> Deserialize<'de>>(line: &str) -> Result<T, DecodeError> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    let Version { version } = serde_json::from_str(line)?;
    if version != PROTOCOL_VERSION {
        return Err(DecodeError::Version(version));
    }
    let envelope: Envelope<T> = serde_json::from_str(line)?;
    Ok(envelope.body)
}

/// Encodes one message as a line, newline included.
///
/// # Errors
///
/// Only on a path that is not valid UTF-8.
pub fn encode<T: Serialize>(body: T) -> Result<String, serde_json::Error> {
    let mut line = serde_json::to_string(&Envelope::new(body))?;
    line.push('\n');
    Ok(line)
}

/// What `gc` found, and with `applied` what it deleted.
#[derive(Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct GcReport {
    /// Whether `gc` was asked to delete the Orphans, and not only to list them.
    pub applied: bool,
    /// Every Orphan, Leases first, then Logical resources, then output directories, setup directories, Isolated
    /// containers and their volumes, the order they are deleted in.
    pub orphans: Vec<Orphan>,
    /// The Repositories whose Worktrees git could not list, nothing of which is an Orphan.
    pub skipped: Vec<SkippedRepository>,
    /// What went wrong without failing `gc`, such as a Portless alias that could not be removed. One for all the
    /// Orphans, not one for each.
    pub warnings: Vec<String>,
}

impl GcReport {
    /// Whether some deletion failed.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.orphans.iter().any(|orphan| orphan.error.is_some())
    }
}

/// What tells an Orphan from any other: what it is and the Worktree it belongs to. An [`Orphan`] carries it flattened,
/// so that the `orphans` of a dry run, sent back as returned, deserialize as the `only` of [`Request::Gc`], serde
/// ignoring `deleted` and `error`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct OrphanId {
    #[serde(flatten)]
    pub kind: OrphanKind,
    /// The common git directory identifying the Repository.
    pub repository: PathBuf,
    /// The root of the removed Worktree.
    pub worktree: PathBuf,
}

/// Something a removed Worktree left behind, whose Worktree git no longer lists and that no Pinned branch holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct Orphan {
    #[serde(flatten)]
    pub id: OrphanId,
    /// Whether it was deleted, always `false` without `apply`.
    pub deleted: bool,
    /// Why it could not be deleted.
    pub error: Option<String>,
}

impl Orphan {
    /// What the Orphan is and which Worktree it belongs to, for the text of `gc` and the Daemon log.
    #[must_use]
    pub fn describe(&self) -> String {
        let worktree = self.id.worktree.display();
        match &self.id.kind {
            OrphanKind::Lease {
                service,
                port_name,
                port,
            } => format!("lease {service}.{port_name} port {port} of {worktree}"),
            OrphanKind::LogicalResource {
                service,
                resource,
                name,
                driver,
            } => format!("logical resource {service}.{resource} {name} (driver {driver}) of {worktree}"),
            OrphanKind::OutputDirectory { path } => format!("output directory {} of {worktree}", path.display()),
            OrphanKind::SetupDirectory { path } => format!("setup directory {} of {worktree}", path.display()),
            OrphanKind::IsolatedContainer {
                service,
                project,
                compose,
            } => format!("isolated container {service} (compose project {project}, service {compose}) of {worktree}"),
            OrphanKind::IsolatedVolume { project, volume } => {
                format!("isolated volume {volume} (compose project {project}) of {worktree}")
            }
        }
    }
}

/// What an Orphan is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OrphanKind {
    /// A Lease of a Port name of a Service.
    Lease {
        service: String,
        port_name: String,
        port: u16,
    },
    /// A Logical resource of a Compose service, in its Logical container, dropped through the `drop` command of its
    /// Driver, which frees its index when the Driver numbers its resources.
    LogicalResource {
        service: String,
        /// The key of the resource in the configuration.
        resource: String,
        /// Its name in the container, its index for a Driver that numbers its resources.
        name: String,
        driver: String,
    },
    /// The directory of the state directory holding the output files of the Services of the Worktree.
    OutputDirectory { path: PathBuf },
    /// The directory of the state directory holding the log of the setup commands of the Worktree.
    SetupDirectory { path: PathBuf },
    /// The Isolated container of a Compose service, running in the compose project of the Worktree.
    IsolatedContainer {
        /// The name of the Service in `procly.toml`.
        service: String,
        project: String,
        /// The service of the compose file.
        compose: String,
    },
    /// A named volume of the compose project of the Worktree, which an Isolated container mounted.
    IsolatedVolume { project: String, volume: String },
}

/// A Repository whose Worktrees git could not list, so that none of them counts as removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct SkippedRepository {
    /// The common git directory identifying the Repository.
    pub repository: PathBuf,
    /// Why git could not list its Worktrees.
    pub error: String,
}

/// What a `doctor` check found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    /// Nothing is wrong.
    Passed,
    /// A problem, which makes `doctor` exit with 7.
    Failed,
    /// The check does not apply here, or could not run.
    Skipped,
    /// Something is missing that Procly can do without, so `doctor` still exits with 0.
    Warning,
}

impl CheckStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Warning => "warning",
        }
    }
}

/// One check of `procly doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct Check {
    /// What is checked, the same in every run so that a script can match it.
    pub name: String,
    pub status: CheckStatus,
    pub message: String,
    /// The command that fixes the problem, which `doctor` never runs. `None` when nothing is wrong, or when no command
    /// fixes it.
    pub fix: Option<String>,
}

impl Check {
    /// A check that found nothing wrong.
    pub fn passed(name: &str, message: impl Into<String>) -> Self {
        Self {
            name: name.to_owned(),
            status: CheckStatus::Passed,
            message: message.into(),
            fix: None,
        }
    }

    /// A problem, with the command that fixes it when one does.
    pub fn failed(name: &str, message: impl Into<String>, fix: Option<String>) -> Self {
        Self {
            name: name.to_owned(),
            status: CheckStatus::Failed,
            message: message.into(),
            fix,
        }
    }

    /// Something missing that Procly can do without, with the command that adds it, which `doctor` never runs.
    pub fn warning(name: &str, message: impl Into<String>, fix: Option<String>) -> Self {
        Self {
            name: name.to_owned(),
            status: CheckStatus::Warning,
            message: message.into(),
            fix,
        }
    }

    /// A check that does not apply here or could not run, `why` telling which.
    pub fn skipped(name: &str, why: impl Into<String>) -> Self {
        Self {
            name: name.to_owned(),
            status: CheckStatus::Skipped,
            message: why.into(),
            fix: None,
        }
    }
}

/// What `worktree hooks` did to the Worktrunk config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "snake_case")]
pub enum HooksOutcome {
    /// The block was added or updated.
    Written,
    /// The file already held exactly this block.
    Unchanged,
    /// The block holds something Procly did not write, so it was left as it is.
    Edited,
    /// A hook is already set outside the block, so nothing was written.
    Conflict,
}

impl HooksOutcome {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Written => "written",
            Self::Unchanged => "unchanged",
            Self::Edited => "edited",
            Self::Conflict => "conflict",
        }
    }
}

/// What `worktree hooks` wrote, or why it wrote nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct HooksReport {
    /// The `.config/wt.toml` of the Worktree.
    pub file: PathBuf,
    pub outcome: HooksOutcome,
    /// The hooks already set outside the block, for a `conflict`, empty otherwise.
    pub set: Vec<String>,
    /// The lines the block holds, which are the ones to add by hand after a `conflict`.
    pub lines: Vec<String>,
}

impl HooksReport {
    /// The hooks of the block that are not set outside it, whose lines a `conflict` leaves for the person to add as
    /// they are.
    #[must_use]
    pub fn unset(&self) -> Vec<&str> {
        self.lines
            .iter()
            .filter_map(|line| line.split_once(" = ").map(|(hook, _)| hook))
            .filter(|hook| !self.set.iter().any(|set| set == hook))
            .collect()
    }
}

/// What the Daemon answers a `Doctor` request with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS), ts(export))]
pub struct DaemonChecks {
    /// The version of the procly executable the Daemon runs, which the client compares with its own. Not `version`,
    /// which the envelope of every message already carries.
    pub procly_version: String,
    /// The checks only the Daemon can answer.
    pub checks: Vec<Check>,
    /// What the prompt of a coding agent gives under the `leased_ports` check in place of its fix, which may stop what
    /// Procly did not start, one line each. Empty when that check names no command for an agent, and from a Daemon
    /// that sends none, whose fix the prompt leaves out all the same.
    #[serde(default)]
    pub leased_ports_prompt: Vec<String>,
    /// What the prompt of a coding agent says of the Services a Daemon stop ended, one line each. Empty when
    /// nothing is listed, and from a Daemon older than the key.
    #[serde(default)]
    pub ended_prompt: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_round_trips_through_a_line() {
        let line = encode(Request::Wait {
            job: "3f9a1c2e".to_owned(),
        })
        .unwrap();
        assert_eq!(line, "{\"version\":27,\"request\":\"wait\",\"job\":\"3f9a1c2e\"}\n");
        assert!(matches!(decode::<Request>(&line), Ok(Request::Wait { job }) if job == "3f9a1c2e"));
    }

    #[test]
    fn an_output_names_its_group_only_when_it_has_one_and_reads_without_it() {
        let covered = encode(Response::Logs {
            output: "a\n".to_owned(),
            group: Some("dev".to_owned()),
        })
        .unwrap();
        assert_eq!(
            covered,
            "{\"version\":27,\"response\":\"logs\",\"output\":\"a\\n\",\"group\":\"dev\"}\n"
        );
        let alone = encode(Response::Logs {
            output: "a\n".to_owned(),
            group: None,
        })
        .unwrap();
        assert_eq!(alone, "{\"version\":27,\"response\":\"logs\",\"output\":\"a\\n\"}\n");
        assert!(matches!(
            decode::<Response>(&alone),
            Ok(Response::Logs { group: None, .. })
        ));
    }

    #[test]
    fn an_error_names_its_kind_only_when_it_has_one_and_reads_without_it() {
        let conflict = encode(Response::Error {
            message: "cannot start group dev".to_owned(),
            kind: Some(ErrorKind::Conflict),
        })
        .unwrap();
        assert_eq!(
            conflict,
            "{\"version\":27,\"response\":\"error\",\"message\":\"cannot start group dev\",\"kind\":\"conflict\"}\n"
        );
        assert!(matches!(
            decode::<Response>(&conflict),
            Ok(Response::Error {
                kind: Some(ErrorKind::Conflict),
                ..
            })
        ));

        // A failure of Procly itself reads as it did before the kind existed, both ways.
        let failure = encode(Response::Error {
            message: "no job 3f9a1c2e".to_owned(),
            kind: None,
        })
        .unwrap();
        let before = "{\"version\":27,\"response\":\"error\",\"message\":\"no job 3f9a1c2e\"}\n";
        assert_eq!(failure, before);
        assert!(matches!(
            decode::<Response>(before),
            Ok(Response::Error { message, kind: None }) if message == "no job 3f9a1c2e"
        ));
    }

    #[test]
    fn a_restart_names_the_service_and_the_directory_it_was_asked_from() {
        let line = encode(Request::Restart {
            service: "web".to_owned(),
            cwd: PathBuf::from("/src/app"),
        })
        .unwrap();
        assert_eq!(
            line,
            "{\"version\":27,\"request\":\"restart\",\"service\":\"web\",\"cwd\":\"/src/app\"}\n"
        );
        assert!(matches!(
            decode::<Request>(&line),
            Ok(Request::Restart { service, cwd }) if service == "web" && cwd.as_os_str() == "/src/app"
        ));
    }

    #[test]
    fn a_worktree_release_asks_for_a_dry_run_only_when_it_says_so() {
        let line = encode(Request::WorktreeRelease {
            path: PathBuf::from("/src/app"),
            dry_run: true,
        })
        .unwrap();
        assert_eq!(
            line,
            "{\"version\":27,\"request\":\"worktree_release\",\"path\":\"/src/app\",\"dry_run\":true}\n"
        );
        assert!(matches!(
            decode::<Request>(&line),
            Ok(Request::WorktreeRelease { dry_run: true, .. })
        ));

        // A request from a client that never heard of the flag is a real release.
        let absent = "{\"version\":27,\"request\":\"worktree_release\",\"path\":\"/src/app\"}\n";
        assert!(matches!(
            decode::<Request>(absent),
            Ok(Request::WorktreeRelease { dry_run: false, .. })
        ));
    }

    #[test]
    fn an_orphan_carries_its_kind_beside_its_worktree_and_round_trips() {
        let orphan = lease_orphan(false, None);
        let line = encode(Response::Gc(GcReport {
            applied: false,
            orphans: vec![orphan.clone()],
            skipped: Vec::new(),
            warnings: Vec::new(),
        }))
        .unwrap();
        assert!(line.contains(
            r#"{"kind":"lease","service":"web","port_name":"http","port":24000,"repository":"/src/app/.git","#
        ));
        assert!(matches!(decode::<Response>(&line), Ok(Response::Gc(report)) if report.orphans == [orphan]));
    }

    fn lease_orphan(deleted: bool, error: Option<&str>) -> Orphan {
        Orphan {
            id: OrphanId {
                kind: OrphanKind::Lease {
                    service: "web".to_owned(),
                    port_name: "http".to_owned(),
                    port: 24000,
                },
                repository: PathBuf::from("/src/app/.git"),
                worktree: PathBuf::from("/src/app-a"),
            },
            deleted,
            error: error.map(str::to_owned),
        }
    }

    #[test]
    fn an_orphan_serializes_exactly_as_it_did_before_its_identity_was_named() {
        let line = serde_json::to_string(&lease_orphan(false, None)).unwrap();

        assert_eq!(
            line,
            r#"{"kind":"lease","service":"web","port_name":"http","port":24000,"repository":"/src/app/.git","worktree":"/src/app-a","deleted":false,"error":null}"#
        );
    }

    #[test]
    fn a_port_mismatch_of_a_daemon_from_before_the_services_reads_with_none() {
        let before = r#"{"kind":"port_mismatch","leased":24004,"actual":3001}"#;

        let end: ServiceEnd = serde_json::from_str(before).unwrap();

        assert_eq!(
            end,
            ServiceEnd::PortMismatch {
                leased: 24004,
                actual: 3001,
                services: Vec::new(),
                unattributed: Vec::new(),
            }
        );
        assert_eq!(
            serde_json::to_string(&end).unwrap(),
            before,
            "and is sent back as it came"
        );
    }

    #[test]
    fn a_port_mismatch_with_its_services_reads_in_the_shape_of_before() {
        /// [`ServiceEnd`] as protocol 23 declared it until the Services of a Port mismatch were added.
        #[derive(Debug, PartialEq, Deserialize)]
        #[serde(tag = "kind", rename_all = "snake_case")]
        enum EndBefore {
            PortMismatch { leased: u16, actual: u16 },
        }
        let end = ServiceEnd::PortMismatch {
            leased: 24004,
            actual: 3000,
            services: vec![
                ServicePorts {
                    service: "api".to_owned(),
                    leased: 24004,
                    seen: vec![3000],
                },
                ServicePorts {
                    service: "web".to_owned(),
                    leased: 24005,
                    seen: vec![24005],
                },
            ],
            unattributed: vec![9229],
        };
        let line = serde_json::to_string(&end).unwrap();
        assert_eq!(
            line,
            r#"{"kind":"port_mismatch","leased":24004,"actual":3000,"services":[{"service":"api","leased":24004,"seen":[3000]},{"service":"web","leased":24005,"seen":[24005]}],"unattributed":[9229]}"#
        );

        assert_eq!(
            serde_json::from_str::<EndBefore>(&line).unwrap(),
            EndBefore::PortMismatch {
                leased: 24004,
                actual: 3000
            }
        );
    }

    #[test]
    fn the_orphans_of_a_dry_run_sent_back_as_returned_deserialize_as_only() {
        let report = GcReport {
            applied: false,
            orphans: vec![lease_orphan(true, Some("kept"))],
            ..GcReport::default()
        };
        let answer: serde_json::Value = serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
        let request = format!(
            r#"{{"version":{PROTOCOL_VERSION},"request":"gc","cwd":"/src/app","apply":true,"only":{}}}"#,
            answer["orphans"]
        );

        let decoded = decode::<Request>(&request);

        let Ok(Request::Gc {
            apply: true,
            only: Some(only),
            ..
        }) = decoded
        else {
            panic!("not a Gc request limited to Orphans: {decoded:?}");
        };
        assert_eq!(only, [lease_orphan(false, None).id]);
    }

    #[test]
    fn a_gc_request_without_only_lists_or_deletes_every_orphan() {
        let absent = format!(r#"{{"version":{PROTOCOL_VERSION},"request":"gc","cwd":"/src/app","apply":true}}"#);

        assert!(matches!(
            decode::<Request>(&absent),
            Ok(Request::Gc {
                repository: false,
                only: None,
                ..
            })
        ));
        let line = encode(Request::Gc {
            cwd: PathBuf::from("/src/app"),
            apply: true,
            repository: false,
            only: None,
        })
        .unwrap();
        assert!(!line.contains("only"), "{line}");
        assert!(!line.contains("repository"), "{line}");
    }

    #[test]
    fn a_gc_request_limited_to_the_repository_carries_it() {
        let line = encode(Request::Gc {
            cwd: PathBuf::from("/src/app"),
            apply: true,
            repository: true,
            only: None,
        })
        .unwrap();

        assert!(line.contains(r#""repository":true"#), "{line}");
        assert!(matches!(
            decode::<Request>(&line),
            Ok(Request::Gc {
                repository: true,
                apply: true,
                ..
            })
        ));
    }

    #[test]
    fn an_occupant_only_tells_it_is_a_container_docker_did_not_name_when_it_is() {
        let unnamed = Occupant::Unknown {
            find: "docker ps --filter publish=5432".to_owned(),
            container: true,
        };
        let unseen = Occupant::Unknown {
            find: "lsof -nP -iTCP:5432 -sTCP:LISTEN".to_owned(),
            container: false,
        };

        assert_eq!(
            serde_json::to_string(&unnamed).unwrap(),
            r#"{"kind":"unknown","find":"docker ps --filter publish=5432","container":true}"#
        );
        assert_eq!(
            serde_json::to_string(&unseen).unwrap(),
            r#"{"kind":"unknown","find":"lsof -nP -iTCP:5432 -sTCP:LISTEN"}"#
        );
        // What a Daemon of an earlier release sends.
        assert_eq!(
            serde_json::from_str::<Occupant>(r#"{"kind":"unknown","find":"lsof -nP -iTCP:5432 -sTCP:LISTEN"}"#)
                .unwrap(),
            unseen
        );
    }

    fn worktree_status(branch: Option<&str>, listed: bool) -> WorktreeStatus {
        WorktreeStatus {
            worktree: Worktree {
                path: PathBuf::from("/src/app"),
                slug: "app".to_owned(),
                main: true,
            },
            branch: branch.map(str::to_owned),
            listed,
            git_unreadable: None,
            services: vec![ServiceStatus {
                service: "web".to_owned(),
                port: Some(24000),
                reattached: false,
                started_at: 1_793_900_000_123,
                restartable: true,
                stale_leases: Vec::new(),
                urls: BTreeMap::new(),
                covers: Vec::new(),
                state: ServiceState::Healthy,
            }],
            jobs: Vec::new(),
            foreign: Vec::new(),
            containers: Vec::new(),
            stale_leases: Vec::new(),
            moved_leases: Vec::new(),
            leases: None,
            ended_by_daemon_stop: None,
        }
    }

    fn status_line(worktree: WorktreeStatus) -> String {
        pinned_status_line(worktree, Vec::new())
    }

    fn pinned_status_line(worktree: WorktreeStatus, pinned_leases: Vec<LeaseHeld>) -> String {
        encode(Response::Status(StatusReport {
            repositories: vec![RepositoryStatus {
                git_common_dir: PathBuf::from("/src/app/.git"),
                worktrees: vec![worktree],
                pinned_leases,
            }],
            jobs_outside_repositories: Vec::new(),
            unlisted_leases: Vec::new(),
        }))
        .unwrap()
    }

    #[test]
    fn the_leases_no_repository_of_the_status_carries_are_additive_in_both_directions() {
        /// The status as a client older than the key reads it.
        #[derive(Deserialize)]
        struct StatusReportBefore {
            jobs_outside_repositories: Vec<JobStatus>,
        }
        let unlisted = vec![LeaseHeld {
            service: "web".to_owned(),
            port_name: "http".to_owned(),
            port: 24001,
        }];

        let line = encode(Response::Status(StatusReport {
            unlisted_leases: unlisted.clone(),
            ..StatusReport::default()
        }))
        .unwrap();

        assert!(
            line.contains(r#""unlisted_leases":[{"service":"web","port_name":"http","port":24001}]"#),
            "{line}"
        );
        let before: StatusReportBefore = serde_json::from_str(&line).unwrap();
        assert!(before.jobs_outside_repositories.is_empty());
        let Ok(Response::Status(report)) = decode::<Response>(&line) else {
            panic!("the line decodes to a status report: {line}");
        };
        assert_eq!(report.unlisted_leases, unlisted);

        // A Daemon older than the key sends none, which a status that carries every Lease reads as too.
        let older = status_line(worktree_status(None, true));
        assert!(!older.contains("unlisted_leases"), "{older}");
        let Ok(Response::Status(report)) = decode::<Response>(&older) else {
            panic!("the line decodes to a status report: {older}");
        };
        assert_eq!(report.unlisted_leases, Vec::new());
    }

    #[test]
    fn what_a_daemon_stop_ended_is_additive_in_both_directions_and_keeps_the_protocol_version() {
        /// The status of a Worktree as a client older than the key reads it.
        #[derive(Deserialize)]
        struct WorktreeStatusBefore {
            services: Vec<ServiceStatus>,
        }
        let ended = EndedByDaemonStop {
            covered: Vec::new(),
            services: vec!["web".to_owned()],
            jobs: vec![InterruptedJob {
                id: "ea79fa81".to_owned(),
                command: "make test".to_owned(),
                cwd: PathBuf::from("/src/app"),
            }],
            start_command: Some("(cd /src/app && procly up web)".to_owned()),
        };
        let mut status = worktree_status(None, true);
        status.ended_by_daemon_stop = Some(ended.clone());

        let line = status_line(status);

        assert!(line.starts_with("{\"version\":27,"), "{line}");
        assert!(
            line.contains(
                r#""ended_by_daemon_stop":{"services":["web"],"jobs":[{"id":"ea79fa81","command":"make test","cwd":"/src/app"}],"start_command":"(cd /src/app && procly up web)"}"#
            ),
            "{line}"
        );
        let envelope: serde_json::Value = serde_json::from_str(&line).unwrap();
        let worktree = envelope["repositories"][0]["worktrees"][0].clone();
        let before: WorktreeStatusBefore = serde_json::from_value(worktree).unwrap();
        assert_eq!(before.services.len(), 1);
        let Ok(Response::Status(report)) = decode::<Response>(&line) else {
            panic!("the line decodes to a status report: {line}");
        };
        assert_eq!(report.repositories[0].worktrees[0].ended_by_daemon_stop, Some(ended));

        // A Daemon older than the key sends none, which a Worktree with an empty list reads as too.
        let older = status_line(worktree_status(None, true));
        assert!(!older.contains("ended_by_daemon_stop"), "{older}");
        let Ok(Response::Status(report)) = decode::<Response>(&older) else {
            panic!("the line decodes to a status report: {older}");
        };
        assert_eq!(report.repositories[0].worktrees[0].ended_by_daemon_stop, None);

        let dismiss = encode(Request::DismissEnded {
            cwd: PathBuf::from("/src/app"),
        })
        .unwrap();
        assert_eq!(
            dismiss,
            "{\"version\":27,\"request\":\"dismiss_ended\",\"cwd\":\"/src/app\"}\n"
        );
    }

    #[test]
    fn the_leases_of_the_pinned_branches_are_additive_in_both_directions() {
        /// The status of a Repository as a client older than the key reads it.
        #[derive(Deserialize)]
        struct RepositoryStatusBefore {
            git_common_dir: PathBuf,
        }
        let pinned = vec![LeaseHeld {
            service: "web".to_owned(),
            port_name: "http".to_owned(),
            port: 24001,
        }];

        let line = pinned_status_line(worktree_status(None, true), pinned.clone());

        assert!(
            line.contains(r#""pinned_leases":[{"service":"web","port_name":"http","port":24001}]"#),
            "{line}"
        );
        let envelope: serde_json::Value = serde_json::from_str(&line).unwrap();
        let before: RepositoryStatusBefore = serde_json::from_value(envelope["repositories"][0].clone()).unwrap();
        assert_eq!(before.git_common_dir, PathBuf::from("/src/app/.git"));
        let Ok(Response::Status(report)) = decode::<Response>(&line) else {
            panic!("the line decodes to a status report: {line}");
        };
        assert_eq!(report.repositories[0].pinned_leases, pinned);

        // A Daemon older than the key sends none, which a Repository without a Pinned branch Lease reads as too.
        let older = status_line(worktree_status(None, true));
        assert!(!older.contains("pinned_leases"), "{older}");
        let Ok(Response::Status(report)) = decode::<Response>(&older) else {
            panic!("the line decodes to a status report: {older}");
        };
        assert_eq!(report.repositories[0].pinned_leases, Vec::new());
    }

    #[test]
    fn the_branch_the_listed_flag_and_the_start_time_round_trip_through_a_line() {
        let line = status_line(worktree_status(Some("feature/login"), true));
        assert!(line.contains(r#""branch":"feature/login","listed":true,"services":[{"service":"web","port":24000,"reattached":false,"started_at":1793900000123,"restartable":true,"state":"healthy"}]"#));
        let Ok(Response::Status(report)) = decode::<Response>(&line) else {
            panic!("the line decodes to a status report: {line}");
        };
        let status = &report.repositories[0].worktrees[0];
        assert_eq!(status.branch.as_deref(), Some("feature/login"));
        assert!(status.listed);
        assert_eq!(status.services[0].started_at, 1_793_900_000_123);
    }

    #[test]
    fn a_worktree_without_a_branch_leaves_the_key_out_and_a_removed_one_says_it_is_not_listed() {
        let line = status_line(worktree_status(None, false));
        assert!(!line.contains("branch"));
        assert!(line.contains(r#""listed":false"#));
        let Ok(Response::Status(report)) = decode::<Response>(&line) else {
            panic!("the line decodes to a status report: {line}");
        };
        let status = &report.repositories[0].worktrees[0];
        assert_eq!(status.branch, None);
        assert!(!status.listed);
    }

    #[test]
    fn the_leases_of_a_worktree_round_trip_and_read_in_the_shape_of_before() {
        /// [`WorktreeStatus`] as protocol 27 declared it until the Leases were added.
        #[derive(Debug, Deserialize)]
        struct WorktreeStatusBefore {
            #[serde(flatten)]
            worktree: Worktree,
            listed: bool,
            services: Vec<ServiceStatus>,
        }
        let held = vec![LeaseHeld {
            service: "web".to_owned(),
            port_name: "debug".to_owned(),
            port: 24001,
        }];
        let mut status = worktree_status(None, true);
        status.leases = Some(held.clone());

        let line = status_line(status);

        assert!(
            line.contains(r#""leases":[{"service":"web","port_name":"debug","port":24001}]"#),
            "{line}"
        );
        let envelope: serde_json::Value = serde_json::from_str(&line).unwrap();
        let before: WorktreeStatusBefore =
            serde_json::from_value(envelope["repositories"][0]["worktrees"][0].clone()).unwrap();
        assert_eq!(before.worktree.path, PathBuf::from("/src/app"));
        assert!(before.listed);
        assert_eq!(before.services[0].port, Some(24000));
        let Ok(Response::Status(report)) = decode::<Response>(&line) else {
            panic!("the line decodes to a status report: {line}");
        };
        assert_eq!(report.repositories[0].worktrees[0].leases, Some(held));
    }

    #[test]
    fn why_git_told_nothing_of_a_worktree_is_left_out_when_it_answered() {
        let answered = status_line(worktree_status(None, true));
        let mut unread = worktree_status(None, true);
        unread.git_unreadable = Some("git did not answer within 5 s".to_owned());
        let unread = status_line(unread);

        assert!(!answered.contains("git_unreadable"), "{answered}");
        for (line, expected) in [(answered, None), (unread, Some("git did not answer within 5 s"))] {
            let Ok(Response::Status(report)) = decode::<Response>(&line) else {
                panic!("the line decodes to a status report: {line}");
            };
            let status = &report.repositories[0].worktrees[0];
            assert_eq!(status.git_unreadable.as_deref(), expected);
        }
    }

    #[test]
    fn a_status_without_leases_tells_an_older_daemon_from_a_worktree_holding_none() {
        let older = status_line(worktree_status(None, true));
        let mut holding_none = worktree_status(None, true);
        holding_none.leases = Some(Vec::new());
        let holding_none = status_line(holding_none);

        assert!(!older.contains("leases"), "{older}");
        assert!(holding_none.contains(r#""leases":[]"#), "{holding_none}");
        for (line, expected) in [(older, None), (holding_none, Some(Vec::new()))] {
            let Ok(Response::Status(report)) = decode::<Response>(&line) else {
                panic!("the line decodes to a status report: {line}");
            };
            assert_eq!(report.repositories[0].worktrees[0].leases, expected);
        }
    }

    #[test]
    fn a_logs_request_without_follow_asks_for_the_backlog_only() {
        let line = r#"{"version":27,"request":"logs","name":"api","cwd":"/src/app","env":[]}"#;
        assert!(matches!(
            decode::<Request>(line),
            Ok(Request::Logs { follow: false, .. })
        ));
    }

    #[test]
    fn the_responses_of_a_follow_round_trip_through_a_line() {
        let output = encode(Response::Output {
            text: "ready\n".to_owned(),
        })
        .unwrap();
        assert_eq!(
            output,
            "{\"version\":27,\"response\":\"output\",\"text\":\"ready\\n\"}\n"
        );
        assert!(matches!(decode::<Response>(&output), Ok(Response::Output { text }) if text == "ready\n"));
        let dropped = encode(Response::OutputDropped { bytes: 4096 }).unwrap();
        assert_eq!(
            dropped,
            "{\"version\":27,\"response\":\"output_dropped\",\"bytes\":4096}\n"
        );
        assert!(matches!(
            decode::<Response>(&dropped),
            Ok(Response::OutputDropped { bytes: 4096 })
        ));
        let ended = encode(Response::LogsEnded).unwrap();
        assert_eq!(ended, "{\"version\":27,\"response\":\"logs_ended\"}\n");
        assert!(matches!(decode::<Response>(&ended), Ok(Response::LogsEnded)));
    }

    #[test]
    fn a_path_that_is_not_utf8_fails_to_encode_instead_of_panicking() {
        use std::os::unix::ffi::OsStrExt as _;

        let cwd = PathBuf::from(std::ffi::OsStr::from_bytes(b"/src/caf\xe9"));
        assert!(encode(Request::Status { cwd, all: false }).is_err());
    }

    #[test]
    fn another_protocol_version_is_refused_before_its_body_is_read() {
        let line = r#"{"version":99,"request":"teleport"}"#;
        assert!(matches!(decode::<Request>(line), Err(DecodeError::Version(99))));
    }
}

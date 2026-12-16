//! `procly mcp`: a stdio MCP server whose tools are the verbs of the CLI (ADR 0009).
//!
//! The server holds no logic of its own. Each tool runs the `procly` executable it is part of with the arguments of
//! the CLI verb and `--json`, in the working directory the caller names, and hands back the document the verb
//! printed. Behaviour cannot diverge between the 2 surfaces because there is one implementation, and the Daemon
//! starts on demand on the first tool call like for any other command.

use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;

use anyhow::Context as _;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::schemars::{self, JsonSchema};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt as _, tool, tool_handler, tool_router};
use serde::Deserialize;
use serde_json::json;

use crate::client;
use crate::lifeline::Lifeline;
use crate::protocol::{Request, Response};
use crate::state_dir::StateDir;

/// What `initialize` tells the client about using the tools.
const INSTRUCTIONS: &str = "Procly supervises the dev processes and containers of a Worktree, so that parallel \
                            agents never duplicate a process, a container or a port. Each tool takes the arguments of \
                            its `procly` command and returns the document of `procly <command> --json`. A command \
                            that fails returns a tool error carrying its exit code and its stderr.";

/// The most a client reads of the instructions of a server. Claude Code cuts them at 4,096 characters.
const MAX_INSTRUCTIONS: usize = 4096;

/// The exit code of a command that failed in Procly itself, reported when the command left no code of its own.
const EXIT_PROCLY_FAILURE: i32 = crate::EXIT_PROCLY_FAILURE as i32;

/// Starts the server on the standard input and output, and returns when the client closes its input.
pub(crate) fn serve() -> anyhow::Result<()> {
    let exe = std::env::current_exe().context("cannot locate the procly executable")?;
    // Before the lifeline, so that a Daemon this starts never sees it, whatever the flags of its descriptors.
    let instructions = instructions(steering().as_deref());
    let lifeline = Lifeline::open().context("cannot open the lifeline of the commands")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("cannot start the async runtime")?;
    let result = runtime.block_on(async {
        let running = McpServer::new(exe, lifeline, instructions)
            .serve(rmcp::transport::stdio())
            .await
            .context("cannot start the MCP server")?;
        running.waiting().await.context("the MCP server stopped")?;
        Ok(())
    });
    // A command still running for a request nobody awaits any more is not worth waiting for.
    runtime.shutdown_background();
    result
}

/// The Rules block for the Worktree the server starts in, asked of the Daemon, which starts on demand as for any
/// command when the server starts in a git Repository. `None` when nothing is to be steered there, and when the
/// Daemon cannot answer: the server still serves its tools, with the generic instructions.
fn steering() -> Option<Vec<String>> {
    let state = StateDir::resolve().ok()?;
    let cwd = std::env::current_dir().ok()?;
    // Outside a git Repository there is nothing to steer, and no reason to start the Daemon.
    crate::topology::resolve(&cwd).ok()??;
    match client::send(&state, &Request::Steering { cwd }) {
        Ok(Response::Steering { lines }) => lines,
        _ => None,
    }
}

/// The instructions `initialize` hands the client: the Rules block `lines` first when there is one, then how the
/// tools work. A Rules block that would not fit loses the line naming the Services, which `status` lists anyway.
fn instructions(lines: Option<&[String]>) -> String {
    let Some(lines) = lines else {
        return INSTRUCTIONS.to_owned();
    };
    let compose = |lines: &mut dyn Iterator<Item = &String>| {
        let rules: Vec<&str> = lines.map(String::as_str).collect();
        format!("{}\n\n{INSTRUCTIONS}", rules.join("\n"))
    };
    let whole = compose(&mut lines.iter());
    if whole.chars().count() <= MAX_INSTRUCTIONS {
        return whole;
    }
    let shorter = compose(&mut lines.iter().filter(|line| !line.starts_with("- The services")));
    if shorter.chars().count() <= MAX_INSTRUCTIONS {
        shorter
    } else {
        INSTRUCTIONS.to_owned()
    }
}

/// The arguments of `procly run`.
#[derive(Debug, Deserialize, JsonSchema)]
struct RunArguments {
    /// The command, run by `/bin/sh -c`.
    command: String,
    /// Kill the Job's whole process tree once it has run this long, as a number followed by `ms`, `s`, `m`, `h` or
    /// `d` (`500ms`, `90s`, `5m`, `1h`), a bare number meaning seconds. Defaults to `30m`.
    timeout: Option<String>,
    /// The directory to run in, inside the Worktree. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly wait`.
#[derive(Debug, Deserialize, JsonSchema)]
struct WaitArguments {
    /// The identifier of the Job, as `run` returned it.
    job: String,
    /// The directory to run in. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly logs`.
#[derive(Debug, Deserialize, JsonSchema)]
struct LogsArguments {
    /// A Job identifier printed by `run`, or the name of a Service of the Worktree.
    job_or_service: String,
    /// The directory to run in, inside the Worktree. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly up`.
#[derive(Debug, Deserialize, JsonSchema)]
struct UpArguments {
    /// The Service to start. Without one, every declared Service no Group covers is started.
    service: Option<String>,
    /// Exclude the files Procly generates through the `.gitignore` of the Worktree, as a Managed block, instead of
    /// the git exclude file shared by the Repository.
    gitignore: Option<bool>,
    /// The directory to run in, inside the Worktree. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly down`.
#[derive(Debug, Deserialize, JsonSchema)]
struct DownArguments {
    /// The Service to stop. Without one, every Service of the Worktree is stopped.
    service: Option<String>,
    /// The directory to run in, inside the Worktree. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly env`.
#[derive(Debug, Deserialize, JsonSchema)]
struct EnvArguments {
    /// The Service whose variables are returned.
    service: String,
    /// The directory to run in, inside the Worktree. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly status`.
#[derive(Debug, Deserialize, JsonSchema)]
struct StatusArguments {
    /// Report every Worktree of every Repository the Daemon knows, not only the current one.
    all: Option<bool>,
    /// The directory to run in, inside the Worktree. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly worktree init`.
#[derive(Debug, Deserialize, JsonSchema)]
struct WorktreeInitArguments {
    /// The Worktree to prepare, or any directory in it. Defaults to `cwd`.
    path: Option<PathBuf>,
    /// The directory to run in. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly worktree release`.
#[derive(Debug, Deserialize, JsonSchema)]
struct WorktreeReleaseArguments {
    /// The Worktree to release, or any directory in it. Defaults to `cwd`.
    path: Option<PathBuf>,
    /// The directory to run in. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly gc`.
#[derive(Debug, Deserialize, JsonSchema)]
struct GcArguments {
    /// Delete the Orphans instead of listing them. Without it nothing is deleted.
    apply: Option<bool>,
    /// Only the Orphans of the Repository holding `cwd`, for the list and for `apply`. Outside a git Repository the
    /// call fails and deletes nothing.
    repository: Option<bool>,
    /// The directory to run in. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The arguments of `procly doctor`. It has no `agent`: the hand-off to a coding agent is the person's to ask for, and
/// a call carrying it is refused.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DoctorArguments {
    /// The directory to run in, whose Worktree is checked. Defaults to the directory `procly mcp` was started from.
    cwd: Option<PathBuf>,
}

/// The server: one tool per verb the CLI exposes, the executable they run and the lifeline that stops them with it.
///
/// `init`, `unit`, `guard`, `agent`, `off`, `on`, `eject` and `worktree hooks` have no tool: they write into the
/// Repository or the session configuration of the person, which an MCP client must not do.
#[derive(Debug, Clone)]
struct McpServer {
    exe: PathBuf,
    lifeline: Arc<Lifeline>,
    /// What `initialize` tells the client, worked out once when the server starts.
    instructions: String,
    tool_router: ToolRouter<Self>,
}

impl McpServer {
    fn new(exe: PathBuf, lifeline: Lifeline, instructions: String) -> Self {
        Self {
            exe,
            lifeline: Arc::new(lifeline),
            instructions,
            tool_router: Self::tool_router(),
        }
    }

    /// Runs `procly <verb…> --json <flags…> -- <values…>` in `cwd` and turns what it printed into a tool result. The
    /// values follow `--` so that one starting with a dash, such as a shell command, is never read as a flag.
    ///
    /// When the client cancels the request, the command is killed and the call returns at once. Only this client side
    /// stops: the Daemon owns the Jobs and Services, and goes on with them. The library sends no answer for a
    /// cancelled request, so what the call returns then is dropped.
    ///
    /// When the server itself ends, however it ends, the command stops too, through the lifeline it inherits.
    async fn invoke(
        &self,
        context: &RequestContext<RoleServer>,
        verb: &[&str],
        flags: Vec<String>,
        values: Vec<String>,
        cwd: Option<PathBuf>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut command = tokio::process::Command::new(&self.exe);
        command
            .args(verb)
            .arg("--json")
            .args(flags)
            // The standard input is the channel of the client, a command must never read from it.
            .stdin(Stdio::null())
            .kill_on_drop(true);
        if !values.is_empty() {
            command.arg("--").args(values);
        }
        if let Some(cwd) = &cwd {
            command.current_dir(cwd);
        }
        let name = verb.join(" ");
        if let Err(source) = self.lifeline.attach(&mut command) {
            return Ok(cannot_run(&name, cwd.as_deref(), &source));
        }
        let output = tokio::select! {
            () = context.ct.cancelled() => {
                return Err(ErrorData::internal_error("the request was cancelled", None));
            }
            output = command.output() => output,
        };
        let output = match output {
            Ok(output) => output,
            Err(source) => return Ok(cannot_run(&name, cwd.as_deref(), &source)),
        };
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if output.status.success() {
            return Ok(CallToolResult::success(vec![ContentBlock::text(stdout)]));
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Ok(failure(&name, exit_code(output.status), &stderr, &stdout))
    }
}

/// The tool error of the verb `name` that could not be run in `cwd`, or in the current directory without one.
fn cannot_run(name: &str, cwd: Option<&Path>, source: &io::Error) -> CallToolResult {
    let place = cwd.map_or_else(|| "the current directory".to_owned(), |cwd| cwd.display().to_string());
    failure(
        name,
        EXIT_PROCLY_FAILURE,
        &format!("cannot run procly in {place}: {source}"),
        "",
    )
}

/// The exit code of a command that ended with `status`, as a shell reports it: its own, or 128 plus the signal that
/// killed it.
fn exit_code(status: ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|signal| 128 + signal))
        .unwrap_or(EXIT_PROCLY_FAILURE)
}

/// The tool error of the verb `name` that exited with `code`, `stderr` being what it told and `stdout` the document
/// it may have printed before failing, as `wait` does for a Job that exited with a code.
fn failure(name: &str, code: i32, stderr: &str, stdout: &str) -> CallToolResult {
    let told = stderr.trim_end();
    let message = if told.is_empty() {
        format!("procly {name} exited with code {code}")
    } else {
        format!("procly {name} exited with code {code}:\n{told}")
    };
    let mut content = vec![ContentBlock::text(message)];
    if !stdout.is_empty() {
        content.push(ContentBlock::text(stdout));
    }
    let mut result = CallToolResult::error(content);
    result.structured_content = Some(json!({ "exit_code": code, "stderr": stderr, "stdout": stdout }));
    result
}

#[tool_router]
impl McpServer {
    #[tool(
        description = "Start a Job running a shell command in the Worktree and return its identifier and `started`, \
                       or `reused` when the same command already runs in the same Worktree and directory. Same as \
                       `procly run --json`."
    )]
    async fn run(
        &self,
        Parameters(arguments): Parameters<RunArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut flags = Vec::new();
        if let Some(timeout) = arguments.timeout {
            flags.extend(["--timeout".to_owned(), timeout]);
        }
        self.invoke(&context, &["run"], flags, vec![arguments.command], arguments.cwd)
            .await
    }

    #[tool(
        description = "Wait for a Job to end and return how it ended, its exit code and its output in one response. \
                       A Job that exits with a code other than 0 or times out is a tool error carrying that code. \
                       Same as `procly wait --json`."
    )]
    async fn wait(
        &self,
        Parameters(arguments): Parameters<WaitArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.invoke(&context, &["wait"], Vec::new(), vec![arguments.job], arguments.cwd)
            .await
    }

    #[tool(
        description = "Return the recent output of a running or ended Job, or of a Service of the Worktree, in one \
                       response. Same as `procly logs --json`."
    )]
    async fn logs(
        &self,
        Parameters(arguments): Parameters<LogsArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.invoke(
            &context,
            &["logs"],
            Vec::new(),
            vec![arguments.job_or_service],
            arguments.cwd,
        )
        .await
    }

    #[tool(
        description = "Start a declared Service of the Worktree, or find it running, wait until it is healthy and \
                       return where to reach it. Without a Service, start every declared Service no Group covers. \
                       Same as `procly up --json`."
    )]
    async fn up(
        &self,
        Parameters(arguments): Parameters<UpArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let flags = if arguments.gitignore == Some(true) {
            vec!["--gitignore".to_owned()]
        } else {
            Vec::new()
        };
        self.invoke(
            &context,
            &["up"],
            flags,
            arguments.service.into_iter().collect(),
            arguments.cwd,
        )
        .await
    }

    #[tool(
        description = "Stop a Service of the Worktree, or all of its Services without an argument, with their whole \
                       process trees. Same as `procly down --json`."
    )]
    async fn down(
        &self,
        Parameters(arguments): Parameters<DownArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.invoke(
            &context,
            &["down"],
            Vec::new(),
            arguments.service.into_iter().collect(),
            arguments.cwd,
        )
        .await
    }

    #[tool(
        description = "Return the variables Procly injects into a Service of the Worktree: its Leases, its Derived \
                       variables, `PROCLY=1` and `PROCLY_SERVICE`, without starting it. Same as `procly env --json`."
    )]
    async fn env(
        &self,
        Parameters(arguments): Parameters<EnvArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.invoke(&context, &["env"], Vec::new(), vec![arguments.service], arguments.cwd)
            .await
    }

    #[tool(
        description = "Return the Repository, the current Worktree, its Services and its Jobs. Same as `procly \
                       status --json`."
    )]
    async fn status(
        &self,
        Parameters(arguments): Parameters<StatusArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let flags = if arguments.all == Some(true) {
            vec!["--all".to_owned()]
        } else {
            Vec::new()
        };
        self.invoke(&context, &["status"], flags, Vec::new(), arguments.cwd)
            .await
    }

    #[tool(
        description = "Make a fresh Worktree ready: copy the untracked files listed in `[worktree] copy` from the \
                       Main worktree when the Worktree lacks them, then run the `[worktree] setup` commands that \
                       have not succeeded yet. Same as `procly worktree init --json`."
    )]
    async fn worktree_init(
        &self,
        Parameters(arguments): Parameters<WorktreeInitArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let values = arguments
            .path
            .map(|path| path.to_string_lossy().into_owned())
            .into_iter()
            .collect();
        self.invoke(&context, &["worktree", "init"], Vec::new(), values, arguments.cwd)
            .await
    }

    #[tool(
        description = "Release a Worktree before it is removed: stop its Services and Jobs with their whole process \
                       trees, let go of its Compose services as `down` does and release its Leases, except those of \
                       a Pinned branch. Its Logical resources and its other data are kept, only the output \
                       directory of its Services, which holds their logs, is deleted once nothing of the Worktree \
                       runs any more. It also applies the Retention policy of the Isolated containers of the Worktrees already removed, which \
                       deletes a container and its volumes once its policy says so, and lists each policy applied. \
                       Releasing again returns `nothing to release`. Same as `procly worktree release --json`."
    )]
    async fn worktree_release(
        &self,
        Parameters(arguments): Parameters<WorktreeReleaseArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let values = arguments
            .path
            .map(|path| path.to_string_lossy().into_owned())
            .into_iter()
            .collect();
        self.invoke(&context, &["worktree", "release"], Vec::new(), values, arguments.cwd)
            .await
    }

    #[tool(
        description = "List the Orphans, what removed Worktrees left behind: Leases, Logical resources, Isolated \
                       containers and volumes, and output and setup directories. With `apply`, delete them all, \
                       going on after a failure, which is a tool error with exit code 6 carrying the report. Without \
                       it nothing is deleted. With `repository`, only the Orphans of the Repository holding `cwd`. \
                       Same as `procly gc --json`."
    )]
    async fn gc(
        &self,
        Parameters(arguments): Parameters<GcArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let flags = [(arguments.apply, "--apply"), (arguments.repository, "--repository")]
            .into_iter()
            .filter(|(given, _)| *given == Some(true))
            .map(|(_, flag)| flag.to_owned())
            .collect();
        self.invoke(&context, &["gc"], flags, Vec::new(), arguments.cwd).await
    }

    #[tool(
        description = "Check that Procly can work here and return every check with its result and the command that \
                       fixes a problem. Nothing is changed or run. A check that found a problem is a tool error with \
                       exit code 7 carrying the document. Same as `procly doctor --json`."
    )]
    async fn doctor(
        &self,
        Parameters(arguments): Parameters<DoctorArguments>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        self.invoke(&context, &["doctor"], Vec::new(), Vec::new(), arguments.cwd)
            .await
    }
}

#[expect(
    clippy::unused_async_trait_impl,
    reason = "the macro writes the async handler methods, the tools themselves await the command"
)]
#[tool_handler(router = self.tool_router)]
impl ServerHandler for McpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("procly", env!("CARGO_PKG_VERSION")))
            .with_instructions(self.instructions.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(services: &str) -> Vec<String> {
        [
            "Dev servers, queue workers and containers of this repository run under Procly, so that parallel worktrees \
             never start the same process twice or fight over a port.",
            "- Never start a dev server or `docker compose up` yourself. A hook blocks the known commands and names the \
             Procly command to run instead.",
            services,
            "- Start a service with `procly up <service>`.",
        ]
        .iter()
        .map(|line| (*line).to_owned())
        .collect()
    }

    #[test]
    fn without_a_rules_block_the_instructions_are_the_generic_ones() {
        assert_eq!(instructions(None), INSTRUCTIONS);
    }

    #[test]
    fn the_rules_block_comes_first_and_the_rule_fits_in_the_first_512_characters() {
        let text = instructions(Some(&rules("- The services of this repository: `web`.")));

        assert!(text.ends_with(INSTRUCTIONS), "{text}");
        let start: String = text.chars().take(512).collect();
        assert!(start.contains("Never start a dev server"), "{start}");
    }

    #[test]
    fn a_services_line_too_long_to_fit_is_left_out() {
        let names: Vec<String> = (0..400).map(|n| format!("`service-{n}`")).collect();
        let services = format!("- The services of this repository: {}.", names.join(", "));

        let text = instructions(Some(&rules(&services)));

        assert!(text.chars().count() <= MAX_INSTRUCTIONS);
        assert!(!text.contains("service-1"), "{text}");
        assert!(text.contains("Never start a dev server"), "{text}");
    }
}

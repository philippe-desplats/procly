//! `procly mcp`: the verbs of the Daemon as MCP tools over stdio (ADR 0009). Every test speaks real JSON-RPC to the
//! server and compares what a tool returns with what the CLI prints for the same request.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use common::{
    DEADLINE, Procly, assert_success, eventually, eventually_within, free_port, git, git_repository, git_worktree_add,
    stderr, stdout, test_server,
};
use serde_json::{Value, json};

/// How long a test waits for the server to answer a request, longer than the Jobs it waits for.
const ANSWER_DEADLINE: Duration = Duration::from_secs(30);

/// A `procly mcp` process and the JSON-RPC conversation with it.
struct McpServer {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    next_id: u64,
    /// The instructions the server gave in its answer to `initialize`, empty when it gave none.
    instructions: String,
}

impl McpServer {
    /// Starts `procly mcp` in `dir` and completes the MCP handshake.
    fn start_in(procly: &Procly, dir: &Path) -> Self {
        let mut command = procly.command();
        command.current_dir(dir);
        Self::start_command(command)
    }

    /// Starts `procly mcp` as `command` runs it, with the working directory and environment it carries.
    fn start_command(mut command: Command) -> Self {
        let mut child = command
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the procly binary runs");
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        let mut server = Self {
            child,
            stdin: Some(stdin),
            lines,
            next_id: 1,
            instructions: String::new(),
        };
        let initialized = server.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "procly-test", "version": "0" }
            }),
        );
        assert!(initialized.get("result").is_some(), "initialize failed: {initialized}");
        initialized["result"]["instructions"]
            .as_str()
            .unwrap_or_default()
            .clone_into(&mut server.instructions);
        server.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        server
    }

    fn start(procly: &Procly) -> Self {
        Self::start_in(procly, procly.scratch())
    }

    fn send(&mut self, message: &Value) {
        let stdin = self.stdin.as_mut().expect("the input of the server is open");
        writeln!(stdin, "{message}").expect("write to the server");
        stdin.flush().expect("flush to the server");
    }

    /// Sends a request and returns the whole JSON-RPC response, skipping the notifications before it.
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let mut message = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        message["params"] = params;
        self.send(&message);
        loop {
            let line = self
                .lines
                .recv_timeout(ANSWER_DEADLINE)
                .unwrap_or_else(|error| panic!("no answer to {method} ({error})"));
            let message: Value = serde_json::from_str(&line).unwrap_or_else(|error| {
                panic!("the server wrote something that is not JSON on stdout ({error}): {line:?}")
            });
            if message["id"] == json!(id) {
                return message;
            }
        }
    }

    /// Sends a call of the tool `name` without waiting for its answer, and returns the id of the request.
    fn start_call(&mut self, name: &str, arguments: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let mut params = json!({ "name": name });
        params["arguments"] = arguments;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params }));
        id
    }

    /// Tells the server that the client gave up on the request `id`.
    fn cancel(&mut self, id: u64) {
        self.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": id, "reason": "the test gave up" }
        }));
    }

    /// Every message the server writes within `duration`.
    fn messages_within(&self, duration: Duration) -> Vec<Value> {
        let deadline = Instant::now() + duration;
        let mut messages = Vec::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let Ok(line) = self.lines.recv_timeout(left) else {
                break;
            };
            messages.push(serde_json::from_str(&line).expect("the server writes JSON on stdout"));
        }
        messages
    }

    /// The `procly <verb>` processes that are children of the server.
    fn cli_children(&self, verb: &str) -> Vec<String> {
        let table = Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,command="])
            .output()
            .expect("ps runs");
        let own = self.child.id().to_string();
        String::from_utf8_lossy(&table.stdout)
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let (pid, parent) = (fields.next()?, fields.next()?);
                let command: Vec<&str> = fields.collect();
                (parent == own && command.contains(&verb)).then(|| format!("{pid} {}", command.join(" ")))
            })
            .collect()
    }

    /// The pids of the `procly <verb>` processes that are children of the server.
    fn cli_child_pids(&self, verb: &str) -> Vec<u32> {
        self.cli_children(verb)
            .iter()
            .filter_map(|child| child.split_whitespace().next()?.parse().ok())
            .collect()
    }

    /// Kills the server with SIGKILL, so that nothing of it runs any more, and reaps it.
    fn kill(&mut self) {
        self.child.kill().expect("kill the server");
        self.child.wait().expect("reap the server");
    }

    /// Calls the tool `name` and returns its `result`.
    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let mut params = json!({ "name": name });
        params["arguments"] = arguments;
        let response = self.request("tools/call", params);
        assert!(response.get("error").is_none(), "{name} was refused: {response}");
        response["result"].clone()
    }

    /// The text of the tool `name` when it succeeds, the one block of text it returns.
    fn text(&mut self, name: &str, arguments: Value) -> String {
        let result = self.call(name, arguments);
        assert_ne!(result["isError"], json!(true), "{name} failed: {result}");
        text_of(&result)
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The text of the one content block of a tool result.
fn text_of(result: &Value) -> String {
    let content = result["content"].as_array().expect("the result has content");
    assert!(!content.is_empty(), "no content in {result}");
    assert_eq!(content[0]["type"], json!("text"), "{result}");
    content[0]["text"].as_str().expect("the block holds text").to_owned()
}

/// The document a verb printed, which a tool returns as its text, or in `structuredContent` when the verb exited with
/// a code, as `doctor` does when it found a problem.
fn document_of(result: &Value) -> String {
    if result["isError"] == json!(true) {
        result["structuredContent"]["stdout"]
            .as_str()
            .expect("the document of the verb")
            .to_owned()
    } else {
        text_of(result)
    }
}

/// A `procly.toml` declaring `name` as a test server leasing the port it declares.
fn server_service(name: &str) -> String {
    format!(
        "[services.{name}]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {} }}\n",
        test_server().display(),
        free_port()
    )
}

/// A Repository whose Main worktree holds `config` as `procly.toml`, with a second Worktree checked out from it.
fn repository_with_worktree(procly: &Procly, config: &str) -> (PathBuf, PathBuf) {
    let main = git_repository(procly.scratch(), "app");
    fs::write(main.join("procly.toml"), config).expect("write procly.toml");
    git(&main, &["add", "procly.toml"]);
    git(&main, &["commit", "--quiet", "--message", "declare the services"]);
    let worktree = git_worktree_add(&main, "feature");
    (main, worktree)
}

#[test]
fn the_server_exposes_the_verbs_of_the_daemon_as_tools_and_nothing_else() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);

    let response = server.request("tools/list", json!({}));

    let tools = response["result"]["tools"].as_array().expect("a list of tools");
    let names: BTreeSet<&str> = tools
        .iter()
        .map(|tool| tool["name"].as_str().expect("a name"))
        .collect();
    let expected = [
        "run",
        "wait",
        "logs",
        "up",
        "down",
        "env",
        "status",
        "worktree_init",
        "worktree_release",
        "gc",
        "doctor",
    ];
    assert_eq!(names, expected.into_iter().collect::<BTreeSet<_>>());
    // A Restart replays the environment of a shell, an agent runs `up` from its own (ADR 0014).
    assert!(!names.contains("restart"));
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], json!("object"), "{tool}");
        assert!(
            tool["inputSchema"]["properties"].get("cwd").is_some(),
            "{} takes no working directory",
            tool["name"]
        );
    }
}

#[test]
fn the_argument_schemas_mirror_the_arguments_of_the_cli() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);

    let response = server.request("tools/list", json!({}));

    let tools = response["result"]["tools"].as_array().expect("a list of tools");
    let properties = |tool: &str, required: bool| -> BTreeSet<String> {
        let schema = &tools
            .iter()
            .find(|candidate| candidate["name"] == json!(tool))
            .expect(tool)["inputSchema"];
        let key = if required { "required" } else { "properties" };
        match &schema[key] {
            Value::Object(map) => map.keys().cloned().collect(),
            Value::Array(items) => items
                .iter()
                .map(|item| item.as_str().expect("a name").to_owned())
                .collect(),
            _ => BTreeSet::new(),
        }
    };
    let set = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<BTreeSet<_>>();
    assert_eq!(properties("run", false), set(&["command", "timeout", "cwd"]));
    assert_eq!(properties("run", true), set(&["command"]));
    assert_eq!(properties("wait", true), set(&["job"]));
    assert_eq!(properties("logs", true), set(&["job_or_service"]));
    assert_eq!(properties("up", false), set(&["service", "gitignore", "cwd"]));
    assert_eq!(properties("up", true), set(&[]));
    assert_eq!(properties("down", false), set(&["service", "cwd"]));
    assert_eq!(properties("env", true), set(&["service"]));
    assert_eq!(properties("status", false), set(&["all", "cwd"]));
    assert_eq!(properties("worktree_init", false), set(&["path", "cwd"]));
    assert_eq!(properties("worktree_release", false), set(&["path", "cwd"]));
    assert_eq!(properties("gc", false), set(&["apply", "cwd", "repository"]));
    assert_eq!(properties("gc", true), set(&[]));
    assert_eq!(properties("doctor", false), set(&["cwd"]));
}

#[test]
fn a_verb_that_is_not_exposed_is_refused() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);

    for name in ["init", "unit", "guard", "agent", "off", "on", "eject", "worktree_hooks"] {
        let response = server.request("tools/call", json!({ "name": name, "arguments": {} }));
        let refused = response.get("error").is_some() || response["result"]["isError"] == json!(true);
        assert!(refused, "{name} was served: {response}");
    }
}

#[test]
fn status_returns_the_status_json_of_the_cli() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);

    let tool = server.text("status", json!({}));

    let cli = procly.procly(&["status", "--json"]);
    assert_success(&cli);
    assert_eq!(tool, stdout(&cli));
}

#[test]
fn status_lists_a_declared_service_that_never_ran_as_the_cli_does() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    fs::write(main.join("procly.toml"), "[services.api]\nrun = \"true\"\n").expect("write procly.toml");
    let mut server = McpServer::start_in(&procly, &main);

    let tool = server.text("status", json!({}));

    let document: Value = serde_json::from_str(&tool).expect("a JSON document");
    let services = &document["repositories"][0]["worktrees"][0]["services"];
    assert_eq!(services[0]["service"], "api", "{tool}");
    assert_eq!(services[0]["state"], "stopped", "{tool}");
    let cli = procly.procly_in(&main, &["status", "--json"]);
    assert_eq!(tool, stdout(&cli));
}

#[test]
fn procly_mcp_starts_the_daemon_on_demand() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);
    assert!(
        !procly.state_dir().join("daemon.pid").exists(),
        "the server started the Daemon before any tool call"
    );

    server.text("status", json!({}));

    assert!(
        procly.state_dir().join("daemon.pid").exists(),
        "the tool call did not start the Daemon"
    );
}

#[test]
fn run_returns_the_run_json_of_the_cli() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);

    let started = procly.procly(&["run", "--json", "sleep 30"]);
    assert_success(&started);
    let reused = server.text("run", json!({ "command": "sleep 30" }));

    let cli = procly.procly(&["run", "--json", "sleep 30"]);
    assert_eq!(reused, stdout(&cli));
    assert!(reused.contains("\"outcome\":\"reused\""), "{reused}");
}

#[test]
fn an_argument_that_starts_with_a_dash_is_a_value_not_a_flag() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);

    let started = server.text("run", json!({ "command": "-version" }));
    let unknown = server.call("env", json!({ "service": "-web" }));

    assert!(started.contains("\"started\""), "{started}");
    // A usage error would exit with 2, a Service that is not declared with 125.
    assert_eq!(unknown["structuredContent"]["exit_code"], json!(125), "{unknown}");
}

#[test]
fn run_takes_the_timeout_of_the_cli_and_wait_reports_the_timeout_as_a_tool_error() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);
    let job = serde_json::from_str::<Value>(&server.text("run", json!({ "command": "sleep 60", "timeout": "1s" })))
        .expect("run prints a document")["job"]
        .as_str()
        .expect("a job")
        .to_owned();

    let result = server.call("wait", json!({ "job": job }));

    let cli = procly.procly(&["wait", "--json", &job]);
    assert_eq!(cli.status.code(), Some(124));
    assert_eq!(result["isError"], json!(true), "{result}");
    assert_eq!(result["structuredContent"]["exit_code"], json!(124), "{result}");
    assert_eq!(result["structuredContent"]["stderr"], json!(stderr(&cli)), "{result}");
    assert!(text_of(&result).contains("124"), "{result}");
    assert!(text_of(&result).contains("timed out after 1s"), "{result}");
}

#[test]
fn wait_and_logs_return_their_result_in_one_response() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);
    let job = procly.run(&["echo hello; echo world"]);

    let waited = server.text("wait", json!({ "job": job }));
    let logged = server.text("logs", json!({ "job_or_service": job }));

    let cli_wait = procly.procly(&["wait", "--json", &job]);
    let cli_logs = procly.procly(&["logs", "--json", &job]);
    assert_eq!(waited, stdout(&cli_wait));
    assert_eq!(logged, stdout(&cli_logs));
    assert!(waited.contains("hello\\nworld\\n"), "{waited}");
}

#[test]
fn a_job_that_exits_with_a_code_is_a_tool_error_carrying_that_code_and_the_document() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);
    let job = procly.run(&["echo before; exit 3"]);

    let result = server.call("wait", json!({ "job": job }));

    let cli = procly.procly(&["wait", "--json", &job]);
    assert_eq!(result["isError"], json!(true), "{result}");
    assert_eq!(result["structuredContent"]["exit_code"], json!(3), "{result}");
    assert_eq!(result["structuredContent"]["stdout"], json!(stdout(&cli)), "{result}");
}

#[test]
fn a_failing_verb_returns_a_tool_error_with_its_exit_code_and_its_stderr() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);

    let result = server.call("logs", json!({ "job_or_service": "nothing-by-that-name" }));

    let cli = procly.procly(&["logs", "--json", "nothing-by-that-name"]);
    assert_eq!(cli.status.code(), Some(125));
    assert_eq!(result["isError"], json!(true), "{result}");
    assert_eq!(result["structuredContent"]["exit_code"], json!(125), "{result}");
    assert_eq!(result["structuredContent"]["stderr"], json!(stderr(&cli)), "{result}");
    assert!(text_of(&result).contains(stderr(&cli).trim()), "{result}");
}

#[test]
fn env_up_and_down_return_the_json_of_the_cli() {
    let procly = Procly::new();
    let (main, _) = repository_with_worktree(&procly, &server_service("web"));
    let mut server = McpServer::start_in(&procly, &main);
    let cli = |args: &[&str]| {
        let output = procly.procly_in(&main, args);
        assert_success(&output);
        stdout(&output)
    };

    assert_eq!(
        server.text("env", json!({ "service": "web" })),
        cli(&["env", "--json", "web"])
    );

    let started = server.text("up", json!({ "service": "web" }));
    assert!(started.contains("\"started\""), "{started}");
    let reused = server.text("up", json!({ "service": "web" }));
    assert!(reused.contains("\"reused\""), "{reused}");
    assert_eq!(reused, cli(&["up", "--json", "web"]));

    // Stopped by the tool, then started and stopped by the CLI: the 2 documents tell the same stop.
    let stopped = server.text("down", json!({ "service": "web" }));
    cli(&["up", "--json", "web"]);
    assert_eq!(stopped, cli(&["down", "--json", "web"]));
}

#[test]
fn a_tool_runs_in_the_working_directory_it_is_given_or_in_the_one_the_server_started_in() {
    let procly = Procly::new();
    let (main, worktree) = repository_with_worktree(&procly, &server_service("web"));
    let mut server = McpServer::start_in(&procly, &main);

    let default = server.text("env", json!({ "service": "web" }));
    let given = server.text("env", json!({ "service": "web", "cwd": worktree }));

    let cli_main = procly.procly_in(&main, &["env", "--json", "web"]);
    let cli_worktree = procly.procly_in(&worktree, &["env", "--json", "web"]);
    assert_eq!(default, stdout(&cli_main));
    assert_eq!(given, stdout(&cli_worktree));
    assert_ne!(default, given, "the 2 Worktrees must not answer alike");
}

#[test]
fn worktree_init_returns_the_json_of_the_cli() {
    let procly = Procly::new();
    let (main, worktree) = repository_with_worktree(&procly, "[worktree]\ncopy = ['.env']\n");
    fs::write(main.join(".env"), "SECRET=1\n").expect("write the env file");
    let mut server = McpServer::start_in(&procly, &main);

    let first = server.text("worktree_init", json!({ "cwd": worktree }));
    let again = server.text("worktree_init", json!({ "path": worktree }));

    assert!(first.contains(".env"), "{first}");
    assert_eq!(fs::read_to_string(worktree.join(".env")).unwrap(), "SECRET=1\n");
    let cli = procly.procly_in(&worktree, &["worktree", "init", "--json"]);
    assert_success(&cli);
    assert_eq!(again, stdout(&cli));
}

/// A Repository with a Worktree `app-feature` whose Service `web` runs, and the Worktree itself.
fn running_worktree(procly: &Procly) -> (PathBuf, PathBuf) {
    procly.narrow_range();
    let (main, worktree) = repository_with_worktree(procly, &server_service("web"));
    assert_success(&procly.procly_in(&worktree, &["up", "web"]));
    (main, worktree)
}

#[test]
fn worktree_release_returns_the_json_of_the_cli() {
    let procly = Procly::new();
    let (main, worktree) = running_worktree(&procly);
    let mut server = McpServer::start_in(&procly, &main);

    // Released by the tool, then started and released by the CLI: the 2 documents tell the same release.
    let released = server.text("worktree_release", json!({ "cwd": worktree }));
    assert!(released.contains("web"), "{released}");
    assert_success(&procly.procly_in(&worktree, &["up", "web"]));
    let cli = procly.procly_in(&worktree, &["worktree", "release", "--json"]);
    assert_success(&cli);
    assert_eq!(released, stdout(&cli));

    // Nothing is left to release, from the Worktree the server was not started in and by its path.
    let again = server.text("worktree_release", json!({ "path": worktree }));
    let cli = procly.procly_in(&worktree, &["worktree", "release", "--json"]);
    assert_eq!(again, stdout(&cli));
}

#[test]
fn gc_lists_the_orphans_and_deletes_them_only_with_apply() {
    let procly = Procly::new();
    let (main, worktree) = running_worktree(&procly);
    assert_success(&procly.procly_in(&worktree, &["down", "web"]));
    git(&main, &["worktree", "remove", "--force", &worktree.to_string_lossy()]);
    let mut server = McpServer::start_in(&procly, &main);

    let listed = server.text("gc", json!({}));

    let cli = procly.procly_in(&main, &["gc", "--json"]);
    assert_success(&cli);
    assert_eq!(listed, stdout(&cli));
    assert!(listed.contains("\"applied\":false"), "{listed}");
    assert!(listed.contains("\"kind\":\"lease\""), "{listed}");
    let still_listed = server.text("gc", json!({ "apply": false }));
    assert_eq!(still_listed, listed);

    let applied = server.text("gc", json!({ "apply": true }));

    assert!(applied.contains("\"applied\":true"), "{applied}");
    let after = procly.procly_in(&main, &["gc", "--json"]);
    assert_success(&after);
    assert!(stdout(&after).contains("\"orphans\":[]"), "{}", stdout(&after));
}

#[test]
fn gc_with_repository_is_procly_gc_repository() {
    let procly = Procly::new();
    let (main, worktree) = running_worktree(&procly);
    assert_success(&procly.procly_in(&worktree, &["down", "web"]));
    git(&main, &["worktree", "remove", "--force", &worktree.to_string_lossy()]);
    let mut server = McpServer::start_in(&procly, &main);

    let listed = server.text("gc", json!({ "repository": true }));

    let cli = procly.procly_in(&main, &["gc", "--repository", "--json"]);
    assert_success(&cli);
    assert_eq!(listed, stdout(&cli));
    assert!(listed.contains("\"kind\":\"lease\""), "{listed}");

    let outside = server.call("gc", json!({ "repository": true, "cwd": procly.scratch() }));
    assert_eq!(outside["isError"], json!(true), "{outside}");
    assert_eq!(outside["structuredContent"]["exit_code"], json!(125), "{outside}");
}

#[test]
fn gc_apply_that_fails_to_delete_is_a_tool_error_with_exit_code_6() {
    let procly = Procly::new();
    let (main, worktree) = running_worktree(&procly);
    assert_success(&procly.procly_in(&worktree, &["down", "web"]));
    git(&main, &["worktree", "remove", "--force", &worktree.to_string_lossy()]);
    // The output directory cannot be taken out of a directory the Daemon may not write.
    let outputs = procly.state_dir().join("output");
    fs::set_permissions(&outputs, fs::Permissions::from_mode(0o500)).expect("make the output directory read-only");
    let mut server = McpServer::start_in(&procly, &main);

    let result = server.call("gc", json!({ "apply": true }));

    fs::set_permissions(&outputs, fs::Permissions::from_mode(0o700)).expect("make the output directory writable");
    assert_eq!(result["isError"], json!(true), "{result}");
    assert_eq!(result["structuredContent"]["exit_code"], json!(6), "{result}");
    assert!(
        result["structuredContent"]["stdout"]
            .as_str()
            .is_some_and(|document| document.contains("\"applied\":true")),
        "{result}"
    );
}

/// `procly` in `dir` with a home directory of its own and a fake `docker` first in the `PATH`, which has the Compose
/// plugin when `compose` is true. Nothing of the developer's machine takes part in what `doctor` checks.
fn doctor_command(procly: &Procly, dir: &Path, compose: bool) -> Command {
    let (home, bin) = (procly.scratch().join("home"), procly.scratch().join("bin"));
    fs::create_dir_all(&home).expect("create the home directory");
    fs::create_dir_all(&bin).expect("create the fake tools directory");
    let docker = bin.join("docker");
    let script = if compose {
        "#!/bin/sh\necho 'Docker Compose version v2.29.1'\n"
    } else {
        "#!/bin/sh\necho \"docker: 'compose' is not a docker command.\" >&2\nexit 1\n"
    };
    fs::write(&docker, script).expect("write the fake docker");
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o755)).expect("make it executable");
    let mut command = procly.command();
    command
        .current_dir(dir)
        .env("HOME", &home)
        .env_remove("XDG_CONFIG_HOME")
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()),
        );
    command
}

#[test]
fn doctor_that_finds_a_problem_is_a_tool_error_with_exit_code_7_and_the_document_of_the_cli() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let mut server = McpServer::start_command(doctor_command(&procly, &main, false));

    let result = server.call("doctor", json!({}));

    let mut cli = doctor_command(&procly, &main, false);
    let cli = cli.args(["doctor", "--json"]).output().expect("the procly binary runs");
    assert_eq!(cli.status.code(), Some(7), "{}", stderr(&cli));
    assert_eq!(result["isError"], json!(true), "{result}");
    assert_eq!(result["structuredContent"]["exit_code"], json!(7), "{result}");
    assert_eq!(result["structuredContent"]["stdout"], json!(stdout(&cli)), "{result}");
    assert!(stdout(&cli).contains("docker compose"), "{}", stdout(&cli));
}

#[test]
fn doctor_returns_the_json_of_the_cli_and_never_accepts_agent() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let mut server = McpServer::start_command(doctor_command(&procly, &main, true));

    let result = server.call("doctor", json!({}));

    let mut cli = doctor_command(&procly, &main, true);
    let cli = cli.args(["doctor", "--json"]).output().expect("the procly binary runs");
    assert_eq!(document_of(&result), stdout(&cli));
    let given = server.call("doctor", json!({ "cwd": main }));
    assert_eq!(document_of(&given), stdout(&cli));

    let response = server.request(
        "tools/call",
        json!({ "name": "doctor", "arguments": { "agent": "claude" } }),
    );
    assert_eq!(response["result"]["isError"], json!(true), "{response}");
    let message = response["result"]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(
        message.contains("unknown field `agent`"),
        "doctor must refuse agent as an unknown field: {response}"
    );
    let tools = server.request("tools/list", json!({}));
    let doctor = tools["result"]["tools"]
        .as_array()
        .expect("a list of tools")
        .iter()
        .find(|tool| tool["name"] == json!("doctor"))
        .expect("doctor is exposed")
        .clone();
    assert!(doctor["inputSchema"]["properties"].get("agent").is_none(), "{doctor}");
}

#[test]
fn the_server_ends_when_the_client_closes_its_input() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);
    server.text("status", json!({}));

    server.stdin = None;

    let deadline = std::time::Instant::now() + DEADLINE;
    loop {
        if server.child.try_wait().expect("poll the server").is_some() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the server outlived its client");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How long a cancelled call may take to stop its command.
const CANCEL_DEADLINE: Duration = Duration::from_secs(1);

#[test]
fn a_cancelled_wait_stops_its_command_and_gets_no_answer_while_the_job_goes_on() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);
    let job = procly.run(&["sleep 4"]);

    let waiting = server.start_call("wait", json!({ "job": job }));
    eventually("the command of the call to run", || {
        !server.cli_children("wait").is_empty()
    });
    server.cancel(waiting);

    eventually_within(
        CANCEL_DEADLINE,
        "the command of the cancelled call to stop",
        || server.cli_children("wait").is_empty(),
        || format!("still running: {:?}", server.cli_children("wait")),
    );
    let messages = server.messages_within(Duration::from_millis(500));
    assert!(
        messages.iter().all(|message| message["id"] != json!(waiting)),
        "the cancelled request was answered: {messages:?}"
    );

    // Only the client side was cancelled: the Job ends on its own and reports its end as it always does.
    let waited = procly.procly(&["wait", "--json", &job]);
    assert_success(&waited);
    assert!(stdout(&waited).contains("\"exit_code\":0"), "{}", stdout(&waited));
    assert!(server.text("status", json!({})).contains(&job));
}

/// Ends the process group led by the pid in `0` when the test ends, passed or failed.
struct ReapGroup(nix::unistd::Pid);

impl Drop for ReapGroup {
    fn drop(&mut self) {
        let _ = nix::sys::signal::killpg(self.0, nix::sys::signal::Signal::SIGKILL);
    }
}

#[test]
fn up_returns_the_doubt_about_a_service_kept_without_a_process_list_in_the_document_it_returns() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (port, dir) = (free_port(), procly.scratch());
    let (leader, listener, listing) = (dir.join("leader"), dir.join("listener"), dir.join("listing"));
    fs::create_dir(&listing).expect("create the listing directory");
    // The leader only sleeps, the listener is a task in a group of its own: the form of `turbo run dev`.
    fs::write(
        main.join("procly.toml"),
        format!(
            "[services.web]\nrun = '''echo $$ > {leader}; perl -e 'setpgrp(0,0); exec @ARGV' {server} --port {port} & \
             echo $! > {listener}; exec sleep 600'''\nports = {{ http = {port} }}\nhealth = {{ timeout = '5s' }}\n",
            leader = leader.display(),
            listener = listener.display(),
            server = test_server().display()
        ),
    )
    .expect("write procly.toml");
    let cli = |args: &[&str]| {
        procly
            .command()
            .current_dir(&main)
            .env("PROCLY_TEST_LISTING", &listing)
            .args(args)
            .output()
            .expect("the procly binary runs")
    };
    assert_success(&cli(&["up", "web"]));
    let _reap = [
        ReapGroup(common::read_pid(&leader)),
        ReapGroup(common::read_pid(&listener)),
    ];
    // The Daemon that finds the Service running cannot list the processes, and keeps it as it was.
    procly.kill_daemon();
    fs::write(listing.join("refuse"), "").expect("refuse the listing");
    assert_success(&cli(&["status"]));
    let mut server = McpServer::start_in(&procly, &main);

    let result = server.call("up", json!({ "service": "web" }));

    assert_ne!(result["isError"], json!(true), "{result}");
    let document: Value = serde_json::from_str(&text_of(&result)).expect("the document of up");
    assert_eq!(document["services"][0]["outcome"], json!("reused"), "{document}");
    assert!(
        document["services"][0]["warnings"][0]
            .as_str()
            .is_some_and(|text| text.contains("cannot tell that web is what listens on port")),
        "an agent that calls the tool was not told the Daemon cannot tell what answers: {document}"
    );
}

#[test]
fn a_cancelled_up_stops_its_command_and_stops_no_service() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let starts = procly.scratch().join("starts");
    let health = "[services.web.health]\ntimeout = '1m'\n";
    fs::write(
        main.join("procly.toml"),
        format!(
            "[services.web]\nrun = 'echo $$ >> {}; exec sleep 60'\nports = {{ http = {} }}\n{health}",
            starts.display(),
            free_port()
        ),
    )
    .expect("write procly.toml");
    let mut server = McpServer::start_in(&procly, &main);

    let starting = server.start_call("up", json!({ "service": "web" }));
    eventually("the Service to start", || starts.exists());
    eventually("the command of the call to run", || {
        !server.cli_children("up").is_empty()
    });
    server.cancel(starting);

    eventually_within(
        CANCEL_DEADLINE,
        "the command of the cancelled call to stop",
        || server.cli_children("up").is_empty(),
        || format!("still running: {:?}", server.cli_children("up")),
    );
    let messages = server.messages_within(Duration::from_millis(500));
    assert!(
        messages.iter().all(|message| message["id"] != json!(starting)),
        "the cancelled request was answered: {messages:?}"
    );

    // The Daemon started the Service and goes on with it, `down` still finds it and stops it.
    let pid = common::read_pid(&starts);
    assert!(common::is_alive(pid), "the Service was stopped with the call");
    let down = procly.procly_in(&main, &["down", "web", "--json"]);
    assert_success(&down);
    common::wait_until_gone(pid);
}

#[test]
fn a_cancellation_for_an_unknown_or_answered_request_changes_nothing() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);
    let job = procly.run(&["echo done"]);
    let waited = server.text("wait", json!({ "job": job }));
    let answered = server.next_id - 1;

    server.cancel(9999);
    server.cancel(answered);

    assert_eq!(server.messages_within(Duration::from_millis(300)), Vec::<Value>::new());
    assert_eq!(server.text("wait", json!({ "job": job })), waited);
}

/// How long a command may outlive the `procly mcp` that started it.
const ORPHAN_DEADLINE: Duration = Duration::from_secs(1);

/// Whether the process `pid` still runs. A zombie is gone, whoever has yet to reap it.
fn is_running(pid: u32) -> bool {
    let table = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps runs");
    let state = String::from_utf8_lossy(&table.stdout);
    !state.trim().is_empty() && !state.trim_start().starts_with('Z')
}

/// Calls `wait` on `job` and returns the pids of the command it runs, once it runs.
fn start_waiting(server: &mut McpServer, job: &str) -> Vec<u32> {
    server.start_call("wait", json!({ "job": job }));
    eventually("the command of the call to run", || {
        !server.cli_children("wait").is_empty()
    });
    server.cli_child_pids("wait")
}

fn assert_commands_stop(commands: &[u32]) {
    eventually_within(
        ORPHAN_DEADLINE,
        "the commands of the killed server to stop",
        || commands.iter().all(|pid| !is_running(*pid)),
        || {
            format!(
                "still running: {:?}",
                commands.iter().filter(|pid| is_running(**pid)).collect::<Vec<_>>()
            )
        },
    );
}

#[test]
fn a_killed_server_leaves_no_command_running_while_the_job_goes_on() {
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);
    let job = procly.run(&["sleep 5"]);
    let commands = start_waiting(&mut server, &job);

    server.kill();

    assert_commands_stop(&commands);
    // Only the client side went away: the Job ends on its own and reports its end as it always does.
    let waited = procly.procly(&["wait", "--json", &job]);
    assert_success(&waited);
    assert!(stdout(&waited).contains("\"exit_code\":0"), "{}", stdout(&waited));
}

/// One end of a pipe held by a process.
struct PipeEnd {
    fd: u32,
    /// What both ends of the pipe have in common: the inode on Linux, the pair of kernel addresses of the 2 ends on
    /// macOS.
    pipe: String,
    /// What tells this end from the other one: the descriptor number on Linux, where 2 descriptors of one process are 2
    /// ends, the address of the end on macOS, where a duplicated descriptor is the same end.
    end: String,
}

/// One descriptor in the output of `lsof -F ftdn`.
struct LsofRecord {
    fd: u32,
    is_pipe: bool,
    /// The address of the end this descriptor is.
    own: String,
    /// The address of the other end.
    peer: String,
}

/// The pipes the process `pid` holds open, or `None` where this machine has no way to list them.
fn pipe_ends(pid: i32) -> Option<Vec<PipeEnd>> {
    if cfg!(target_os = "linux") {
        let held = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
        let ends = held
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let fd = entry.file_name().to_str()?.parse().ok()?;
                let target = fs::read_link(entry.path()).ok()?.to_string_lossy().into_owned();
                target.starts_with("pipe:").then(|| PipeEnd {
                    fd,
                    pipe: target,
                    end: fd.to_string(),
                })
            })
            .collect();
        return Some(ends);
    }
    // One record per descriptor: `f` the descriptor, `t` its type, `d` the address of the pipe end and `n` the address
    // of the other end, as `->0x...`.
    let listing = Command::new("lsof")
        .args(["-n", "-P", "-a", "-p", &pid.to_string(), "-F", "ftdn"])
        .output()
        .ok()?;
    if !listing.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&listing.stdout);
    let mut ends = Vec::new();
    let mut record: Option<LsofRecord> = None;
    // The sentinel line closes the last record.
    for line in text.lines().chain(std::iter::once("f")) {
        let Some((tag, value)) = line.split_at_checked(1) else {
            continue;
        };
        match (tag, record.as_mut()) {
            ("f", _) => {
                if let Some(done) = record.take().filter(|done| done.is_pipe) {
                    // Without its own address, the 2 ends of a pipe cannot be told from those of another.
                    if done.own.is_empty() {
                        return None;
                    }
                    let mut both = [done.own.as_str(), done.peer.as_str()];
                    both.sort_unstable();
                    ends.push(PipeEnd {
                        fd: done.fd,
                        pipe: both.join("|"),
                        end: done.own,
                    });
                }
                record = value.parse().ok().map(|fd| LsofRecord {
                    fd,
                    is_pipe: false,
                    own: String::new(),
                    peer: String::new(),
                });
            }
            ("t", Some(open)) => open.is_pipe = value == "PIPE",
            ("d", Some(open)) => open.own = value.into(),
            ("n", Some(open)) => open.peer = value.trim_start_matches("->").into(),
            _ => {}
        }
    }
    Some(ends)
}

/// The distinct ends of each pipe in `held`.
fn ends_by_pipe(held: &[PipeEnd]) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut by_pipe: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for end in held {
        by_pipe.entry(&end.pipe).or_default().insert(&end.end);
    }
    by_pipe
}

/// The identity of the lifeline pipe of the server `server`, as seen from its command `command`: the pipe whose 2 ends
/// the server holds and whose read end alone the command holds, beyond its standard streams. A pipe that a concurrent
/// test leaked into the server is held with both of its ends by the server and by every one of its commands, so it is
/// not in it, and neither is a pipe of anything else.
fn lifeline_pipes(server: i32, command: i32) -> Option<BTreeSet<String>> {
    let held_by_server = pipe_ends(server)?;
    let held_by_command: Vec<PipeEnd> = pipe_ends(command)?.into_iter().filter(|end| end.fd > 2).collect();
    let server_ends = ends_by_pipe(&held_by_server);
    let pipes = ends_by_pipe(&held_by_command)
        .into_iter()
        .filter(|(pipe, ends)| ends.len() == 1 && server_ends.get(pipe).is_some_and(|held| held.len() >= 2))
        .map(|(pipe, _)| pipe.to_owned())
        .collect();
    Some(pipes)
}

/// A Daemon with a Job of `sleep 30` running in it, and the pid of the Daemon.
fn daemon_pid(procly: &Procly) -> i32 {
    common::read_pid(&procly.state_dir().join("daemon.pid")).as_raw()
}

#[test]
fn a_daemon_started_by_a_command_of_the_server_outlives_it_and_holds_no_end_of_its_pipe() {
    // The Daemon of this one is started by the first command of the server, the `run` of a Job.
    let procly = Procly::new();
    let mut server = McpServer::start(&procly);
    assert!(!procly.state_dir().join("daemon.pid").exists());
    let started = server.text("run", json!({ "command": "sleep 30" }));
    let job = serde_json::from_str::<Value>(&started).expect("run prints a document")["job"]
        .as_str()
        .expect("a job")
        .to_owned();
    let daemon = daemon_pid(&procly);
    let commands = start_waiting(&mut server, &job);

    // The pipe is told apart while the server and its command both run, then looked for in the Daemon.
    let lifeline = lifeline_pipes(
        server.child.id().try_into().expect("a pid fits an i32"),
        commands[0].try_into().expect("a pid fits an i32"),
    );
    let held_by_daemon = pipe_ends(daemon);
    match (lifeline, held_by_daemon) {
        (Some(lifeline), Some(held)) => {
            assert!(!lifeline.is_empty(), "the lifeline pipe of the server was not found");
            let leaked: Vec<u32> = held
                .iter()
                .filter(|end| lifeline.contains(&end.pipe))
                .map(|end| end.fd)
                .collect();
            assert_eq!(
                leaked,
                Vec::<u32>::new(),
                "the Daemon inherited an end of the pipe of the server"
            );
        }
        _ => eprintln!("skipped: this machine cannot list the pipes of a process"),
    }

    server.kill();

    assert_commands_stop(&commands);
    assert!(
        common::is_alive(nix::unistd::Pid::from_raw(daemon)),
        "the Daemon went with the server"
    );
    assert!(procly.procly(&["status", "--json"]).status.success());
    assert!(stdout(&procly.procly(&["status", "--json"])).contains(&job));
}

#[test]
fn a_lifeline_naming_a_descriptor_that_is_not_open_or_not_a_pipe_is_ignored() {
    let procly = Procly::new();
    let plain = procly.procly(&["status", "--json"]);
    assert_success(&plain);

    for named in ["999", "-1", "not-a-number", "", "0", "1", "2"] {
        let output = procly
            .command()
            .env("PROCLY_LIFELINE_FD", named)
            .args(["status", "--json"])
            .output()
            .expect("the procly binary runs");
        assert_success(&output);
        assert_eq!(stdout(&output), stdout(&plain), "with the lifeline naming {named:?}");
    }
}

/// A Repository whose `worktree init` runs the script at the returned path through `bash`, and its Worktree. The script
/// is written by the caller. The Daemon runs it as a Job with the environment of the `procly worktree init` that asked,
/// itself a command of the server.
fn worktree_whose_setup_runs(procly: &Procly) -> (PathBuf, PathBuf, PathBuf) {
    let script = procly.scratch().join("setup.sh");
    let config = format!("[worktree]\nsetup = ['bash {}']\n", script.display());
    let (main, worktree) = repository_with_worktree(procly, &config);
    (main, worktree, script)
}

#[test]
fn a_process_started_by_a_command_of_the_server_does_not_see_the_lifeline() {
    let procly = Procly::new();
    let (main, worktree, script) = worktree_whose_setup_runs(&procly);
    let seen = procly.scratch().join("seen.env");
    fs::write(
        &script,
        format!(
            "env > '{seen}'\n'{procly_bin}' status --json > /dev/null || exit 1\n",
            seen = seen.display(),
            procly_bin = env!("CARGO_BIN_EXE_procly")
        ),
    )
    .expect("write the setup script");
    let mut server = McpServer::start_in(&procly, &main);

    server.text("worktree_init", json!({ "cwd": worktree }));

    let environment = fs::read_to_string(&seen).expect("the setup command ran");
    assert!(
        environment.contains("PROCLY_STATE_DIR="),
        "the setup command did not record its environment"
    );
    assert!(
        !environment.contains("PROCLY_LIFELINE_FD"),
        "the setup command of a command of the server saw the lifeline"
    );
}

#[test]
fn a_process_started_by_a_command_of_the_server_is_not_stopped_by_an_unrelated_pipe() {
    let procly = Procly::new();
    let (main, worktree, script) = worktree_whose_setup_runs(&procly);
    let mut server = McpServer::start_in(&procly, &main);
    // Started last and long enough that it still runs when the script gets to wait for it, however slow the machine:
    // had it ended by then, `wait` would return 0 even without the fix.
    let job = procly.run(&["sleep 10"]);
    let outcome = procly.scratch().join("wait.exit");
    // Opens a pipe of its own on the very descriptor the variable names, where there is one, and closes its write end
    // at once. `procly wait` then inherits a pipe that is at end of file, and must not take it for a lifeline.
    fs::write(
        &script,
        format!(
            "fifo='{fifo}'\n\
             mkfifo \"$fifo\"\n\
             (: > \"$fifo\") &\n\
             eval \"exec ${{PROCLY_LIFELINE_FD:-9}}< \\\"$fifo\\\"\"\n\
             '{procly_bin}' wait --json '{job}' > /dev/null\n\
             echo $? > '{outcome}'\n",
            fifo = procly.scratch().join("unrelated.fifo").display(),
            procly_bin = env!("CARGO_BIN_EXE_procly"),
            outcome = outcome.display(),
        ),
    )
    .expect("write the setup script");

    server.text("worktree_init", json!({ "cwd": worktree }));

    assert_eq!(
        fs::read_to_string(&outcome)
            .expect("the setup command ran to its end")
            .trim(),
        "0",
        "`procly wait` was stopped by a pipe that is not the lifeline"
    );
}

#[test]
fn the_instructions_name_the_services_of_the_worktree_the_server_starts_in() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    fs::write(
        main.join("procly.local.toml"),
        "[services.web]\nrun = \"npm run dev\"\n",
    )
    .expect("write the config");

    let server = McpServer::start_in(&procly, &main);

    assert!(
        server.instructions.contains("Never start a dev server"),
        "{}",
        server.instructions
    );
    assert!(server.instructions.contains("`web`"), "{}", server.instructions);
    let start: String = server.instructions.chars().take(512).collect();
    assert!(start.contains("Never start a dev server"), "{start}");
}

#[test]
fn the_instructions_steer_nothing_outside_a_repository_and_in_one_that_is_off() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    fs::write(main.join("procly.toml"), "[services.web]\nrun = \"npm run dev\"\n").expect("write the config");
    let outside = procly.scratch().join("outside");
    fs::create_dir_all(&outside).expect("create the directory");

    let elsewhere = McpServer::start_in(&procly, &outside);
    assert!(
        !elsewhere.instructions.contains("Never start"),
        "{}",
        elsewhere.instructions
    );
    assert!(
        elsewhere.instructions.contains("Each tool takes the arguments"),
        "{}",
        elsewhere.instructions
    );

    assert_success(&procly.procly_in(&main, &["off"]));
    let off = McpServer::start_in(&procly, &main);
    assert!(!off.instructions.contains("Never start"), "{}", off.instructions);
}

#[test]
fn the_instructions_steer_nothing_in_a_repository_without_procly() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");

    let server = McpServer::start_in(&procly, &main);

    assert!(!server.instructions.contains("Never start"), "{}", server.instructions);
}

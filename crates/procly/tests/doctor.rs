//! `procly doctor`: checks that Procly can work here, tells the command that fixes each problem and changes nothing.
//!
//! Every run has a home directory, a state directory and a configuration directory of its own, and fake `docker`,
//! `launchctl` and `systemctl` first in the `PATH`, so that no test reaches the Session unit, the agent configuration
//! or the Docker engine of the developer.

mod common;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use common::{
    Procly, assert_success, eventually, free_port, git, git_repository, git_worktree_add, json_document,
    json_schema_version, json_succeeded, listens, stderr, stdout, test_server,
};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};

/// A fake `launchctl` or `systemctl` that remembers whether the unit is loaded in a file next to it, and logs its calls.
const FAKE_MANAGER: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$(basename "$0") $*" >> "$dir/calls"
if [ "$1" = "--user" ]; then shift; fi
case "$1" in
    print) [ -f "$dir/loaded" ] || exit 113; echo "state = running" ;;
    bootstrap) touch "$dir/loaded" ;;
    bootout) [ -f "$dir/loaded" ] || exit 3; rm "$dir/loaded" ;;
    enable) touch "$dir/loaded" ;;
    disable) rm -f "$dir/loaded" ;;
    is-enabled) if [ -f "$dir/loaded" ]; then echo enabled; else echo disabled; exit 1; fi ;;
    is-active) if [ -f "$dir/loaded" ]; then echo active; else echo inactive; exit 3; fi ;;
esac
"#;

/// A fake `docker` whose `compose version` answers with the content of `compose-version` next to it, or fails when
/// that file is missing. With a `compose-error` next to it, it fails with its content on stderr instead. Any other
/// command lists nothing.
const FAKE_DOCKER: &str = r#"#!/bin/sh
dir=$(dirname "$0")
if [ "$1" = "compose" ] && [ "$2" = "version" ]; then
    [ ! -f "$dir/compose-error" ] || { cat "$dir/compose-error" >&2; exit 1; }
    [ -f "$dir/compose-version" ] || { echo "docker: 'compose' is not a docker command." >&2; exit 1; }
    cat "$dir/compose-version"
    exit 0
fi
exit 0
"#;

/// A fake `portless` that logs its calls next to it, and fails to remove an alias while `fail-remove` is there.
const FAKE_PORTLESS: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/portless-calls"
if [ "$2" = "--remove" ] && [ -f "$dir/fail-remove" ]; then echo "the proxy is not running" >&2; exit 1; fi
exit 0
"#;

/// A healthy machine for `doctor`: the Main worktree of a Repository, a home directory and fake tools of its own.
struct Setup {
    procly: Procly,
    home: PathBuf,
    bin: PathBuf,
    main_worktree: PathBuf,
}

impl Setup {
    fn new() -> Self {
        let procly = Procly::new();
        let (home, bin) = (procly.scratch().join("home"), procly.scratch().join("bin"));
        std::fs::create_dir_all(&home).expect("create the home directory");
        std::fs::create_dir_all(&bin).expect("create the fake tools directory");
        for (tool, script) in [
            ("launchctl", FAKE_MANAGER),
            ("systemctl", FAKE_MANAGER),
            ("docker", FAKE_DOCKER),
            ("portless", FAKE_PORTLESS),
        ] {
            let path = bin.join(tool);
            std::fs::write(&path, script).expect("write a fake tool");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
        }
        std::fs::write(bin.join("compose-version"), "2.29.1\n").expect("write the fake compose version");
        let main_worktree = git_repository(procly.scratch(), "app");
        Self {
            procly,
            home,
            bin,
            main_worktree,
        }
    }

    /// `procly` with `args` in `dir`, with the home directory and the fake tools of this setup.
    fn run(&self, dir: &Path, args: &[&str]) -> Output {
        self.command(dir).args(args).output().expect("the procly binary runs")
    }

    fn command(&self, dir: &Path) -> Command {
        let path = format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap_or_default());
        let mut command = self.procly.command();
        command
            .current_dir(dir)
            .env("HOME", &self.home)
            .env_remove("CODEX_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("DOCKER_CONFIG")
            .env("PATH", path);
        command
    }

    /// A `PATH` with the fake tools and the few real ones `doctor` and the fakes run, so that a tool a test removed is
    /// found nowhere else, even where a real one sits next to `git`.
    fn bare_path(&self) -> OsString {
        let tools = self.procly.scratch().join("tools");
        std::fs::create_dir_all(&tools).expect("create the directory of the real tools");
        let path = std::env::var_os("PATH").unwrap_or_default();
        for tool in ["git", "dirname", "basename", "cat"] {
            let real = std::env::split_paths(&path)
                .map(|dir| dir.join(tool))
                .find(|file| file.exists())
                .unwrap_or_else(|| panic!("{tool} is on the PATH"));
            symlink(real, tools.join(tool)).expect("link the real tool");
        }
        std::env::join_paths([&self.bin, &tools]).expect("join the PATH")
    }

    /// `procly doctor --json` in the Repository.
    fn doctor(&self) -> Output {
        self.run(&self.main_worktree, &["doctor", "--json"])
    }

    /// Declares `web` in the Repository, listening on its leased port, declared as `port`.
    fn declare_web(&self, port: u16) {
        write(
            &self.main_worktree,
            "procly.toml",
            &format!(
                "[services.web]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {port} }}\n",
                test_server().display()
            ),
        );
    }

    /// Declares the Compose service `db`, of the compose file at the root of the Repository.
    fn declare_db(&self) {
        let file = self.main_worktree.join("procly.toml");
        let declared = std::fs::read_to_string(&file).expect("read the configuration");
        write(
            &self.main_worktree,
            "procly.toml",
            &format!("{declared}[services.db]\ncompose = 'postgres'\n"),
        );
        write(
            &self.main_worktree,
            "compose.yaml",
            "services:\n  postgres:\n    image: postgres\n",
        );
    }

    /// Sets `settings.compose_file` to `path` in the `procly.toml` of the Repository, whose `[settings]` exists, or
    /// removes it with `None`.
    fn declare_compose_file(&self, path: impl Into<Option<&'static str>>) {
        let file = self.main_worktree.join("procly.toml");
        let declared = std::fs::read_to_string(&file).expect("read the configuration");
        let without: String = declared
            .lines()
            .filter(|line| !line.starts_with("compose_file = "))
            .flat_map(|line| [line, "\n"])
            .collect();
        let text = match path.into() {
            Some(path) => without.replacen("[settings]\n", &format!("[settings]\ncompose_file = '{path}'\n"), 1),
            None => without,
        };
        write(&self.main_worktree, "procly.toml", &text);
    }

    /// Installs the Session unit, which the fake session manager loads, and the Guard of every agent in the
    /// Repository.
    fn install_unit_and_guard(&self) {
        assert_success(&self.run(&self.main_worktree, &["unit", "install"]));
        assert_success(&self.run(
            &self.main_worktree,
            &[
                "agent", "install", "--agent", "claude", "--agent", "codex", "--agent", "cursor",
            ],
        ));
    }

    /// Makes every check pass.
    fn healthy() -> Self {
        let setup = Self::new();
        setup.declare_web(free_port());
        setup.declare_db();
        setup.turn_portless_on();
        setup.declare_compose_file("compose.yaml");
        setup.install_unit_and_guard();
        assert_success(&setup.run(&setup.main_worktree, &["worktree", "hooks"]));
        setup
    }

    /// Turns Portless on in the `procly.toml` of the Repository.
    fn turn_portless_on(&self) {
        let file = self.main_worktree.join("procly.toml");
        let declared = std::fs::read_to_string(&file).expect("read the configuration");
        write(
            &self.main_worktree,
            "procly.toml",
            &format!("[settings]\nportless = true\n{declared}"),
        );
    }

    fn unit_calls(&self) -> String {
        std::fs::read_to_string(self.bin.join("calls")).unwrap_or_default()
    }
}

fn write(dir: &Path, name: &str, content: &str) {
    std::fs::write(dir.join(name), content).expect("write the file");
}

/// The check `name` of a `doctor --json` document.
fn check<'a>(document: &'a Value, name: &str) -> &'a Value {
    document["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["name"] == json!(name)))
        .unwrap_or_else(|| panic!("no check {name} in {document}"))
}

fn status<'a>(document: &'a Value, name: &str) -> &'a str {
    check(document, name)["status"].as_str().expect("a status is a string")
}

fn message<'a>(document: &'a Value, name: &str) -> &'a str {
    check(document, name)["message"]
        .as_str()
        .expect("a message is a string")
}

/// The document of a `doctor --json` that found a problem: exit 7, and nothing on stderr.
fn problems(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(7), "stderr: {}", stderr(output));
    assert_eq!(stderr(output), "", "--json prints nothing on stderr");
    let document = json_document(output);
    assert_eq!(document["result"], json!("problems"));
    document
}

const ALL_CHECKS: [&str; 15] = [
    "docker_compose",
    "daemon",
    "session_unit",
    "state_documents",
    "configuration",
    "compose_file",
    "rules",
    "guard",
    "guard_codex",
    "guard_cursor",
    "portless",
    "worktrunk_hooks",
    "leased_ports",
    "orphans",
    "portless_aliases",
];

#[test]
fn a_healthy_setup_passes_every_check_and_exits_0() {
    let setup = Setup::healthy();

    let output = setup.doctor();

    let document = json_succeeded(&output);
    assert_eq!(document["result"], json!("healthy"));
    let names: Vec<&str> = document["checks"]
        .as_array()
        .expect("checks is a list")
        .iter()
        .map(|check| check["name"].as_str().expect("a name"))
        .collect();
    assert_eq!(names, ALL_CHECKS);
    for name in ALL_CHECKS {
        assert_eq!(
            status(&document, name),
            "passed",
            "{name}: {}",
            message(&document, name)
        );
        assert_eq!(check(&document, name)["fix"], Value::Null, "{name}");
    }
    assert_eq!(document["schema_version"], json_schema_version(&setup.procly));
}

/// The keys of a `doctor --json` document, sorted.
fn keys(document: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = document
        .as_object()
        .expect("the document is an object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    keys
}

#[test]
fn doctor_json_holds_the_version_of_the_running_daemon_and_keeps_its_schema() {
    let setup = Setup::healthy();

    let document = json_succeeded(&setup.doctor());

    assert_eq!(
        document["daemon_version"],
        json!(env!("CARGO_PKG_VERSION")),
        "{document}"
    );
    assert_eq!(document["schema_version"], json!(1));
    // An added key, every other one as it was.
    assert_eq!(
        keys(&document),
        [
            "agent",
            "checks",
            "daemon_version",
            "prompt",
            "result",
            "schema_version"
        ]
    );
}

#[test]
fn doctor_json_holds_the_version_of_a_daemon_of_another_release() {
    let setup = Setup::new();
    let daemon = fake_daemon(
        setup.procly.state_dir(),
        json!({ "response": "doctor", "procly_version": "0.0.1", "checks": [] }),
        None,
    );

    let document = problems(&setup.doctor());

    daemon.join().expect("the fake Daemon ends");
    assert_eq!(document["daemon_version"], json!("0.0.1"));
}

#[test]
fn doctor_json_holds_no_daemon_version_when_no_daemon_answers() {
    let setup = Setup::new();

    let document = problems(&setup.doctor());

    assert_eq!(document["daemon_version"], Value::Null, "{document}");
    assert_eq!(document["schema_version"], json!(1));
    assert_eq!(
        keys(&document),
        [
            "agent",
            "checks",
            "daemon_version",
            "prompt",
            "result",
            "schema_version"
        ]
    );
}

#[test]
fn the_text_of_a_healthy_setup_lists_one_passed_line_per_check_and_exits_0() {
    let setup = Setup::healthy();

    let output = setup.run(&setup.main_worktree, &["doctor"]);

    assert_success(&output);
    assert_eq!(stderr(&output), "");
    let text = stdout(&output);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), ALL_CHECKS.len(), "{text}");
    for (line, name) in lines.iter().zip(ALL_CHECKS) {
        assert!(line.starts_with(&format!("passed  {name}: ")), "{line}");
    }
}

#[test]
fn a_missing_docker_compose_is_a_problem_and_the_other_checks_still_run() {
    let setup = Setup::healthy();
    std::fs::remove_file(setup.bin.join("compose-version")).expect("remove the fake compose version");

    let output = setup.doctor();

    let document = problems(&output);
    assert_eq!(status(&document, "docker_compose"), "failed");
    assert!(message(&document, "docker_compose").contains("docker compose v2 is unavailable"));
    let fix = &check(&document, "docker_compose")["fix"];
    if cfg!(target_os = "macos") {
        assert_eq!(fix, &json!("brew install --cask docker"));
    } else {
        assert_eq!(fix, &Value::Null);
    }
    assert_eq!(status(&document, "daemon"), "passed");
    assert_eq!(status(&document, "orphans"), "passed");
}

/// What `doctor` says when docker found no compose plugin with this `HOME` and `DOCKER_CONFIG`.
fn no_plugin_message(home: &str, docker_config: &str) -> String {
    format!(
        "docker found no compose plugin in this environment, with HOME={home} and \
         DOCKER_CONFIG={docker_config}, the plugin is usually declared in $HOME/.docker/config.json \
         (cliPluginsExtraDirs)"
    )
}

#[test]
fn a_docker_refusing_the_short_flag_found_no_compose_plugin_in_the_home_and_docker_config_in_effect() {
    let setup = Setup::healthy();
    write(
        &setup.bin,
        "compose-error",
        "unknown flag: --short\n\nUsage:  docker [OPTIONS] COMMAND [ARG...]\n",
    );
    let docker_config = setup.procly.scratch().join("docker-config");
    let doctor = |args: &[&str]| {
        setup
            .command(&setup.main_worktree)
            .env("DOCKER_CONFIG", &docker_config)
            .args(args)
            .output()
            .expect("the procly binary runs")
    };
    let expected = no_plugin_message(&setup.home.display().to_string(), &docker_config.display().to_string());

    let document = problems(&doctor(&["doctor", "--json"]));
    let text = stdout(&doctor(&["doctor"]));

    assert_eq!(status(&document, "docker_compose"), "failed");
    assert_eq!(message(&document, "docker_compose"), expected);
    assert_eq!(check(&document, "docker_compose")["fix"], json!("docker info"));
    assert!(
        text.contains(&format!(
            "failed  docker_compose: {expected}\n        fix: docker info\n"
        )),
        "{text}"
    );
    assert!(!text.contains("brew"), "{text}");
}

#[test]
fn a_docker_not_knowing_the_compose_command_found_no_compose_plugin_and_an_unset_variable_reads_unset() {
    let setup = Setup::healthy();
    write(
        &setup.bin,
        "compose-error",
        "docker: unknown command: docker compose\n\nRun 'docker --help' for more information\n",
    );

    let without_docker_config = problems(&setup.doctor());
    let without_home = problems(
        &setup
            .command(&setup.main_worktree)
            .env_remove("HOME")
            .args(["doctor", "--json"])
            .output()
            .expect("the procly binary runs"),
    );

    assert_eq!(
        message(&without_docker_config, "docker_compose"),
        no_plugin_message(&setup.home.display().to_string(), "unset")
    );
    assert_eq!(
        check(&without_docker_config, "docker_compose")["fix"],
        json!("docker info")
    );
    assert_eq!(
        message(&without_home, "docker_compose"),
        no_plugin_message("unset", "unset")
    );
}

#[test]
fn a_docker_compose_failing_for_another_reason_keeps_that_reason_and_the_install_fix() {
    let setup = Setup::healthy();
    // Both refusals of a missing plugin are in the line, neither at its start.
    let reason = "cannot read config.json: unknown flag, docker: unknown command";
    write(&setup.bin, "compose-error", &format!("{reason}\n"));

    let document = problems(&setup.doctor());

    assert_eq!(
        message(&document, "docker_compose"),
        format!("docker compose v2 is unavailable: {reason}")
    );
    let install = cfg!(target_os = "macos").then_some("brew install --cask docker");
    assert_eq!(check(&document, "docker_compose")["fix"], json!(install));
}

#[test]
fn docker_compose_v1_is_a_problem() {
    let setup = Setup::healthy();
    write(&setup.bin, "compose-version", "1.29.2\n");

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "docker_compose"), "failed");
    assert!(message(&document, "docker_compose").contains("found docker compose 1.29.2"));
}

/// Asserts that the check `name` could not be made without the environment of a shell: it is skipped with no fix, and
/// is neither a problem nor in the prompt.
fn assert_needs_a_shell(output: &Output, name: &str) {
    let document = json_succeeded(output);
    assert_eq!(document["result"], json!("healthy"));
    assert_eq!(document["prompt"], Value::Null);
    assert_eq!(status(&document, name), "skipped");
    assert!(
        message(&document, name).contains("run `procly doctor` in a terminal"),
        "{}",
        message(&document, name)
    );
    assert_eq!(check(&document, name)["fix"], Value::Null);
}

#[test]
fn without_a_shell_env_a_docker_that_is_not_on_the_path_is_skipped() {
    let setup = Setup::healthy();
    std::fs::remove_file(setup.bin.join("docker")).expect("remove the fake docker");

    let output = setup
        .command(&setup.main_worktree)
        .env("PATH", setup.bare_path())
        .args(["doctor", "--json", "--no-shell-env"])
        .output()
        .expect("the procly binary runs");

    assert_needs_a_shell(&output, "docker_compose");
}

#[test]
fn without_a_shell_env_a_docker_compose_that_does_not_fit_is_skipped() {
    let setup = Setup::healthy();
    let doctor = || setup.run(&setup.main_worktree, &["doctor", "--json", "--no-shell-env"]);

    write(&setup.bin, "compose-version", "1.29.2\n");
    assert_needs_a_shell(&doctor(), "docker_compose");

    write(&setup.bin, "compose-error", "unknown flag: --short\n");
    assert_needs_a_shell(&doctor(), "docker_compose");
}

#[test]
fn without_a_shell_env_the_checks_that_pass_still_pass() {
    let setup = Setup::healthy();

    let document = json_succeeded(&setup.run(&setup.main_worktree, &["doctor", "--json", "--no-shell-env"]));

    assert_eq!(message(&document, "docker_compose"), "docker compose 2.29.1");
    for name in ["docker_compose", "portless"] {
        assert_eq!(status(&document, name), "passed");
    }
}

#[test]
fn without_a_shell_env_a_portless_that_is_not_on_the_path_is_skipped() {
    let setup = Setup::healthy();
    std::fs::remove_file(setup.bin.join("portless")).expect("remove the fake portless");

    let output = setup
        .command(&setup.main_worktree)
        .env("PATH", setup.bare_path())
        .args(["doctor", "--json", "--no-shell-env"])
        .output()
        .expect("the procly binary runs");

    assert_needs_a_shell(&output, "portless");
}

#[test]
fn without_a_shell_env_the_other_checks_still_find_their_problems() {
    let setup = Setup::healthy();
    write(&setup.main_worktree, "procly.toml", "[services.web\n");

    let document = problems(&setup.run(&setup.main_worktree, &["doctor", "--json", "--no-shell-env"]));

    assert_eq!(status(&document, "configuration"), "failed");
}

/// A Daemon of another version, standing on the socket of `state_dir`: it answers the request of `doctor` with
/// `answer`, under the protocol version the request carried unless `speaks` says another one.
fn fake_daemon(state_dir: &Path, answer: Value, speaks: Option<u64>) -> std::thread::JoinHandle<()> {
    let listener = UnixListener::bind(state_dir.join("procly.sock")).expect("bind the fake Daemon socket");
    std::thread::spawn(move || {
        // `doctor` asks once, a second connection ends the thread with the test.
        let Ok((stream, _)) = listener.accept() else { return };
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).expect("read the request");
        let request: Value = serde_json::from_str(&line).expect("the request is JSON");
        let mut response = answer;
        response["version"] = speaks.map_or_else(|| request["version"].clone(), |version| json!(version));
        let mut stream = &stream;
        writeln!(stream, "{response}").expect("write the response");
    })
}

/// Asserts that the prompt of `document` leaves the restart of the Daemon to the developer under its `daemon` check,
/// and gives the agent no command that stops it.
fn assert_the_restart_is_left_to_the_developer(document: &Value) {
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    let listed = format!(
        "daemon: {}\n   Restarting the Daemon stops every Service and Job of every Repository, those of other agents and \
         of the developer included, so this is the developer's call.\n   Report this problem to the developer and \
         change nothing.\n",
        message(document, "daemon")
    );
    assert!(prompt.contains(&listed), "{prompt}");
    assert!(!prompt.contains("daemon stop"), "{prompt}");
}

#[test]
fn a_daemon_of_another_version_is_a_problem_and_the_fix_restarts_it() {
    let setup = Setup::new();
    let orphans = json!({ "name": "orphans", "status": "failed", "message": "1 Orphan", "fix": "procly gc" });
    let daemon = fake_daemon(
        setup.procly.state_dir(),
        json!({ "response": "doctor", "procly_version": "0.0.1", "checks": [orphans] }),
        None,
    );

    let document = problems(&setup.doctor());

    daemon.join().expect("the fake Daemon ends");
    assert_eq!(status(&document, "daemon"), "failed");
    assert!(
        message(&document, "daemon").contains("the Daemon runs procly 0.0.1"),
        "{}",
        message(&document, "daemon")
    );
    assert_eq!(check(&document, "daemon")["fix"], json!("procly daemon stop"));
    assert_the_restart_is_left_to_the_developer(&document);
    // The other problems keep their commands.
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    assert!(
        prompt.contains("orphans: 1 Orphan\n   Commands:\n   - procly gc\n"),
        "{prompt}"
    );
}

#[test]
fn the_text_of_a_daemon_of_another_version_still_gives_the_developer_the_command_that_stops_it() {
    let setup = Setup::new();
    let daemon = fake_daemon(
        setup.procly.state_dir(),
        json!({ "response": "doctor", "procly_version": "0.0.1", "checks": [] }),
        None,
    );

    let output = setup.run(&setup.main_worktree, &["doctor"]);

    daemon.join().expect("the fake Daemon ends");
    let text = stdout(&output);
    assert!(text.contains("        fix: procly daemon stop\n"), "{text}");
}

#[test]
fn a_daemon_speaking_another_protocol_version_is_a_problem_and_its_checks_are_skipped() {
    let setup = Setup::new();
    let daemon = fake_daemon(
        setup.procly.state_dir(),
        json!({ "response": "error", "message": "no" }),
        Some(1),
    );

    let document = problems(&setup.doctor());

    daemon.join().expect("the fake Daemon ends");
    assert_eq!(status(&document, "daemon"), "failed");
    assert!(message(&document, "daemon").contains("speaks protocol version 1"));
    assert_eq!(check(&document, "daemon")["fix"], json!("procly daemon stop"));
    assert_the_restart_is_left_to_the_developer(&document);
    assert_eq!(status(&document, "leased_ports"), "skipped");
    assert_eq!(status(&document, "orphans"), "skipped");
}

#[test]
fn doctor_reports_a_daemon_that_does_not_run_and_never_starts_one() {
    let setup = Setup::new();

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "daemon"), "failed");
    assert!(
        message(&document, "daemon").starts_with("no Daemon runs"),
        "{}",
        message(&document, "daemon")
    );
    assert_eq!(check(&document, "daemon")["fix"], json!("procly status"));
    // An agent may run that one, which stops nothing.
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    assert!(prompt.contains("\n   Commands:\n   - procly status\n"), "{prompt}");
    assert_eq!(status(&document, "leased_ports"), "skipped");
    assert_eq!(status(&document, "orphans"), "skipped");
    assert_eq!(status(&document, "state_documents"), "passed");
    // Starting a Daemon would reconcile what the last one left: nothing was created, no socket, no pid, no log.
    let left: Vec<_> = std::fs::read_dir(setup.procly.state_dir())
        .expect("read the state directory")
        .map(|entry| entry.expect("read the entry").file_name())
        .collect();
    assert!(left.is_empty(), "doctor wrote into the state directory: {left:?}");
}

#[test]
fn a_daemon_that_answers_with_an_error_is_a_problem_and_its_checks_are_skipped() {
    let setup = Setup::new();
    let daemon = fake_daemon(
        setup.procly.state_dir(),
        json!({ "response": "error", "message": "the checks could not run" }),
        None,
    );

    let document = problems(&setup.doctor());

    daemon.join().expect("the fake Daemon ends");
    assert_eq!(status(&document, "daemon"), "failed");
    assert!(message(&document, "daemon").contains("the checks could not run"));
    assert_eq!(status(&document, "orphans"), "skipped");
}

#[test]
fn a_settings_file_that_is_not_json_is_a_guard_problem() {
    let setup = Setup::healthy();
    write(&setup.main_worktree.join(".claude"), "settings.json", "{ not json");

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "guard"), "failed");
    assert!(
        message(&document, "guard").contains("cannot parse"),
        "{}",
        message(&document, "guard")
    );
}

#[test]
fn a_daemon_that_cannot_start_is_a_problem_and_the_checks_that_need_none_still_run() {
    let setup = Setup::healthy();
    // A state directory that is a file: the Daemon can neither be reached nor started in it.
    let state = setup.procly.scratch().join("not-a-directory");
    write(setup.procly.scratch(), "not-a-directory", "");

    let output = setup
        .command(&setup.main_worktree)
        .env("PROCLY_STATE_DIR", &state)
        .args(["doctor", "--json"])
        .output()
        .expect("the procly binary runs");

    let document = problems(&output);
    assert_eq!(status(&document, "daemon"), "failed");
    assert_eq!(status(&document, "leased_ports"), "skipped");
    assert_eq!(status(&document, "orphans"), "skipped");
    assert_eq!(status(&document, "docker_compose"), "passed");
    assert_eq!(status(&document, "configuration"), "passed");
}

#[test]
fn a_session_unit_that_is_not_installed_is_a_warning_with_its_fix_and_the_exit_code_stays_0() {
    let setup = Setup::healthy();
    assert_success(&setup.run(&setup.main_worktree, &["unit", "remove"]));
    std::fs::remove_file(setup.bin.join("calls")).expect("forget the calls of the removal");

    let output = setup.doctor();

    let document = json_succeeded(&output);
    assert_eq!(document["result"], json!("healthy"));
    assert_eq!(status(&document, "session_unit"), "warning");
    assert!(message(&document, "session_unit").contains("is not installed"));
    assert_eq!(check(&document, "session_unit")["fix"], json!("procly unit install"));
    assert_eq!(
        setup.unit_calls(),
        "",
        "no unit of this home exists, so the manager has nothing to say about it"
    );
    let text = setup.run(&setup.main_worktree, &["doctor"]);
    assert_success(&text);
    assert_eq!(stderr(&text), "");
    assert!(stdout(&text).contains("warning session_unit: "), "{}", stdout(&text));
    assert!(
        stdout(&text).contains("        fix: procly unit install"),
        "{}",
        stdout(&text)
    );
}

#[test]
fn a_missing_session_unit_does_not_hide_a_failed_check() {
    let setup = Setup::new();
    write(setup.procly.state_dir(), "leases.json", "this is not json");

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "session_unit"), "warning");
    assert_eq!(status(&document, "state_documents"), "failed");
}

#[test]
fn a_session_unit_that_is_not_loaded_is_a_problem() {
    let setup = Setup::healthy();
    std::fs::remove_file(setup.bin.join("loaded")).expect("unload the fake unit");

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "session_unit"), "failed");
    assert!(message(&document, "session_unit").contains("installed but not loaded"));
    assert_eq!(check(&document, "session_unit")["fix"], json!("procly unit install"));
}

#[test]
fn an_unreadable_state_document_is_a_problem_with_the_command_that_moves_it_aside() {
    let setup = Setup::healthy();
    let leases = setup.procly.state_dir().join("leases.json");
    write(setup.procly.state_dir(), "leases.json", "this is not json");

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "state_documents"), "failed");
    assert!(
        message(&document, "state_documents").contains(&format!("cannot parse {}", leases.display())),
        "{}",
        message(&document, "state_documents")
    );
    assert_eq!(
        check(&document, "state_documents")["fix"],
        json!(format!("mv {0} {0}.broken", leases.display()))
    );
    // What the Daemon cannot read is no Daemon problem, and the checks that need it say so.
    assert_eq!(status(&document, "daemon"), "passed");
    assert_eq!(status(&document, "leased_ports"), "skipped");
    assert_eq!(status(&document, "orphans"), "skipped");
}

#[test]
fn a_state_document_of_a_newer_procly_is_a_problem_without_a_command_that_would_lose_it() {
    let setup = Setup::healthy();
    write(
        setup.procly.state_dir(),
        "indexes.json",
        r#"{"version":99,"indexes":[]}"#,
    );

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "state_documents"), "failed");
    assert!(message(&document, "state_documents").contains("written by a newer procly"));
    assert_eq!(check(&document, "state_documents")["fix"], Value::Null);
}

#[test]
fn an_invalid_procly_toml_is_a_problem_with_the_command_that_opens_it() {
    let setup = Setup::healthy();
    write(&setup.main_worktree, "procly.toml", "[services.web]\nbogus = 1\n");

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "configuration"), "failed");
    assert!(
        message(&document, "configuration").contains("bogus"),
        "{}",
        message(&document, "configuration")
    );
    assert_eq!(
        check(&document, "configuration")["fix"],
        json!(format!(
            "${{EDITOR:-vi}} {}",
            setup.main_worktree.join("procly.toml").display()
        ))
    );
}

#[test]
fn a_driver_that_does_not_load_is_a_problem_naming_its_service() {
    let setup = Setup::healthy();
    write(
        &setup.main_worktree,
        "procly.toml",
        "[services.db]\ncompose = 'postgres'\ndriver = 'nowhere'\nresources = { dev = { name = 'app' } }\n",
    );

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "configuration"), "failed");
    assert!(
        message(&document, "configuration").starts_with("service db: "),
        "{}",
        message(&document, "configuration")
    );
    assert!(message(&document, "configuration").contains("nowhere"));
    assert_eq!(
        check(&document, "configuration")["fix"],
        json!(format!(
            "${{EDITOR:-vi}} {}",
            setup.main_worktree.join(".procly/drivers/nowhere.toml").display()
        ))
    );
}

#[test]
fn a_worktree_without_a_procly_toml_and_a_directory_outside_git_skip_the_checks_that_need_them() {
    let setup = Setup::new();
    assert_success(&setup.run(&setup.main_worktree, &["unit", "install"]));
    assert_success(&setup.run(&setup.main_worktree, &["status"]));

    let in_repository = json_succeeded(&setup.doctor());
    let outside = json_succeeded(&setup.run(setup.procly.scratch(), &["doctor", "--json"]));

    assert_eq!(status(&in_repository, "configuration"), "skipped");
    assert!(message(&in_repository, "configuration").contains("has no procly.toml nor procly.local.toml"));
    assert_eq!(status(&in_repository, "guard"), "skipped");
    for name in ["configuration", "rules", "guard"] {
        assert_eq!(status(&outside, name), "skipped", "{name}");
        assert!(
            message(&outside, name).contains("no git Repository"),
            "{}",
            message(&outside, name)
        );
    }
    assert_eq!(status(&outside, "orphans"), "passed");
}

#[test]
fn a_guard_that_left_the_settings_is_a_problem_with_the_command_that_writes_it_again() {
    let setup = Setup::healthy();
    write(&setup.main_worktree.join(".claude"), "settings.json", "{}\n");

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "guard"), "failed");
    assert!(message(&document, "guard").contains("no longer registers the Guard"));
    assert_eq!(check(&document, "guard")["fix"], json!("procly agent install"));
}

#[test]
fn a_guard_the_user_edited_is_a_problem_that_names_no_command_since_install_leaves_it_alone() {
    let setup = Setup::healthy();
    let settings = setup.main_worktree.join(".claude/settings.json");
    let text = std::fs::read_to_string(&settings).expect("read the settings");
    std::fs::write(&settings, text.replace("\"Bash\"", "\"Bash|Edit\"")).expect("edit the Guard");

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "guard"), "failed");
    assert!(message(&document, "guard").contains("is not the one Procly recorded"));
    assert_eq!(check(&document, "guard")["fix"], Value::Null);
}

#[test]
fn a_service_that_ended_on_a_port_mismatch_is_a_problem_with_the_command_that_prints_its_lease() {
    let setup = Setup::healthy();
    let (port, actual) = (free_port(), free_port());
    write(
        &setup.main_worktree,
        "procly.toml",
        &format!(
            "[services.web]\nrun = '{} --port {actual}'\nports = {{ http = {port} }}\nhealth = {{ timeout = '10s' }}\n",
            test_server().display()
        ),
    );
    assert_eq!(setup.run(&setup.main_worktree, &["up", "web"]).status.code(), Some(4));

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "failed");
    assert!(
        message(&document, "leased_ports").contains(&format!(
            "service web of {} listened on port {actual} instead of its Lease, port {port} (Port mismatch)",
            setup.main_worktree.display()
        )),
        "{}",
        message(&document, "leased_ports")
    );
    assert_eq!(
        check(&document, "leased_ports")["fix"],
        json!(format!("cd {} && procly env web", setup.main_worktree.display()))
    );
}

/// A process a Job started in a process group of its own, stopped when the test ends.
struct OwnGroup(Pid);

impl Drop for OwnGroup {
    fn drop(&mut self) {
        if kill(self.0, Signal::SIGTERM).is_ok() {
            common::wait_until_gone(self.0);
        }
    }
}

/// A dev server started outside Procly, killed when the test ends.
struct ForeignServer(Child);

impl ForeignServer {
    fn start(dir: &Path, port: u16) -> Self {
        Self::also_on(dir, port, &[])
    }

    /// Listening on each port of `also` too.
    fn also_on(dir: &Path, port: u16, also: &[u16]) -> Self {
        let child = Command::new(test_server())
            .args(also.iter().flat_map(|also| ["--also".to_owned(), also.to_string()]))
            .args(["--port", &port.to_string()])
            .current_dir(dir)
            .stdout(Stdio::null())
            .spawn()
            .expect("the test server starts");
        eventually("the dev server to listen", || listens(port));
        Self(child)
    }
}

impl Drop for ForeignServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_foreign_process_on_a_leased_port_is_a_problem_with_the_command_that_stops_it() {
    let setup = Setup::healthy();
    let port = free_port();
    setup.declare_web(port);
    assert_success(&setup.run(&setup.main_worktree, &["up", "web"]));
    assert_success(&setup.run(&setup.main_worktree, &["down", "web"]));
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());

    let pid = server.0.id();
    assert_eq!(status(&document, "leased_ports"), "failed");
    assert!(
        message(&document, "leased_ports").contains(&format!(
            "lease web.http port {port} of {} is held by process {pid} procly-test-server, which Procly did not start",
            setup.main_worktree.display()
        )),
        "{}",
        message(&document, "leased_ports")
    );
    assert_eq!(check(&document, "leased_ports")["fix"], json!(format!("kill {pid}")));
}

#[test]
fn the_prompt_asks_the_agent_whether_it_started_the_foreign_process_and_never_to_stop_it_by_its_pid() {
    let setup = Setup::healthy();
    let port = free_port();
    setup.declare_web(port);
    assert_success(&setup.run(&setup.main_worktree, &["up", "web"]));
    assert_success(&setup.run(&setup.main_worktree, &["down", "web"]));
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());

    let pid = server.0.id();
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    assert!(prompt.contains("found 1 problem listed below"), "{prompt}");
    assert!(!prompt.contains("kill"), "{prompt}");
    // What a Foreign process asks for is allowed by the rules of the prompt.
    assert!(
        prompt.contains("Run no other command and change nothing else, unless the lines under a problem ask you to."),
        "{prompt}"
    );
    let listed = format!(
        "\n1. leased_ports: lease web.http port {port} of {worktree} is held by process {pid} procly-test-server, \
         which Procly did not start\n   \
         Port {port} is held by process {pid} procly-test-server, which Procly did not start and never stops. Find \
         out whether one of your own sessions started it, for example a dev server or a container you ran. To look, \
         you may run:\n   \
         - ps -o pid,ppid,command -p {pid}\n   \
         If you started it, stop it the way you started it, for example end that command in your own terminal \
         session, then say what you stopped.\n   \
         If you did not start it, or you cannot tell, leave it running and tell the developer it holds port {port}.\n",
        worktree = setup.main_worktree.display()
    );
    assert!(prompt.ends_with(&listed), "{prompt}");
}

#[test]
fn the_prompt_keeps_the_commands_of_procly_and_names_once_a_foreign_process_holding_2_leased_ports() {
    let setup = Setup::healthy();
    let (http, admin) = (free_port(), free_port());
    let (held_http, held_test) = (free_port(), free_port());
    let declare = |http: u16, admin: u16| {
        write(
            &setup.main_worktree,
            "procly.toml",
            &format!(
                "[services.web]\nrun = '{server} --port {{ports.http}} & exec {server} --port {{ports.admin}}'\n\
                 ports = {{ http = {http}, admin = {admin} }}\nhealth = {{ port = 'http' }}\n\
                 [services.api]\nrun = '{server} --port {{ports.http}}'\n\
                 ports = {{ http = {held_http}, test = {held_test} }}\nhealth = {{ port = 'http' }}\n",
                server = test_server().display()
            ),
        );
    };
    declare(http, admin);
    assert_success(&setup.run(&setup.main_worktree, &["up", "web"]));
    assert_success(&setup.run(&setup.main_worktree, &["env", "api"]));
    // Both Leases of the running `web` now differ from their declared ports, and one restart moves them.
    declare(free_port(), free_port());
    let server = ForeignServer::also_on(&setup.main_worktree, held_http, &[held_test]);

    let document = problems(&setup.doctor());

    let pid = server.0.id();
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    assert!(prompt.contains("found 1 problem listed below"), "{prompt}");
    assert!(!prompt.contains("kill"), "{prompt}");
    let steps = format!(
        "\n   Commands:\n   \
         - cd {worktree} && procly down web && procly up web\n   \
         Ports {held_http} and {held_test} are held by process {pid} procly-test-server, which Procly did not start \
         and never stops. Find out whether one of your own sessions started it, for example a dev server or a \
         container you ran. To look, you may run:\n   \
         - ps -o pid,ppid,command -p {pid}\n   \
         If you started it, stop it the way you started it, for example end that command in your own terminal \
         session, then say what you stopped.\n   \
         If you did not start it, or you cannot tell, leave it running and tell the developer it holds ports \
         {held_http} and {held_test}.\n",
        worktree = setup.main_worktree.display()
    );
    assert!(prompt.ends_with(&steps), "{prompt}");
}

/// Declares `api` in the Repository with a Port name `test` for a test runner, `keys` after its declared port, and
/// returns the Lease of `test` in the Main worktree, granted to a test runner that read it.
fn test_port_of_api(setup: &Setup, keys: &str) -> u16 {
    let port = free_port();
    write(
        &setup.main_worktree,
        "procly.toml",
        &format!(
            "[services.api]\nrun = '{} --port {{ports.http}}'\n\
             ports = {{ http = {}, test = {{ port = {port}{keys} }} }}\nhealth = {{ port = 'http' }}\n",
            test_server().display(),
            free_port()
        ),
    );
    let env = setup.run(&setup.main_worktree, &["env", "api"]);
    assert_success(&env);
    assert!(
        stdout(&env).contains(&format!("PORT_TEST='{port}'")),
        "{}",
        stdout(&env)
    );
    port
}

/// Asserts that `doctor` fails on `server`, which holds the Lease `port` of `api.test`, and says to stop it.
fn assert_test_lease_is_held_by(setup: &Setup, port: u16, server: &ForeignServer) {
    let document = problems(&setup.doctor());

    let pid = server.0.id();
    assert_eq!(
        message(&document, "leased_ports"),
        format!(
            "lease api.test port {port} of {} is held by process {pid} procly-test-server, which Procly did not start",
            setup.main_worktree.display()
        )
    );
    assert_eq!(check(&document, "leased_ports")["fix"], json!(format!("kill {pid}")));
}

#[test]
fn a_process_on_a_lease_declared_foreign_is_no_problem_and_doctor_exits_0() {
    let setup = Setup::healthy();
    let port = test_port_of_api(&setup, ", foreign = true");
    let directory = setup.main_worktree.join("apps/api");
    std::fs::create_dir_all(&directory).expect("create the directory");
    let _suite = ForeignServer::start(&directory, port);

    let document = json_succeeded(&setup.doctor());

    assert_eq!(document["result"], json!("healthy"));
    assert_eq!(status(&document, "leased_ports"), "passed");
    assert_eq!(check(&document, "leased_ports")["fix"], Value::Null);
}

#[test]
fn a_process_on_the_lease_of_a_test_runner_not_declared_foreign_is_a_problem() {
    let setup = Setup::healthy();
    let port = test_port_of_api(&setup, "");
    let server = ForeignServer::start(&setup.main_worktree, port);

    assert_test_lease_is_held_by(&setup, port, &server);
}

#[test]
fn a_process_from_outside_the_worktree_on_its_lease_declared_foreign_is_a_problem() {
    let setup = Setup::healthy();
    let port = test_port_of_api(&setup, ", foreign = true");
    let outside = setup.procly.scratch().join("elsewhere");
    std::fs::create_dir(&outside).expect("create the directory");
    let server = ForeignServer::start(&outside, port);

    assert_test_lease_is_held_by(&setup, port, &server);
}

#[test]
fn a_process_on_a_lease_declared_foreign_and_on_another_port_is_a_problem() {
    let setup = Setup::healthy();
    let port = test_port_of_api(&setup, ", foreign = true");
    let server = ForeignServer::also_on(&setup.main_worktree, port, &[free_port()]);

    assert_test_lease_is_held_by(&setup, port, &server);
}

#[test]
fn another_service_listening_on_the_lease_of_a_stopped_one_in_a_worktree_is_a_problem() {
    let setup = Setup::healthy();
    let port = free_port();
    write(
        &setup.main_worktree,
        "procly.toml",
        &format!(
            "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {port} }}\n\
             [services.squatter]\nrun = '{server} --port {port}'\n",
            server = test_server().display()
        ),
    );
    assert_success(&setup.run(&setup.main_worktree, &["env", "web"]));
    assert_success(&setup.run(&setup.main_worktree, &["up", "squatter"]));
    assert!(listens(port));

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "failed");
    assert!(
        message(&document, "leased_ports").starts_with(&format!(
            "lease web.http port {port} of {} is held by process ",
            setup.main_worktree.display()
        )),
        "{}",
        message(&document, "leased_ports")
    );
}

#[test]
fn a_service_listening_on_its_own_lease_is_no_foreign_process() {
    let setup = Setup::healthy();
    assert_success(&setup.run(&setup.main_worktree, &["up", "web"]));

    let document = json_succeeded(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "passed");
}

/// Adds the Worktree `app-develop` on the Pinned branch `develop`, grants it the Leases of the branch through `web`,
/// which declares `web_keys` after its command and is left stopped, and returns its root with the port of `web.http`.
fn pinned_develop(setup: &Setup, web_keys: &str) -> (PathBuf, u16) {
    setup.procly.narrow_range();
    let develop = setup.main_worktree.with_file_name("app-develop");
    git(
        &setup.main_worktree,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "develop",
            &develop.to_string_lossy(),
        ],
    );
    let develop = develop.canonicalize().expect("canonicalize the Worktree");
    write(
        &develop,
        "procly.toml",
        &format!(
            "[services.web]\nrun = '{} --port {{ports.http}}'\n{web_keys}\n[pinned.develop]\n",
            test_server().display()
        ),
    );
    let up = setup.run(&develop, &["up", "web"]);
    assert_success(&up);
    let port = stdout(&up)
        .trim()
        .rsplit(' ')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("no port in {:?}", stdout(&up)));
    assert_success(&setup.run(&develop, &["down", "web"]));
    (develop, port)
}

/// The Lease `procly env web` prints in the Worktree `worktree` under the variable `variable`.
fn printed_lease(setup: &Setup, worktree: &Path, variable: &str) -> u16 {
    let env = stdout(&setup.run(worktree, &["env", "web"]));
    env.lines()
        .find_map(|line| {
            line.strip_prefix(&format!("export {variable}='"))?
                .strip_suffix('\'')?
                .parse()
                .ok()
        })
        .unwrap_or_else(|| panic!("no {variable} in {env}"))
}

/// The problem `doctor` reports for `server`, which holds the Lease `port` of `web.http` of the Pinned branch
/// `develop`.
fn develop_lease_held_by(port: u16, server: &ForeignServer) -> String {
    format!(
        "lease web.http port {port} of the Pinned branch develop is held by process {} procly-test-server, which \
         Procly did not start",
        server.0.id()
    )
}

#[test]
fn a_foreign_process_on_the_lease_of_a_pinned_branch_is_a_problem_that_names_the_branch() {
    let setup = Setup::healthy();
    let (_develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "failed");
    assert_eq!(message(&document, "leased_ports"), develop_lease_held_by(port, &server));
    assert_eq!(
        check(&document, "leased_ports")["fix"],
        json!(format!("kill {}", server.0.id()))
    );
}

#[test]
fn the_status_lists_the_lease_of_a_pinned_branch_no_worktree_has_checked_out() {
    let setup = Setup::healthy();
    let (develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    git(
        &setup.main_worktree,
        &["worktree", "remove", "--force", &develop.to_string_lossy()],
    );
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());
    let output = setup.run(&setup.main_worktree, &["status", "--all", "--json"]);
    assert_success(&output);
    let report: Value = serde_json::from_str(&stdout(&output)).expect("the status is JSON");

    assert_eq!(message(&document, "leased_ports"), develop_lease_held_by(port, &server));
    let repository = &report["repositories"][0];
    assert_eq!(
        repository["pinned_leases"],
        json!([{ "service": "web", "port_name": "http", "port": port }]),
        "{report}"
    );
    // No Worktree holds the Lease of the branch, and the Foreign process that holds its port is listed.
    let worktrees = repository["worktrees"].as_array().expect("the status lists Worktrees");
    let held: Vec<&Value> = worktrees
        .iter()
        .flat_map(|worktree| worktree["leases"].as_array().into_iter().flatten())
        .filter(|lease| lease["port"] == json!(port))
        .collect();
    assert_eq!(held, Vec::<&Value>::new(), "{report}");
    assert!(
        worktrees
            .iter()
            .flat_map(|worktree| worktree["foreign"].as_array().into_iter().flatten())
            .any(|process| process["ports"] == json!([port])),
        "{report}"
    );
}

#[test]
fn the_lease_of_a_pinned_branch_held_by_the_service_of_a_worktree_on_that_branch_is_no_problem() {
    let setup = Setup::healthy();
    let (develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    // Stopped, the same Lease held by something else is a problem, so what passes below is the running Service.
    let server = ForeignServer::start(&setup.main_worktree, port);
    assert_eq!(status(&problems(&setup.doctor()), "leased_ports"), "failed");
    drop(server);
    assert_success(&setup.run(&develop, &["up", "web"]));
    assert!(listens(port));

    let document = json_succeeded(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "passed");
}

#[test]
fn a_service_running_on_the_lease_of_a_pinned_branch_its_worktree_has_since_left_is_no_foreign_process() {
    let setup = Setup::healthy();
    let (develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    assert_success(&setup.run(&develop, &["up", "web"]));
    assert!(listens(port));
    git(&develop, &["switch", "--quiet", "--create", "feature"]);

    let document = json_succeeded(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "passed");
}

#[test]
fn a_service_of_a_worktree_on_a_pinned_branch_runs_on_every_lease_of_that_service() {
    let setup = Setup::healthy();
    let (develop, _http) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    assert_success(&setup.run(&develop, &["up", "web"]));
    // A Port name declared once `web` runs gets a Lease it was not started on, as in a Worktree.
    let declared = std::fs::read_to_string(develop.join("procly.toml")).expect("read the configuration");
    let with_admin = declared.replacen(
        "ports = { http = ",
        &format!(
            "health = {{ port = 'http' }}\nports = {{ admin = {}, http = ",
            free_port()
        ),
        1,
    );
    write(&develop, "procly.toml", &with_admin);
    let _server = ForeignServer::start(&setup.main_worktree, printed_lease(&setup, &develop, "PORT_ADMIN"));

    let document = json_succeeded(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "passed");
}

#[test]
fn a_service_running_on_another_branch_does_not_run_on_the_lease_of_a_pinned_branch() {
    let setup = Setup::healthy();
    let (develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    let feature = setup.main_worktree.with_file_name("app-feature");
    git_worktree_add(&setup.main_worktree, "app-feature");
    std::fs::copy(develop.join("procly.toml"), feature.join("procly.toml")).expect("copy the configuration");
    assert_success(&setup.run(&feature, &["up", "web"]));
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());

    assert_eq!(message(&document, "leased_ports"), develop_lease_held_by(port, &server));
}

#[test]
fn the_main_worktree_on_a_pinned_branch_does_not_run_on_the_lease_of_that_branch() {
    let setup = Setup::healthy();
    let (develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    std::fs::remove_file(develop.join("procly.toml")).expect("remove the configuration");
    git(
        &setup.main_worktree,
        &["worktree", "remove", "--force", &develop.to_string_lossy()],
    );
    git(&setup.main_worktree, &["switch", "--quiet", "develop"]);
    assert_success(&setup.run(&setup.main_worktree, &["up", "web"]));
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());

    assert_eq!(message(&document, "leased_ports"), develop_lease_held_by(port, &server));
}

#[test]
fn another_service_running_on_a_pinned_branch_does_not_run_on_the_lease_of_a_stopped_one() {
    let setup = Setup::healthy();
    let api = format!(
        "ports = {{ http = {} }}\n[services.api]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {} }}",
        free_port(),
        test_server().display(),
        free_port()
    );
    let (develop, port) = pinned_develop(&setup, &api);
    assert_success(&setup.run(&develop, &["up", "api"]));
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());

    assert_eq!(message(&document, "leased_ports"), develop_lease_held_by(port, &server));
}

#[test]
fn a_process_on_the_lease_of_a_pinned_branch_declared_foreign_is_no_problem() {
    let setup = Setup::healthy();
    let ports = format!(
        "ports = {{ http = {}, test = {{ port = {}, foreign = true }} }}\nhealth = {{ port = 'http' }}",
        free_port(),
        free_port()
    );
    let (develop, _http) = pinned_develop(&setup, &ports);
    let _suite = ForeignServer::start(&develop, printed_lease(&setup, &develop, "PORT_TEST"));

    let document = json_succeeded(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "passed");
}

#[test]
fn the_prompt_treats_a_foreign_process_on_the_lease_of_a_pinned_branch_as_on_the_lease_of_a_worktree() {
    let setup = Setup::healthy();
    let (_develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());

    let pid = server.0.id();
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    assert!(!prompt.contains("kill"), "{prompt}");
    let listed = format!(
        "\n1. leased_ports: {problem}\n   \
         Port {port} is held by process {pid} procly-test-server, which Procly did not start and never stops. Find \
         out whether one of your own sessions started it, for example a dev server or a container you ran. To look, \
         you may run:\n   \
         - ps -o pid,ppid,command -p {pid}\n   \
         If you started it, stop it the way you started it, for example end that command in your own terminal \
         session, then say what you stopped.\n   \
         If you did not start it, or you cannot tell, leave it running and tell the developer it holds port {port}.\n",
        problem = develop_lease_held_by(port, &server)
    );
    assert!(prompt.ends_with(&listed), "{prompt}");
}

/// The start of the problem `doctor` reports for a process holding the Lease `port` of `web.http` of the Pinned branch
/// `develop`, up to the name of that process.
fn develop_lease_held(port: u16) -> String {
    format!("lease web.http port {port} of the Pinned branch develop is held by process ")
}

#[test]
fn a_job_of_procly_on_the_lease_of_a_pinned_branch_is_a_problem() {
    let setup = Setup::healthy();
    let (develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    let server = format!("{} --port {port}", test_server().display());
    assert_success(&setup.run(&develop, &["run", &server]));
    eventually("the Job to listen", || listens(port));

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "failed");
    assert!(
        message(&document, "leased_ports").starts_with(&develop_lease_held(port)),
        "{}",
        message(&document, "leased_ports")
    );
}

#[test]
fn a_job_of_procly_on_a_leased_port_is_named_and_the_prompt_follows() {
    let setup = Setup::healthy();
    let (develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    let server = format!("{} --port {port}", test_server().display());
    let run = setup.run(&develop, &["run", &server]);
    assert_success(&run);
    let (job, _) = common::started(&run);
    eventually("the Job to listen", || listens(port));

    let document = problems(&setup.doctor());

    let message = message(&document, "leased_ports");
    assert!(message.starts_with(&develop_lease_held(port)), "{message}");
    let named = format!(" procly-test-server, which job {job} of {} runs", develop.display());
    assert!(message.ends_with(&named), "{message}");
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    assert!(!prompt.contains("Procly did not start"), "{prompt}");
    assert!(
        prompt.contains(&format!("which job {job} of {} runs", develop.display())),
        "{prompt}"
    );
    assert!(prompt.contains(&format!("- procly logs {job}\n")), "{prompt}");
}

#[test]
fn a_job_whose_listener_runs_in_a_process_group_of_its_own_is_named_through_its_session() {
    let setup = Setup::healthy();
    let port = free_port();
    setup.declare_web(port);
    assert_success(&setup.run(&setup.main_worktree, &["env", "web"]));
    // `set -m` gives the server a process group of its own, in the session of the Job.
    let pid_file = setup.procly.scratch().join("server.pid");
    let server = format!(
        "set -m; {} --port {port} & echo $! > {}; wait",
        test_server().display(),
        pid_file.display()
    );
    let run = setup.run(&setup.main_worktree, &["run", &server]);
    assert_success(&run);
    let (job, _) = common::started(&run);
    // The Daemon signals the group of the Job alone when it exits, which the server is not in.
    let _server = OwnGroup(common::read_pid(&pid_file));
    eventually("the Job to listen", || listens(port));

    let document = problems(&setup.doctor());

    let message = message(&document, "leased_ports");
    let named = format!(", which job {job} of {} runs", setup.main_worktree.display());
    assert!(message.ends_with(&named), "{message}");
}

#[test]
fn a_service_of_procly_on_a_leased_port_is_named_with_its_worktree_and_stopped_with_down() {
    let setup = Setup::healthy();
    let port = free_port();
    write(
        &setup.main_worktree,
        "procly.toml",
        &format!(
            "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {port} }}\n\
             [services.squatter]\nrun = '{server} --port {port}'\n",
            server = test_server().display()
        ),
    );
    assert_success(&setup.run(&setup.main_worktree, &["env", "web"]));
    assert_success(&setup.run(&setup.main_worktree, &["up", "squatter"]));
    assert!(listens(port));

    let document = problems(&setup.doctor());

    let main = setup.main_worktree.display();
    let message = message(&document, "leased_ports");
    assert!(
        message.ends_with(&format!(" procly-test-server, which service squatter of {main} runs")),
        "{message}"
    );
    let down = format!("cd {main} && procly down squatter");
    assert_eq!(check(&document, "leased_ports")["fix"], json!(down));
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    assert!(!prompt.contains("Procly did not start"), "{prompt}");
    assert!(prompt.contains(&format!("- {down}\n")), "{prompt}");
}

#[test]
fn a_group_of_procly_on_a_leased_port_is_named_by_the_name_of_the_group() {
    let setup = Setup::healthy();
    let port = free_port();
    write(
        &setup.main_worktree,
        "procly.toml",
        &format!(
            "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {port} }}\n\
             [services.api]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {api} }}\n\
             [services.dev]\ncovers = ['api']\nrun = '{server} --port $PORT_API_HTTP --also {port}'\n",
            server = test_server().display(),
            api = free_port()
        ),
    );
    assert_success(&setup.run(&setup.main_worktree, &["env", "web"]));
    assert_success(&setup.run(&setup.main_worktree, &["up", "dev"]));
    eventually("the Group to listen", || listens(port));

    let document = problems(&setup.doctor());

    let main = setup.main_worktree.display();
    let message = message(&document, "leased_ports");
    assert!(
        message.ends_with(&format!(" procly-test-server, which service dev of {main} runs")),
        "{message}"
    );
}

/// A second Repository next to the Main worktree whose Pinned branch `develop` holds a Lease, removed since with its
/// Worktrees. Returns its root and the port.
fn removed_repository(setup: &Setup, branch: &str) -> (PathBuf, u16) {
    setup.procly.narrow_range();
    let gone = git_repository(setup.procly.scratch(), "gone");
    let worktree = gone.with_file_name("gone-worktree");
    git(
        &gone,
        &["worktree", "add", "--quiet", "-b", branch, &worktree.to_string_lossy()],
    );
    write(
        &worktree,
        "procly.toml",
        &format!(
            "[services.web]\nrun = 'exec true'\nports = {{ http = {} }}\n[pinned.develop]\n",
            free_port()
        ),
    );
    let port = printed_lease(setup, &worktree, "PORT_HTTP");
    let gone = gone.canonicalize().expect("canonicalize the Repository");
    std::fs::remove_dir_all(&worktree).expect("remove the Worktree");
    std::fs::remove_dir_all(&gone).expect("remove the Repository");
    (gone, port)
}

#[test]
fn the_lease_of_a_pinned_branch_of_a_removed_repository_is_named_with_the_repository() {
    let setup = Setup::healthy();
    let (gone, port) = removed_repository(&setup, "develop");
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());

    assert_eq!(
        message(&document, "leased_ports"),
        format!(
            "lease web.http port {port} of the Pinned branch develop of the removed Repository {} is held by process \
             {} procly-test-server, which Procly did not start",
            gone.display(),
            server.0.id()
        )
    );
}

#[test]
fn the_lease_of_a_worktree_of_a_removed_repository_is_named_with_the_repository() {
    let setup = Setup::healthy();
    let (gone, port) = removed_repository(&setup, "feature");
    let server = ForeignServer::start(&setup.main_worktree, port);

    let document = problems(&setup.doctor());

    assert_eq!(
        message(&document, "leased_ports"),
        format!(
            "lease web.http port {port} of {} of the removed Repository {} is held by process {} procly-test-server, \
             which Procly did not start",
            gone.with_file_name("gone-worktree").display(),
            gone.display(),
            server.0.id()
        )
    );
}

#[test]
fn another_service_listening_on_the_lease_of_a_pinned_branch_is_a_problem() {
    let setup = Setup::healthy();
    let (develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    let configuration = std::fs::read_to_string(develop.join("procly.toml")).expect("read the configuration");
    write(
        &develop,
        "procly.toml",
        &format!(
            "{configuration}[services.squatter]\nrun = '{} --port {port}'\n",
            test_server().display()
        ),
    );
    assert_success(&setup.run(&develop, &["up", "squatter"]));
    assert!(listens(port));

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "failed");
    let message = message(&document, "leased_ports");
    assert!(message.starts_with(&develop_lease_held(port)), "{message}");
    let named = format!(", which service squatter of {} runs", develop.display());
    assert!(message.ends_with(&named), "{message}");
}

#[test]
fn a_service_reattached_on_the_lease_of_a_pinned_branch_its_worktree_has_since_left_is_no_foreign_process() {
    let setup = Setup::healthy();
    let (develop, port) = pinned_develop(&setup, &format!("ports = {{ http = {} }}", free_port()));
    assert_success(&setup.run(&develop, &["up", "web"]));
    git(&develop, &["switch", "--quiet", "--create", "feature"]);
    setup.procly.kill_daemon();
    assert_success(&setup.run(&develop, &["status"]));
    assert!(listens(port));

    let document = json_succeeded(&setup.doctor());

    assert_eq!(status(&document, "leased_ports"), "passed");
}

#[test]
fn the_orphans_of_a_removed_worktree_are_a_problem_with_the_gc_command_that_lists_them() {
    let setup = Setup::healthy();
    let port = free_port();
    setup.declare_web(port);
    git(&setup.main_worktree, &["add", "procly.toml"]);
    git(&setup.main_worktree, &["commit", "--quiet", "--message", "declare web"]);
    let feature = git_worktree_add(&setup.main_worktree, "app-feature");
    assert_success(&setup.run(&feature, &["up", "web"]));
    assert_success(&setup.run(&feature, &["down", "web"]));
    git(
        &setup.main_worktree,
        &["worktree", "remove", "--force", &feature.to_string_lossy()],
    );

    let output = setup.doctor();

    let document = problems(&output);
    assert_eq!(status(&document, "orphans"), "failed");
    assert!(
        message(&document, "orphans").ends_with("left by removed Worktrees"),
        "{}",
        message(&document, "orphans")
    );
    assert_eq!(check(&document, "orphans")["fix"], json!("procly gc"));
    // Doctor lists, it does not collect: the Orphans are still there for the command it named.
    let gc = setup.run(&setup.main_worktree, &["gc"]);
    assert_success(&gc);
    assert!(stdout(&gc).contains("lease web.http"), "{}", stdout(&gc));
}

#[test]
fn portless_is_skipped_unless_the_settings_turn_it_on() {
    let setup = Setup::healthy();
    setup.declare_web(free_port());

    let document = json_succeeded(&setup.doctor());

    assert_eq!(status(&document, "portless"), "skipped");
    assert_eq!(
        message(&document, "portless"),
        "settings.portless is not on, nothing calls portless"
    );
}

#[test]
fn a_missing_portless_is_a_problem_when_portless_is_on_with_the_command_that_installs_it() {
    let setup = Setup::healthy();
    std::fs::remove_file(setup.bin.join("portless")).expect("remove the fake portless");
    // The directories of a real portless are left out, so that the check does not find the developer's.
    let path = std::env::var("PATH").unwrap_or_default();
    let usual = std::env::split_paths(&path).filter(|dir| !dir.join("portless").exists());
    let path = std::env::join_paths(std::iter::once(setup.bin.clone()).chain(usual)).expect("join the PATH");

    let output = setup
        .command(&setup.main_worktree)
        .env("PATH", path)
        .args(["doctor", "--json"])
        .output()
        .expect("the procly binary runs");

    let document = problems(&output);
    assert_eq!(status(&document, "portless"), "failed");
    assert_eq!(
        message(&document, "portless"),
        "settings.portless is on and portless is not on the PATH, `procly up` makes no alias"
    );
    assert_eq!(
        check(&document, "portless")["fix"],
        json!("npm install --global portless")
    );
}

#[test]
fn a_portless_alias_no_lease_holds_is_a_problem_with_the_command_that_removes_it() {
    let setup = Setup::healthy();
    let feature = git_worktree_add(&setup.main_worktree, "app-feature");
    write(
        &feature,
        "procly.toml",
        &std::fs::read_to_string(setup.main_worktree.join("procly.toml")).expect("read"),
    );
    assert_success(&setup.run(&feature, &["up", "web"]));
    assert_success(&setup.run(&feature, &["down", "web"]));
    // The proxy is down when the Worktree is released: the Lease goes and the alias stays.
    write(&setup.bin, "fail-remove", "");
    assert_success(&setup.run(&feature, &["worktree", "release"]));

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "portless_aliases"), "failed");
    assert!(
        message(&document, "portless_aliases").starts_with("the Portless alias app-feature.web points to port "),
        "{}",
        message(&document, "portless_aliases")
    );
    assert_eq!(
        check(&document, "portless_aliases")["fix"],
        json!("portless alias --remove app-feature.web")
    );
    // Doctor ran none of it.
    let calls = std::fs::read_to_string(setup.bin.join("portless-calls")).expect("the fake portless was called");
    assert_eq!(calls.matches("--remove").count(), 1, "{calls}");
}

#[test]
fn the_text_of_a_problem_gives_its_fix_and_the_exit_code_is_7() {
    let setup = Setup::healthy();
    write(setup.procly.state_dir(), "leases.json", "this is not json");

    let output = setup.run(&setup.main_worktree, &["doctor"]);

    assert_eq!(output.status.code(), Some(7), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("failed  state_documents: cannot parse "), "{text}");
    assert!(text.contains("        fix: mv "), "{text}");
    assert!(text.contains("skipped orphans: "), "{text}");
    assert!(
        stderr(&output)
            .starts_with("procly: 1 check failed, the commands above fix or diagnose them and doctor ran none"),
        "{}",
        stderr(&output)
    );
}

/// Every file under `dir` with its content, but for the sockets, locks and logs of a running Daemon and the log of
/// the fake session manager.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).expect("read the directory") {
            let path = entry.expect("read the entry").path();
            if path.is_dir() {
                if path.file_name().is_none_or(|name| name != ".git") {
                    pending.push(path);
                }
            } else if path.file_name().is_some_and(|name| name != "calls")
                && !matches!(
                    path.extension().and_then(|extension| extension.to_str()),
                    Some("sock" | "lock" | "log" | "pid")
                )
            {
                files.insert(path.clone(), std::fs::read(&path).unwrap_or_default());
            }
        }
    }
    files
}

#[test]
fn doctor_changes_nothing_in_the_repository_the_state_directory_or_the_home() {
    let setup = Setup::healthy();
    write(setup.procly.state_dir(), "off.json", "this is not json");
    // Setup::healthy starts the Daemon, so that the runs below find it running and doctor has nothing to start.
    problems(&setup.doctor());
    let scratch = setup.procly.scratch();
    std::fs::remove_file(setup.bin.join("calls")).expect("forget the calls of the installation");
    let before = (snapshot(scratch), snapshot(setup.procly.state_dir()));

    problems(&setup.doctor());
    setup.run(&setup.main_worktree, &["doctor"]);

    assert_eq!(before, (snapshot(scratch), snapshot(setup.procly.state_dir())));
    // It asks the session manager whether the unit is loaded, and never to load or unload it.
    let calls = setup.unit_calls();
    assert!(!calls.is_empty(), "doctor asked the session manager about the unit");
    for write in ["bootstrap", "bootout", "enable ", "disable"] {
        assert!(!calls.contains(write), "doctor ran {write}: {calls}");
    }
}

/// A fake `claude` first in the `PATH` of the setup, which logs its directory and the arguments it got to `agent-calls`
/// next to it, prints a line on its standard output and exits with `code`.
fn fake_agent(setup: &Setup, code: i32) -> PathBuf {
    let calls = setup.bin.join("agent-calls");
    let script = format!(
        "#!/bin/sh\nprintf 'directory=%s\\nflag=%s\\nprompt=%s\\n' \"$(pwd)\" \"$1\" \"$2\" >> '{}'\n\
         echo the agent talks\nexit {code}\n",
        calls.display()
    );
    let path = setup.bin.join("claude");
    std::fs::write(&path, script).expect("write the fake agent");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
    calls
}

/// A setup with one failed check, the corrupt `leases.json`, whose fix is the `mv` command that moves it aside.
fn setup_with_a_problem() -> Setup {
    let setup = Setup::healthy();
    write(setup.procly.state_dir(), "leases.json", "this is not json");
    setup
}

#[test]
fn no_agent_runs_without_the_flag_and_the_json_document_carries_the_prompt() {
    let setup = setup_with_a_problem();
    let calls = fake_agent(&setup, 0);

    let output = setup.doctor();

    let document = problems(&output);
    assert!(!calls.exists(), "an agent ran without --agent");
    assert_eq!(document["agent"], json!(null));
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    assert!(prompt.contains("state_documents: cannot parse "), "{prompt}");
    assert!(prompt.contains("- mv "), "{prompt}");
    let text = setup.run(&setup.main_worktree, &["doctor"]);
    assert!(!calls.exists(), "an agent ran without --agent");
    assert!(!stdout(&text).contains("Commands:"), "{}", stdout(&text));
}

#[test]
fn the_agent_gets_the_failed_checks_and_their_fixes_in_its_non_interactive_mode_from_the_current_directory() {
    let setup = setup_with_a_problem();
    let calls = fake_agent(&setup, 0);

    let output = setup.run(&setup.main_worktree, &["doctor", "--agent", "claude"]);

    assert_eq!(output.status.code(), Some(7), "{}", stderr(&output));
    let calls = std::fs::read_to_string(calls).expect("the agent ran");
    let (directory, rest) = calls.split_once('\n').expect("the agent wrote its directory");
    assert_eq!(
        Path::new(directory.strip_prefix("directory=").expect("a directory line"))
            .canonicalize()
            .expect("canonicalize"),
        setup.main_worktree.canonicalize().expect("canonicalize")
    );
    let (flag, prompt) = rest.split_once('\n').expect("the agent wrote its arguments");
    assert_eq!(flag, "flag=-p");
    assert!(prompt.contains("state_documents: cannot parse "), "{prompt}");
    assert!(prompt.contains("- mv "), "{prompt}");
    // Only the failed check is in the prompt, and the prompt is not printed as well.
    assert!(!prompt.contains("docker_compose"), "{prompt}");
    assert!(!stdout(&output).contains("Commands:"), "{}", stdout(&output));
    // What the agent prints goes to stderr, the checks stay alone on stdout.
    assert!(!stdout(&output).contains("the agent talks"), "{}", stdout(&output));
    assert!(stderr(&output).contains("the agent talks"), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("failed  state_documents: "),
        "{}",
        stdout(&output)
    );
}

#[test]
fn no_agent_is_started_when_every_check_passes() {
    let setup = Setup::healthy();
    let calls = fake_agent(&setup, 0);

    let output = setup.run(&setup.main_worktree, &["doctor", "--agent", "claude"]);

    assert_success(&output);
    assert!(!calls.exists(), "an agent ran with nothing to fix");
    assert!(
        stderr(&output).contains("nothing to hand to claude"),
        "{}",
        stderr(&output)
    );

    let json = setup.run(&setup.main_worktree, &["doctor", "--json", "--agent", "claude"]);
    assert_success(&json);
    assert!(!calls.exists(), "an agent ran with nothing to fix");
    let document = json_document(&json);
    assert_eq!(document["prompt"], json!(null));
    assert_eq!(document["agent"], json!(null));
}

#[test]
fn with_json_the_prompt_goes_to_the_agent_and_the_document_names_it_and_stdout_holds_the_document_alone() {
    let setup = setup_with_a_problem();
    let calls = fake_agent(&setup, 0);

    let output = setup.run(&setup.main_worktree, &["doctor", "--json", "--agent", "claude"]);

    assert_eq!(output.status.code(), Some(7), "{}", stderr(&output));
    let document = json_document(&output);
    assert_eq!(document["result"], json!("problems"));
    assert_eq!(document["prompt"], json!(null));
    assert_eq!(document["agent"], json!("claude"));
    assert!(
        std::fs::read_to_string(calls)
            .expect("the agent ran")
            .contains("prompt=")
    );
    assert!(stderr(&output).contains("the agent talks"), "{}", stderr(&output));
}

#[test]
fn an_agent_that_fails_or_is_missing_exits_125() {
    let setup = setup_with_a_problem();
    fake_agent(&setup, 3);

    let failing = setup.run(&setup.main_worktree, &["doctor", "--agent", "claude"]);
    assert_eq!(failing.status.code(), Some(125), "{}", stderr(&failing));
    assert!(stderr(&failing).contains("claude exited with"), "{}", stderr(&failing));

    // Nothing named codex is on this PATH, whatever the developer installed.
    let nowhere = setup.procly.scratch().join("no-bin");
    let missing = setup
        .command(&setup.main_worktree)
        .env("PATH", &nowhere)
        .args(["doctor", "--agent", "codex"])
        .output()
        .expect("the procly binary runs");
    assert_eq!(missing.status.code(), Some(125), "{}", stderr(&missing));
    assert!(stderr(&missing).contains("cannot run codex"), "{}", stderr(&missing));
}

#[test]
fn an_unknown_agent_is_a_usage_error() {
    let setup = Setup::healthy();

    let output = setup.run(&setup.main_worktree, &["doctor", "--agent", "emacs"]);

    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
}

#[test]
fn a_compose_service_whose_declared_compose_file_cannot_be_found_is_a_problem_naming_the_path() {
    let setup = Setup::healthy();
    setup.declare_compose_file("apps/api/docker-compose.yml");
    let root = setup.main_worktree.canonicalize().expect("the Worktree exists");

    let document = problems(&setup.doctor());

    assert_eq!(status(&document, "compose_file"), "failed");
    let text = message(&document, "compose_file");
    assert!(
        text.contains(&format!(
            "{} does not exist, the compose file settings.compose_file declares",
            root.join("apps/api/docker-compose.yml").display()
        )),
        "{text}"
    );
    assert_eq!(
        check(&document, "compose_file")["fix"],
        json!(format!("${{EDITOR:-vi}} {}", root.join("procly.toml").display()))
    );

    let api = setup.main_worktree.join("apps/api");
    std::fs::create_dir_all(&api).expect("create the directory of the compose file");
    write(
        &api,
        "docker-compose.yml",
        "services:\n  postgres:\n    image: postgres\n",
    );
    let document = json_succeeded(&setup.doctor());
    assert_eq!(status(&document, "compose_file"), "passed", "{document}");
}

#[test]
fn without_the_setting_a_repository_whose_compose_file_comes_from_compose_file_in_its_env_file_is_healthy() {
    let setup = Setup::healthy();
    setup.declare_compose_file(None);
    std::fs::remove_file(setup.main_worktree.join("compose.yaml")).expect("remove the compose file");
    let api = setup.main_worktree.join("apps/api");
    std::fs::create_dir_all(&api).expect("create the directory of the compose file");
    write(
        &api,
        "docker-compose.yml",
        "services:\n  postgres:\n    image: postgres\n",
    );
    write(
        &setup.main_worktree,
        ".env",
        "COMPOSE_FILE=apps/api/docker-compose.yml\n",
    );

    let output = setup.doctor();

    let document = json_succeeded(&output);
    assert_eq!(status(&document, "compose_file"), "skipped", "{document}");
    assert_eq!(check(&document, "compose_file")["fix"], Value::Null);
    // The hint stays, as information only.
    assert!(
        message(&document, "compose_file")
            .contains("`compose_file = \"apps/api/docker-compose.yml\"` in the [settings] of procly.toml"),
        "{document}"
    );
}

#[test]
fn the_guard_of_a_local_install_is_checked_in_the_personal_settings() {
    let setup = Setup::healthy();
    // The healthy setup installs the Guard in the settings of the Repository, where it would stay.
    assert_success(&setup.run(&setup.main_worktree, &["eject"]));
    assert_success(&setup.run(&setup.main_worktree, &["agent", "install", "--local"]));

    let document = json_succeeded(&setup.doctor());

    assert_eq!(status(&document, "guard"), "passed", "{document}");
    assert!(
        message(&document, "guard").contains(".claude/settings.local.json"),
        "{}",
        message(&document, "guard")
    );
}

#[test]
fn a_guard_gone_from_the_personal_settings_fails_with_the_local_install_as_fix() {
    let setup = Setup::healthy();
    assert_success(&setup.run(&setup.main_worktree, &["eject"]));
    assert_success(&setup.run(&setup.main_worktree, &["agent", "install", "--local"]));
    std::fs::remove_file(setup.main_worktree.join(".claude/settings.local.json")).expect("remove the settings");

    let document = json_document(&setup.doctor());

    assert_eq!(status(&document, "guard"), "failed", "{document}");
    assert_eq!(
        check(&document, "guard")["fix"],
        "procly agent install --local",
        "{document}"
    );
}

#[test]
fn the_guard_of_codex_warns_when_codex_does_not_trust_the_worktree() {
    let setup = Setup::healthy();
    let codex = setup.home.join(".codex");
    std::fs::create_dir_all(&codex).expect("create the Codex home");
    std::fs::write(
        codex.join("config.toml"),
        "[projects.\"/elsewhere\"]\ntrust_level = \"trusted\"\n",
    )
    .expect("write the Codex config");

    let untrusted = json_document(&setup.doctor());
    assert_eq!(status(&untrusted, "guard_codex"), "warning", "{untrusted}");
    assert!(
        message(&untrusted, "guard_codex").contains("does not trust"),
        "{untrusted}"
    );

    let trusted = format!(
        "[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
        setup.main_worktree.display()
    );
    std::fs::write(codex.join("config.toml"), trusted).expect("write the Codex config");

    let document = json_succeeded(&setup.doctor());
    assert_eq!(status(&document, "guard_codex"), "passed", "{document}");
    assert!(message(&document, "guard_codex").contains("/hooks"), "{document}");
}

#[test]
fn a_guard_of_cursor_that_left_its_file_fails_with_the_install_as_fix() {
    let setup = Setup::healthy();
    write(
        &setup.main_worktree,
        ".cursor/hooks.json",
        r#"{"version":1,"hooks":{}}"#,
    );

    let document = json_document(&setup.doctor());

    assert_eq!(status(&document, "guard_cursor"), "failed", "{document}");
    assert_eq!(
        check(&document, "guard_cursor")["fix"],
        "procly agent install --agent cursor",
        "{document}"
    );
}

/// Moves the `procly.toml` of the Repository to its `procly.local.toml`, so that it declares its Services there alone.
fn declared_locally(setup: &Setup) {
    std::fs::rename(
        setup.main_worktree.join("procly.toml"),
        setup.main_worktree.join("procly.local.toml"),
    )
    .expect("move the configuration");
}

#[test]
fn a_configuration_in_procly_local_toml_alone_is_checked_like_procly_toml() {
    let setup = Setup::healthy();
    declared_locally(&setup);

    let document = json_succeeded(&setup.doctor());

    for name in ["configuration", "compose_file", "portless"] {
        assert_eq!(status(&document, name), "passed", "{name}: {document}");
    }
    assert!(
        message(&document, "configuration").contains("procly.local.toml is valid"),
        "{}",
        message(&document, "configuration")
    );
}

#[test]
fn an_invalid_procly_local_toml_fails_with_the_command_that_opens_it() {
    let setup = Setup::healthy();
    declared_locally(&setup);
    let file = setup.main_worktree.join("procly.local.toml");
    let declared = std::fs::read_to_string(&file).expect("read the configuration");
    write(
        &setup.main_worktree,
        "procly.local.toml",
        &format!("{declared}typo = true\n"),
    );

    let document = json_document(&setup.doctor());

    assert_eq!(status(&document, "configuration"), "failed", "{document}");
    assert_eq!(
        check(&document, "configuration")["fix"],
        format!("${{EDITOR:-vi}} {}", file.display()),
        "{document}"
    );
}

#[test]
fn a_compose_file_declared_in_procly_local_toml_alone_is_looked_for() {
    let setup = Setup::healthy();
    setup.declare_compose_file("missing/compose.yaml");
    declared_locally(&setup);

    let document = json_document(&setup.doctor());

    assert_eq!(status(&document, "compose_file"), "failed", "{document}");
    assert_eq!(
        check(&document, "compose_file")["fix"],
        format!(
            "${{EDITOR:-vi}} {}",
            setup.main_worktree.join("procly.local.toml").display()
        ),
        "{document}"
    );
}

#[test]
fn both_configuration_files_are_named_when_both_are_valid() {
    let setup = Setup::healthy();
    write(
        &setup.main_worktree,
        "procly.local.toml",
        "[settings]\nhealth_timeout = \"2m\"\n",
    );

    let document = json_succeeded(&setup.doctor());

    let text = message(&document, "configuration");
    assert!(text.contains("procly.toml and "), "{text}");
    assert!(
        text.contains("procly.local.toml are valid and their Drivers load"),
        "{text}"
    );
}

/// Puts `text` in place of the instruction file of the Main worktree, and runs `doctor` with no Daemon.
fn doctor_with_instructions(setup: &Setup, text: &str) -> Value {
    write(&setup.main_worktree, "AGENTS.md", text);
    setup.procly.stop_daemon();
    let document = json_document(&setup.doctor());
    assert_eq!(status(&document, "daemon"), "failed", "no Daemon runs");
    document
}

#[test]
fn a_rules_block_of_a_past_release_is_a_warning_with_the_command_that_updates_it() {
    let setup = Setup::new();
    setup.declare_web(free_port());
    let file = setup.main_worktree.join("AGENTS.md");

    // The declaration names `web` alone, so even the block of today is out of date here.
    for (release, block) in common::released::RELEASED_RULES {
        assert_success(&setup.run(&setup.main_worktree, &["status"]));
        let document = doctor_with_instructions(&setup, block);

        assert_eq!(status(&document, "rules"), "warning", "{release}: {document}");
        assert_eq!(check(&document, "rules")["fix"], json!("procly agent update"));
        assert!(
            message(&document, "rules").contains(&file.display().to_string()),
            "{document}"
        );
    }

    assert_success(&setup.run(&setup.main_worktree, &["agent", "update"]));
    let document = json_document(&setup.doctor());
    assert_eq!(status(&document, "rules"), "passed", "{document}");
}

#[test]
fn a_rules_block_is_out_of_date_by_its_release_alone_and_passes_with_no_daemon_once_updated() {
    let setup = Setup::new();
    // What the blocks of the releases name, so that nothing but their text tells them from the one of today.
    write(
        &setup.main_worktree,
        "procly.toml",
        "[services.worker]\nrun = 'a'\n[services.web]\nrun = 'b'\n[services.api]\nrun = 'c'\n\
         [services.dev]\nrun = 'd'\ncovers = ['web', 'api']\n",
    );
    for (release, block) in common::released::RELEASED_RULES {
        assert_success(&setup.run(&setup.main_worktree, &["status"]));
        let document = doctor_with_instructions(&setup, block);

        let expected = if release == "0.6.0" { "passed" } else { "warning" };
        assert_eq!(status(&document, "rules"), expected, "{release}: {document}");
    }
}

#[test]
fn a_rules_block_that_names_not_every_declared_service_is_a_warning_and_the_exit_code_stays_0() {
    let setup = Setup::healthy();
    let file = setup.main_worktree.join("procly.toml");
    let declared = std::fs::read_to_string(&file).expect("read the configuration");
    write(
        &setup.main_worktree,
        "procly.toml",
        &format!("{declared}\n[services.mail]\nrun = 'node mail.js'\n"),
    );

    let document = json_succeeded(&setup.doctor());

    assert_eq!(status(&document, "rules"), "warning", "{document}");
    assert_eq!(check(&document, "rules")["fix"], json!("procly agent update"));
    assert_success(&setup.run(&setup.main_worktree, &["agent", "update"]));
    assert_eq!(status(&json_succeeded(&setup.doctor()), "rules"), "passed");
}

#[test]
fn an_edited_rules_block_is_a_warning_that_names_no_command_since_an_update_leaves_it_alone() {
    let setup = Setup::new();
    setup.declare_web(free_port());
    assert_success(&setup.run(&setup.main_worktree, &["status"]));
    let edited = common::released::RELEASED_RULES[3]
        .1
        .replace("Never start", "Please avoid starting");

    let document = doctor_with_instructions(&setup, &edited);

    assert_eq!(status(&document, "rules"), "warning", "{document}");
    assert_eq!(check(&document, "rules")["fix"], Value::Null);
    assert!(message(&document, "rules").contains("edited"), "{document}");
}

#[test]
fn the_rules_block_of_a_repository_that_is_off_passes_when_it_says_so() {
    let setup = Setup::new();
    setup.declare_web(free_port());
    assert_success(&setup.run(&setup.main_worktree, &["agent", "install"]));
    let on = std::fs::read_to_string(setup.main_worktree.join("AGENTS.md")).expect("read the instructions");
    assert_success(&setup.run(&setup.main_worktree, &["off"]));
    assert_eq!(status(&json_document(&setup.doctor()), "rules"), "passed");

    // As a checkout of a branch from before the switch leaves it.
    let document = doctor_with_instructions(&setup, &on);

    assert_eq!(status(&document, "rules"), "warning", "{document}");
}

#[test]
fn the_rules_check_is_skipped_without_a_block_and_with_a_configuration_that_cannot_be_read() {
    let setup = Setup::new();
    setup.declare_web(free_port());
    let document = json_document(&setup.doctor());
    assert_eq!(status(&document, "rules"), "skipped", "{document}");
    assert!(message(&document, "rules").contains("`procly agent install`"));

    assert_success(&setup.run(&setup.main_worktree, &["agent", "install"]));
    write(&setup.main_worktree, "procly.toml", "[services.web]\nrunn = 'x'\n");

    let document = problems(&setup.doctor());
    assert_eq!(status(&document, "rules"), "skipped", "{document}");
    assert_eq!(status(&document, "configuration"), "failed");
}

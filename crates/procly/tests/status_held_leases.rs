//! What `status --all` shows of the Leases a process Procly did not start holds the port of, so that the desktop app
//! can show that process when Doctor names it.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use common::{
    Procly, assert_success, eventually, free_port, git, git_repository, git_worktree_add, listens, stdout, test_server,
};
use serde_json::{Value, json};

/// A dev server started outside Procly, stopped when the test ends.
struct ForeignServer(Child);

impl ForeignServer {
    /// Listening on `port` with `dir` as its working directory.
    fn start(dir: &Path, port: u16) -> Self {
        let child = Command::new(test_server())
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

/// A Repository named `name` whose `web` declares `port`, holding the Lease of that port and nothing else.
fn leased_repository(procly: &Procly, name: &str, port: u16) -> PathBuf {
    let main = git_repository(procly.scratch(), name);
    write_config(&main, port, "");
    assert_success(&procly.procly_in(&main, &["env", "web"]));
    main
}

/// Declares `web` on `port` in the Worktree `dir`, with `options` added to the declaration of the port.
fn write_config(dir: &Path, port: u16, options: &str) {
    let declared = if options.is_empty() {
        port.to_string()
    } else {
        format!("{{ port = {port}, {options} }}")
    };
    std::fs::write(
        dir.join("procly.toml"),
        format!(
            "[services.web]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {declared} }}\n",
            test_server().display()
        ),
    )
    .expect("write the config file");
}

/// The status of every Repository, asked from a directory outside any.
fn status_of_all(procly: &Procly) -> Value {
    let output = procly.procly_in(procly.scratch(), &["status", "--all", "--json"]);
    assert_success(&output);
    serde_json::from_str(&stdout(&output)).expect("the status is JSON")
}

/// The Repository of `status` whose Main worktree is `main`.
fn repository_of<'a>(status: &'a Value, main: &Path) -> Option<&'a Value> {
    let git_common_dir = main.join(".git");
    status["repositories"]
        .as_array()
        .expect("the status lists Repositories")
        .iter()
        .find(|repository| repository["git_common_dir"].as_str() == git_common_dir.to_str())
}

/// The status once it lists the Repository of `main` with a Foreign process.
fn status_showing(procly: &Procly, main: &Path) -> Value {
    let mut shown = Value::Null;
    eventually("the Repository to be listed with its Foreign process", || {
        shown = status_of_all(procly);
        repository_of(&shown, main).is_some_and(|repository| repository["worktrees"][0]["foreign"].as_array().is_some())
    });
    shown
}

fn lease(port: u16) -> Value {
    json!({ "service": "web", "port_name": "http", "port": port })
}

/// The Lease `procly env web` takes in the Worktree `dir`.
fn env_port(procly: &Procly, dir: &Path) -> u16 {
    let output = procly.procly_in(dir, &["env", "web"]);
    assert_success(&output);
    let text = stdout(&output);
    text.lines()
        .find_map(|line| line.strip_prefix("export PORT='")?.strip_suffix('\'')?.parse().ok())
        .unwrap_or_else(|| panic!("no PORT in {text}"))
}

/// A Worktree of the Repository of `main` on the branch `name`, which no configuration pins, holding the Lease of
/// `web`, declared as `declared`. Returns it with the leased port.
fn leased_worktree(procly: &Procly, main: &Path, name: &str, declared: u16) -> (PathBuf, u16) {
    let worktree = git_worktree_add(main, name);
    write_config(&worktree, declared, "");
    let port = env_port(procly, &worktree);
    (worktree, port)
}

fn remove_worktree(main: &Path, worktree: &Path) {
    git(main, &["worktree", "remove", "--force", &worktree.to_string_lossy()]);
}

#[test]
fn the_lease_of_a_pinned_branch_a_listed_repository_carries_is_not_listed_apart() {
    let procly = Procly::new();
    procly.narrow_range();
    let declared = free_port();
    let main = git_repository(procly.scratch(), "app");
    write_config(&main, declared, "");
    let config = std::fs::read_to_string(main.join("procly.toml")).expect("read the config file");
    std::fs::write(main.join("procly.toml"), format!("{config}[pinned.develop]\n")).expect("pin develop");
    let develop = git_worktree_add(&main, "develop");
    std::fs::copy(main.join("procly.toml"), develop.join("procly.toml")).expect("copy the config file");
    let port = env_port(&procly, &develop);
    remove_worktree(&main, &develop);
    let _server = ForeignServer::start(&main, port);

    let held = status_showing(&procly, &main);

    let repository = repository_of(&held, &main).expect("the Repository is listed");
    assert_eq!(repository["pinned_leases"], json!([lease(port)]), "{held}");
    assert_eq!(held.get("unlisted_leases"), None, "{held}");
}

#[test]
fn the_process_on_the_port_may_run_outside_the_repository() {
    let procly = Procly::new();
    procly.narrow_range();
    let port = free_port();
    let main = leased_repository(&procly, "app", port);

    let _server = ForeignServer::start(procly.scratch(), port);

    eventually("the Repository to be listed", || {
        repository_of(&status_of_all(&procly), &main).is_some()
    });
}

/// The process of `control` is started after the other ones, so a status that lists its Repository was answered from a
/// look at the system that saw them too.
fn status_after_every_look(procly: &Procly) -> Value {
    let port = free_port();
    let control = leased_repository(procly, "control", port);
    let _server = ForeignServer::start(&control, port);
    status_showing(procly, &control)
}

#[test]
fn a_process_the_configuration_expects_lists_no_repository() {
    let procly = Procly::new();
    procly.narrow_range();
    let (http, port) = (free_port(), free_port());
    let main = git_repository(procly.scratch(), "app");
    std::fs::write(
        main.join("procly.toml"),
        format!(
            "[services.web]\nrun = 'true'\nports = {{ http = {http}, tests = {{ port = {port}, foreign = true }} }}\n\
             health = {{ port = 'http' }}\n"
        ),
    )
    .expect("write the config file");
    assert_success(&procly.procly_in(&main, &["env", "web"]));
    let _runner = ForeignServer::start(&main, port);

    let status = status_after_every_look(&procly);

    assert_eq!(repository_of(&status, &main), None, "{status}");
}

#[test]
fn a_job_of_procly_on_a_leased_port_lists_no_repository() {
    let procly = Procly::new();
    procly.narrow_range();
    let port = free_port();
    let main = leased_repository(&procly, "app", port);
    let command = format!("{} --port {port}", test_server().display());
    assert_success(&procly.procly_in(procly.scratch(), &["run", &command]));
    eventually("the Job to listen", || listens(port));

    let status = status_after_every_look(&procly);

    assert_eq!(repository_of(&status, &main), None, "{status}");
}

#[test]
fn without_all_the_status_lists_neither_the_repository_nor_the_unlisted_leases() {
    let procly = Procly::new();
    procly.narrow_range();
    let port = free_port();
    let main = leased_repository(&procly, "app", port);
    let _server = ForeignServer::start(&main, port);
    status_showing(&procly, &main);

    let output = procly.procly_in(procly.scratch(), &["status", "--json"]);

    assert_success(&output);
    assert_eq!(
        serde_json::from_str::<Value>(&stdout(&output)).expect("the status is JSON"),
        json!({ "schema_version": 1, "repositories": [], "jobs_outside_repositories": [] })
    );
}

#[test]
fn the_leases_of_a_removed_repository_are_listed_apart_and_it_is_not() {
    let procly = Procly::new();
    procly.narrow_range();
    let port = free_port();
    let main = leased_repository(&procly, "app", port);
    let _server = ForeignServer::start(procly.scratch(), port);
    std::fs::remove_dir_all(&main).expect("remove the Repository");

    let status = status_after_every_look(&procly);

    assert_eq!(repository_of(&status, &main), None, "{status}");
    assert_eq!(status["unlisted_leases"], json!([lease(port)]), "{status}");
}

#[test]
fn the_lease_of_a_removed_worktree_is_listed_apart_from_the_worktrees() {
    let procly = Procly::new();
    procly.narrow_range();
    let declared = free_port();
    let main = leased_repository(&procly, "app", declared);
    let (worktree, port) = leased_worktree(&procly, &main, "app-other", declared);
    let before = status_of_all(&procly);
    assert_eq!(
        before["unlisted_leases"],
        json!([lease(declared), lease(port)]),
        "no Repository is listed yet: {before}"
    );

    remove_worktree(&main, &worktree);
    let server = ForeignServer::start(&main, port);
    let held = status_showing(&procly, &main);

    assert_eq!(held["unlisted_leases"], json!([lease(port)]), "{held}");
    let worktrees = repository_of(&held, &main).expect("the Repository is listed")["worktrees"]
        .as_array()
        .expect("the status lists Worktrees");
    assert_eq!(worktrees.len(), 1, "{held}");
    assert_eq!(worktrees[0]["leases"], json!([lease(declared)]), "{held}");
    assert_eq!(worktrees[0]["foreign"][0]["ports"], json!([port]), "{held}");
    drop(server);
}

#[test]
fn a_repository_with_only_leases_is_listed_while_a_foreign_process_holds_one_of_its_ports() {
    let procly = Procly::new();
    procly.narrow_range();
    let port = free_port();
    let main = leased_repository(&procly, "app", port);
    let free = status_of_all(&procly);
    assert_eq!(repository_of(&free, &main), None, "{free}");

    let server = ForeignServer::start(&main, port);
    let held = status_showing(&procly, &main);

    let worktree = &repository_of(&held, &main).expect("the Repository is listed")["worktrees"][0];
    assert_eq!(worktree["leases"], json!([lease(port)]), "{held}");
    assert_eq!(worktree["foreign"][0]["ports"], json!([port]), "{held}");

    drop(server);
    eventually("the Repository to leave the status", || {
        repository_of(&status_of_all(&procly), &main).is_none()
    });
}

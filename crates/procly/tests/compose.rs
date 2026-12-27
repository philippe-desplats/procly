//! Compose services in Shared mode. The tests marked Docker drive a real engine and skip themselves when
//! `docker compose` v2 is unavailable, they start containers of projects named by the test and remove them at the end.

mod common;

use std::io::{BufRead as _, BufReader};
use std::net::{Ipv6Addr, TcpListener};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::{
    DEADLINE, DOCKER_DEADLINE, Procly, assert_success, eventually, free_port, git, git_repository, git_worktree_add,
    json_succeeded, listens, require_docker, stderr, stdout, test_server, wait_until_host_port_answers,
    wait_until_host_port_closes,
};

/// A compose file running a TCP listener in `alpine`, which is small and carries a `nc` that serves many clients.
/// The port comes from `DB_PORT`, and the data lives in a named volume.
fn compose_file(project: &str) -> String {
    format!(
        "name: {project}\nservices:\n  db:\n    image: alpine\n    init: true\n    command: [\"nc\", \"-lk\", \"-p\", \"80\", \"-e\", \"/bin/cat\"]\n    \
         ports:\n      - \"${{DB_PORT:-1}}:80\"\n    volumes:\n      - data:/data\nvolumes:\n  data:\n"
    )
}

/// The compose file of [`compose_file`], whose container prints a marker before it listens.
fn talking_compose_file(project: &str) -> String {
    compose_file(project).replace(
        "command: [\"nc\", \"-lk\", \"-p\", \"80\", \"-e\", \"/bin/cat\"]",
        "command: [\"sh\", \"-c\", \"echo procly-logs-marker; exec nc -lk -p 80 -e /bin/cat\"]",
    )
}

/// The `procly.toml` of a Repository whose service `db` is the compose service `db`.
fn config(port: u16, extra: &str) -> String {
    format!(
        "[services.db]\ncompose = \"db\"\nports = {{ db = {port} }}\nenv = {{ DB_PORT = \"{{services.db.ports.db}}\" }}\n{extra}"
    )
}

/// Removes the containers, network and volumes of a test project when the test ends, passed or failed.
struct Project {
    name: String,
    dir: PathBuf,
}

impl Project {
    fn try_docker(&self, args: &[&str]) -> std::io::Result<std::process::Output> {
        Command::new("docker")
            .args(["compose", "-p", &self.name])
            .args(args)
            .current_dir(&self.dir)
            .env("DB_PORT", "1")
            .output()
    }

    fn docker(&self, args: &[&str]) -> std::process::Output {
        self.try_docker(args).expect("docker runs")
    }

    /// The id of the container of service `db`, running or not, empty when there is none.
    fn container(&self) -> String {
        stdout(&self.docker(&["ps", "-a", "-q", "db"])).trim().to_owned()
    }

    fn is_running(&self) -> bool {
        stdout(&self.docker(&["ps", "--status", "running", "--services"]))
            .lines()
            .any(|service| service == "db")
    }

    fn volume_exists(&self) -> bool {
        Command::new("docker")
            .args(["volume", "inspect", &format!("{}_data", self.name)])
            .output()
            .expect("docker runs")
            .status
            .success()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        // A test that needs no Docker never started anything, and may run where Docker is absent.
        let _ = self.try_docker(&["down", "--volumes", "--remove-orphans"]);
    }
}

/// A Repository with a compose file, a `procly.toml` and a second Worktree, in a project of its own.
struct Fixture {
    // First, so that the containers are removed while the working directories still exist.
    project: Project,
    procly: Procly,
    main: PathBuf,
    other: PathBuf,
    port: u16,
}

fn fixture(extra: &str) -> Fixture {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let procly = Procly::with_clock();
    let name = format!("pcl-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    std::fs::write(main.join("compose.yaml"), compose_file(&name)).expect("write the compose file");
    std::fs::write(main.join("procly.toml"), config(port, extra)).expect("write the config");
    git(&main, &["add", "."]);
    git(&main, &["commit", "--quiet", "--message", "compose"]);
    let other = git_worktree_add(&main, "app-feature");
    Fixture {
        procly,
        project: Project {
            name,
            dir: main.clone(),
        },
        main,
        other,
        port,
    }
}

#[test]
fn docker_up_starts_the_service_through_the_unmodified_compose_file_on_its_lease() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let compose_before = std::fs::read(fixture.main.join("compose.yaml")).unwrap();

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&output);
    let port = fixture.port;
    assert_eq!(stdout(&output), format!("db started db port {port}\n"));
    // The compose file read `DB_PORT`, so the container is reachable on the Lease and nowhere else.
    assert!(listens(port), "nothing listens on {port}");
    assert_eq!(
        std::fs::read(fixture.main.join("compose.yaml")).unwrap(),
        compose_before
    );
    assert!(
        stdout(&fixture.procly.procly_in(&fixture.main, &["up", "db"])).contains("db reused"),
        "the second up did not reuse the running container"
    );
}

#[test]
fn docker_status_gives_no_url_to_a_compose_service_whose_port_has_no_known_scheme() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));

    let text = stdout(&fixture.procly.procly_in(&fixture.main, &["status"]));
    let json = json_succeeded(&fixture.procly.procly_in(&fixture.main, &["status", "--json"]));

    assert!(!text.contains("://"), "{text}");
    assert!(!json.to_string().contains("\"urls\""), "{json}");
}

#[test]
fn docker_2_worktrees_share_one_container_on_one_port() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let container = fixture.project.container();
    assert!(!container.is_empty(), "no container after up");

    let output = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_success(&output);
    let port = fixture.port;
    assert_eq!(stdout(&output), format!("db reused db port {port}\n"));
    // The same container, not one recreated under the first Worktree.
    assert_eq!(fixture.project.container(), container);
    assert!(fixture.project.is_running());
}

#[test]
fn docker_the_container_stops_after_the_grace_period_once_no_worktree_needs_it_and_keeps_its_volume() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let container = fixture.project.container();

    let first = fixture.procly.procly_in(&fixture.main, &["down", "db"]);
    assert_success(&first);
    assert_eq!(stdout(&first), "db released, 1 other Worktree still needs it\n");
    // One Worktree still needs it, however long the others waited.
    fixture.procly.advance_clock(Duration::from_mins(10));
    assert!(fixture.project.is_running());

    let last = fixture.procly.procly_in(&fixture.other, &["down", "db"]);
    assert_success(&last);
    assert_eq!(
        stdout(&last),
        "db released, it stops after 1m unless a Worktree needs it again\n"
    );
    fixture.procly.advance_clock(Duration::from_secs(59));
    assert!(fixture.project.is_running(), "stopped before the Grace period ended");

    fixture.procly.advance_clock(Duration::from_secs(2));
    eventually("the container to stop after the Grace period", || {
        !fixture.project.is_running()
    });
    // Stopped, never removed, and the data stays.
    assert_eq!(fixture.project.container(), container);
    assert!(fixture.project.volume_exists());
    wait_until_host_port_closes(fixture.port);
}

#[test]
fn docker_an_up_during_the_grace_period_keeps_the_container_running() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    fixture.procly.advance_clock(Duration::from_secs(30));

    let output = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_success(&output);
    assert!(stdout(&output).starts_with("db reused "));
    // Well past the Grace period the first release started, a Worktree needs it again.
    fixture.procly.advance_clock(Duration::from_mins(10));
    std::thread::sleep(Duration::from_millis(500));
    assert!(fixture.project.is_running());
    assert!(listens(fixture.port));
}

#[test]
fn docker_the_lease_of_a_running_container_does_not_expire() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));

    // Past the 30 days a Lease no Service uses is kept, while the container runs all along.
    fixture.procly.advance_clock(Duration::from_hours(31 * 24));
    // The declared port moves, so that a Lease that had expired would be granted again on the new one.
    std::fs::write(fixture.main.join("procly.toml"), config(free_port(), "")).expect("write the config");
    let output = fixture.procly.procly_in(&fixture.main, &["env", "db"]);

    assert_success(&output);
    assert!(
        stdout(&output).contains(&format!("export DB_PORT='{port}'\n")),
        "{}",
        stdout(&output)
    );
    assert!(fixture.project.is_running());
    assert!(listens(port));
}

#[test]
fn docker_a_process_service_starts_the_compose_service_it_needs_first() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let web_port = free_port();
    std::fs::write(
        fixture.main.join("procly.local.toml"),
        format!(
            "[services.web]\nrun = \"{} --port {{ports.http}}\"\nports = {{ http = {web_port} }}\nneeds = [\"db\"]\n",
            test_server().display()
        ),
    )
    .expect("write the config");

    let output = fixture.procly.procly_in(&fixture.main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web started http://localhost:{web_port} port {web_port}\n")
    );
    let port = fixture.port;
    assert_eq!(stderr(&output), format!("db started db port {port} (needed by web)\n"));
    assert!(fixture.project.is_running());
}

#[test]
fn docker_down_without_a_service_releases_every_compose_service_of_the_worktree() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));

    let output = fixture.procly.procly_in(&fixture.main, &["down"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        "db released, it stops after 10m unless a Worktree needs it again\n"
    );
    let again = fixture.procly.procly_in(&fixture.main, &["down", "db"]);
    assert_eq!(stdout(&again), "db not running\n");
}

#[test]
fn docker_a_worktree_release_lets_go_of_the_compose_service_like_down_and_keeps_the_lease_its_container_runs_on() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let container = fixture.project.container();

    let other = fixture.procly.procly_in(&fixture.other, &["worktree", "release"]);
    assert_success(&other);
    assert_eq!(stdout(&other), "db released, 1 other Worktree still needs it\n");
    fixture.procly.advance_clock(Duration::from_mins(10));
    assert!(fixture.project.is_running());

    // The container holds the Leases of the Main worktree, which stay while it runs out its Grace period.
    let main = fixture.procly.procly_in(&fixture.main, &["worktree", "release"]);
    assert_success(&main);
    let port = fixture.port;
    assert_eq!(
        stdout(&main),
        format!(
            "db released, it stops after 1m unless a Worktree needs it again\n\
             lease db.db port {port} kept, its container still runs\n"
        )
    );
    fixture.procly.advance_clock(Duration::from_secs(59));
    assert!(fixture.project.is_running(), "stopped before the Grace period ended");
    fixture.procly.advance_clock(Duration::from_secs(2));
    eventually("the container to stop after the Grace period", || {
        !fixture.project.is_running()
    });
    assert_eq!(fixture.project.container(), container);
    assert!(fixture.project.volume_exists());
}

#[test]
fn docker_a_dry_run_of_a_worktree_release_tells_what_it_would_let_go_of_and_schedules_no_stop() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let port = fixture.port;

    let other = fixture
        .procly
        .procly_in(&fixture.other, &["worktree", "release", "--dry-run"]);
    assert_success(&other);
    assert_eq!(stdout(&other), "db would release, 1 other Worktree still needs it\n");
    // The Worktree is still counted, so that the real release says the same.
    let real = fixture.procly.procly_in(&fixture.other, &["worktree", "release"]);
    assert_eq!(stdout(&real), "db released, 1 other Worktree still needs it\n");

    let main = fixture
        .procly
        .procly_in(&fixture.main, &["worktree", "release", "--dry-run"]);
    assert_success(&main);
    assert_eq!(
        stdout(&main),
        format!(
            "db would release, it would stop after 1m unless a Worktree needs it again\n\
             lease db.db port {port} kept, its container still runs\n"
        )
    );
    // No stop was scheduled: the container outlives the Grace period of a release that never ran.
    fixture.procly.advance_clock(Duration::from_mins(5));
    assert!(fixture.project.is_running(), "a dry run scheduled a stop");
    let real = fixture.procly.procly_in(&fixture.main, &["worktree", "release"]);
    assert_eq!(
        stdout(&real),
        format!(
            "db released, it stops after 1m unless a Worktree needs it again\n\
             lease db.db port {port} kept, its container still runs\n"
        )
    );
}

#[test]
fn docker_a_compose_file_that_does_not_publish_the_lease_is_refused() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    // The compose file interpolates `DB_PORT`, which the config sets to anything but the Lease.
    std::fs::write(
        fixture.main.join("procly.local.toml"),
        "[services.db.env]\nDB_PORT = \"1\"\n",
    )
    .unwrap();

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("does not publish"), "{message}");
    assert!(message.contains("PORT_DB"), "{message}");
    assert!(fixture.project.container().is_empty(), "a container was created");
}

#[test]
fn docker_a_service_missing_from_the_compose_file_is_refused() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    std::fs::write(
        fixture.main.join("procly.local.toml"),
        "[services.db]\ncompose = \"missing\"\n",
    )
    .unwrap();

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(output.status.code(), Some(125));
    assert!(stderr(&output).contains("no service missing in the compose file"));
}

/// Runs `procly up db` in a Repository without Docker, with `bin` as the only directory docker may be found in.
fn up_with_path(path: &str, setup: impl FnOnce(&Path)) -> std::process::Output {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    std::fs::write(main.join("procly.toml"), config(free_port(), "")).expect("write the config");
    let bin = procly.scratch().join("bin");
    std::fs::create_dir(&bin).expect("create the bin directory");
    setup(&bin);
    // The Daemon takes the PATH of the command that starts it, and needs git.
    assert_success(&procly.procly_in(&main, &["status"]));
    procly
        .command()
        .current_dir(&main)
        .env("PATH", path.replace("{bin}", &bin.to_string_lossy()))
        .args(["up", "db"])
        .output()
        .expect("the procly binary runs")
}

#[test]
fn every_worktree_sees_the_leases_of_the_main_worktree_for_a_compose_service() {
    let fixture = fixture("");
    let port = fixture.port;

    for dir in [&fixture.main, &fixture.other] {
        let output = fixture.procly.procly_in(dir, &["env", "db"]);

        assert_success(&output);
        let exports = stdout(&output);
        assert!(exports.contains(&format!("DB_PORT='{port}'")), "{exports}");
        assert!(exports.contains(&format!("PORT_DB='{port}'")), "{exports}");
    }
}

#[test]
fn a_pinned_branch_does_not_move_the_leases_of_a_compose_service() {
    let pinned = free_port();
    // `app-feature` is the branch git creates for the second Worktree.
    let fixture = fixture(&format!("[pinned.app-feature.ports]\ndb = {{ db = {pinned} }}\n"));
    let port = fixture.port;

    let output = fixture.procly.procly_in(&fixture.other, &["env", "db"]);

    assert_success(&output);
    let exports = stdout(&output);
    assert!(exports.contains(&format!("PORT_DB='{port}'")), "{exports}");
}

#[test]
fn up_without_docker_says_what_to_install() {
    let output = up_with_path("{bin}", |_| {});

    assert_eq!(output.status.code(), Some(125));
    let message = stderr(&output);
    assert!(
        message.contains("docker compose v2 is required by service db"),
        "{message}"
    );
    assert!(message.contains("docker is not on the PATH"), "{message}");
    assert!(
        message.contains("https://docs.docker.com/compose/install/"),
        "{message}"
    );
}

#[test]
fn up_with_docker_but_without_compose_v2_says_what_to_install() {
    let output = up_with_path("{bin}:/usr/bin:/bin", |bin| {
        let docker = bin.join("docker");
        std::fs::write(
            &docker,
            "#!/bin/sh\necho \"docker: 'compose' is not a docker command.\" >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    });

    assert_eq!(output.status.code(), Some(125));
    let message = stderr(&output);
    assert!(
        message.contains("docker compose v2 is required by service db"),
        "{message}"
    );
    assert!(message.contains("'compose' is not a docker command"), "{message}");
    assert!(
        message.contains("https://docs.docker.com/compose/install/"),
        "{message}"
    );
}

/// Runs `procly up db` against a stand-in `docker` that prints `printed` on stderr and fails. The Daemon is started
/// with a `HOME` and a `DOCKER_CONFIG` of its own, and `up` runs with `variables` instead, each one set to its value
/// or absent. `service_env` holds further entries of the `env` table of the Service.
fn up_with_failing_docker(
    printed: &str,
    variables: [(&str, Option<&str>); 2],
    service_env: &str,
) -> std::process::Output {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let toml = config(free_port(), "").replace("env = { ", &format!("env = {{ {service_env}"));
    std::fs::write(main.join("procly.toml"), toml).expect("write the config");
    let bin = procly.scratch().join("bin");
    std::fs::create_dir(&bin).expect("create the bin directory");
    let docker = bin.join("docker");
    std::fs::write(
        &docker,
        format!("#!/bin/sh\ncat >&2 <<'EOF'\n{printed}\nEOF\nexit 125\n"),
    )
    .expect("write the stand-in docker");
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
    let status = procly
        .command()
        .current_dir(&main)
        .env("HOME", procly.scratch().join("daemon-home"))
        .env("DOCKER_CONFIG", procly.scratch().join("daemon-docker"))
        .arg("status")
        .output()
        .expect("the procly binary runs");
    assert_success(&status);
    let mut up = procly.command();
    up.current_dir(&main)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .args(["up", "db"]);
    for (name, value) in variables {
        match value {
            Some(value) => up.env(name, value),
            None => up.env_remove(name),
        };
    }
    up.output().expect("the procly binary runs")
}

#[test]
fn up_with_a_docker_that_finds_no_compose_plugin_names_the_home_and_docker_config_of_the_command() {
    let output = up_with_failing_docker(
        "unknown flag: --short",
        [
            ("HOME", Some("/nowhere/caller")),
            ("DOCKER_CONFIG", Some("/nowhere/caller-docker")),
        ],
        "",
    );

    assert_eq!(output.status.code(), Some(125));
    let message = stderr(&output);
    assert!(
        message.contains(
            "docker compose v2 is required by service db: docker found no compose plugin in the environment of this \
             command, with HOME=/nowhere/caller and DOCKER_CONFIG=/nowhere/caller-docker, the plugin is usually \
             declared in $HOME/.docker/config.json (cliPluginsExtraDirs)"
        ),
        "{message}"
    );
    assert!(
        !message.contains("https://docs.docker.com/compose/install/"),
        "{message}"
    );
}

#[test]
fn up_without_home_nor_docker_config_says_both_are_unset_when_docker_refuses_the_compose_command() {
    // The refusal comes after a blank line and before the usage docker adds.
    let output = up_with_failing_docker(
        "\ndocker: unknown command: docker compose\n\nRun 'docker --help' for more information",
        [("HOME", None), ("DOCKER_CONFIG", None)],
        "",
    );

    assert_eq!(output.status.code(), Some(125));
    let message = stderr(&output);
    assert!(
        message.contains("with HOME=unset and DOCKER_CONFIG=unset,"),
        "{message}"
    );
    assert!(
        !message.contains("https://docs.docker.com/compose/install/"),
        "{message}"
    );
}

#[test]
fn a_docker_config_the_service_sets_is_the_one_named_since_docker_runs_with_it() {
    let output = up_with_failing_docker(
        "unknown flag: --short",
        [
            ("HOME", Some("/nowhere/caller")),
            ("DOCKER_CONFIG", Some("/nowhere/caller-docker")),
        ],
        "DOCKER_CONFIG = \"/nowhere/service-docker\", ",
    );

    let message = stderr(&output);
    assert!(
        message.contains("and DOCKER_CONFIG=/nowhere/service-docker,"),
        "{message}"
    );
}

#[test]
fn up_with_a_docker_failing_for_another_reason_keeps_that_reason_and_the_install_page() {
    // Only the first line tells why docker failed, so the second one is no sign of a missing plugin.
    let output = up_with_failing_docker(
        "permission denied while reading the configuration\nunknown flag: --short",
        [("HOME", Some("/nowhere/caller")), ("DOCKER_CONFIG", None)],
        "",
    );

    assert_eq!(output.status.code(), Some(125));
    let message = stderr(&output);
    assert!(
        message.contains(
            "docker compose v2 is required by service db: permission denied while reading the configuration\n\
             unknown flag: --short, install it from https://docs.docker.com/compose/install/"
        ),
        "{message}"
    );
}

#[test]
fn a_service_that_is_both_a_process_and_a_compose_service_is_refused() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    std::fs::write(
        main.join("procly.toml"),
        "[services.db]\nrun = \"true\"\ncompose = \"db\"\n",
    )
    .unwrap();

    let output = procly.procly_in(&main, &["up", "db"]);

    assert_eq!(output.status.code(), Some(125));
    assert!(stderr(&output).contains("exactly one of `run`"), "{}", stderr(&output));
}

/// Starts the service `db` of the project with plain `docker compose`, run from the directory of the compose file, as
/// an agent bypassing Procly would, publishing it on `port`. Returns once that port answers on the host.
fn compose_up_outside_procly(fixture: &Fixture, port: u16) {
    let output = Command::new("docker")
        .args(["compose", "up", "--detach", "--wait", "db"])
        .current_dir(&fixture.project.dir)
        .env("DB_PORT", port.to_string())
        .output()
        .expect("docker runs");
    assert_success(&output);
    wait_until_host_port_answers(port);
}

/// A container started with plain `docker run`, removed when the test ends, passed or failed.
struct Foreign {
    name: String,
}

impl Foreign {
    /// Runs a container named `name` that does nothing, publishing `port` when given, and then returns once that port
    /// answers on the host.
    fn run(name: &str, port: Option<u16>) -> Self {
        let mut args = vec![
            "run".to_owned(),
            "--detach".to_owned(),
            "--name".to_owned(),
            name.to_owned(),
        ];
        if let Some(port) = port {
            args.extend(["--publish".to_owned(), format!("{port}:80")]);
        }
        args.extend(["alpine".to_owned(), "sleep".to_owned(), "600".to_owned()]);
        let output = Command::new("docker").args(&args).output().expect("docker runs");
        assert_success(&output);
        // Built before the wait, so that the container is removed when the wait fails.
        let foreign = Self { name: name.to_owned() };
        if let Some(port) = port {
            wait_until_host_port_answers(port);
        }
        foreign
    }

    fn is_running(&self) -> bool {
        let output = Command::new("docker")
            .args(["ps", "--quiet", "--filter", &format!("name=^{}$", self.name)])
            .output()
            .expect("docker runs");
        !stdout(&output).trim().is_empty()
    }
}

impl Drop for Foreign {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "--force", &self.name]).output();
    }
}

/// Runs the stop command a conflict printed, which follows `stop it with ` up to the closing backtick.
fn run_stop_command(stderr: &str) {
    let command = stderr
        .split("with `")
        .nth(1)
        .and_then(|rest| rest.split('`').next())
        .unwrap_or_else(|| panic!("no stop command in {stderr}"));
    let output = Command::new("sh").args(["-c", command]).output().expect("sh runs");
    assert_success(&output);
}

#[test]
fn docker_a_container_started_by_plain_docker_compose_with_matching_labels_is_adopted_as_reused() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    compose_up_outside_procly(&fixture, port);
    let container = fixture.project.container();

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&output);
    assert_eq!(stdout(&output), format!("db reused db port {port}\n"));
    // The very container started outside Procly, neither recreated nor restarted.
    assert_eq!(fixture.project.container(), container);
    assert!(fixture.project.is_running());
    let env = stdout(&fixture.procly.procly_in(&fixture.other, &["env", "db"]));
    assert!(env.contains(&format!("export DB_PORT='{port}'\n")), "{env}");
}

/// The value of `DB_PORT` in what `procly env db` printed.
fn db_port(output: &std::process::Output) -> u16 {
    assert_success(output);
    let text = stdout(output);
    text.lines()
        .find_map(|line| line.strip_prefix("export DB_PORT='")?.strip_suffix('\'')?.parse().ok())
        .unwrap_or_else(|| panic!("no DB_PORT in {text}"))
}

#[test]
fn docker_a_compose_service_being_started_keeps_the_lease_it_starts_on_when_its_declared_port_frees() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let gate = fixture.procly.scratch().join("gate");
    std::fs::create_dir(&gate).expect("create the gate");
    // The Daemon reads the gate from the environment of the command that starts it.
    let status = fixture
        .procly
        .command()
        .current_dir(&fixture.main)
        .env("PROCLY_TEST_START_GATE", &gate)
        .arg("status")
        .output()
        .expect("procly runs");
    assert_success(&status);
    let held = TcpListener::bind(("127.0.0.1", fixture.port)).expect("hold the declared port");

    let (during, up) = std::thread::scope(|scope| {
        let up = scope.spawn(|| fixture.procly.procly_in(&fixture.main, &["up", "db"]));
        // The Leases of db are granted and its start waits, before its container is started.
        common::eventually("the start of db to wait at the gate", || {
            gate.join("db.waiting").exists() || up.is_finished()
        });
        assert!(
            gate.join("db.waiting").exists(),
            "the start of db never reached the gate"
        );
        drop(held);
        let during = fixture.procly.procly_in(&fixture.main, &["env", "db"]);
        std::fs::write(gate.join("db.go"), "").expect("open the gate");
        (during, up.join().expect("procly runs"))
    });

    assert_success(&up);
    let started = db_port(&during);
    assert_ne!(
        started, fixture.port,
        "the Lease moved while its Service was being started"
    );
    assert!(stdout(&up).contains(&format!("port {started}")), "{}", stdout(&up));
    let after = fixture.procly.procly_in(&fixture.main, &["env", "db"]);
    assert_eq!(db_port(&after), started, "the Lease moved while its Service runs on it");
}

/// How a [`name_conflicting_docker`] answers `docker compose up`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NameConflict {
    /// The first `up` fails on the name of the container of the service, which the engine creates a second later, as
    /// when it was still creating it for an `up` cut short. Later ones run.
    Once,
    /// Every `up` does.
    Always,
    /// The first `up` leaves a container that is not the service's own under its name, and fails on it.
    Foreign,
}

/// A stand-in `docker` first on the `PATH`, passing every call to the real one but `docker compose up`, which it logs
/// in `up-calls` next to it and answers as `conflict` says. Returns its directory.
fn name_conflicting_docker(fixture: &Fixture, conflict: NameConflict) -> PathBuf {
    let real = Command::new("sh")
        .args(["-c", "command -v docker"])
        .output()
        .expect("sh runs");
    let real = String::from_utf8(real.stdout).expect("a path").trim().to_owned();
    let (project, name) = (&fixture.project.name, format!("{}-db-1", fixture.project.name));
    let leave = match conflict {
        NameConflict::Foreign => format!("\"{real}\" create --name {name} alpine >/dev/null"),
        // In the background and late, so that the lookup after the failure finds nothing listed at first.
        NameConflict::Once | NameConflict::Always => {
            format!("(sleep 1 && \"{real}\" compose --project-name {project} create db) >/dev/null 2>&1 &")
        }
    };
    let again = if conflict == NameConflict::Always {
        "true"
    } else {
        "false"
    };
    let script = format!(
        "#!/bin/sh\ndir=$(dirname \"$0\")\ncase \" $* \" in\n    *\" compose \"*\" up \"*)\n        echo up >> \"$dir/up-calls\"\n        \
         if {again} || [ ! -f \"$dir/conflicted\" ]; then\n            touch \"$dir/conflicted\"\n            \
         {leave}\n            \
         echo 'Error response from daemon: Conflict. The container name \"/{name}\" is already in use by container \"0123\". You have to remove (or rename) that container to be able to reuse that name.' >&2\n            \
         exit 1\n        fi\n        ;;\nesac\nexec \"{real}\" \"$@\"\n"
    );
    let bin = fixture.procly.scratch().join("bin");
    std::fs::create_dir_all(&bin).expect("create the bin directory");
    let docker = bin.join("docker");
    std::fs::write(&docker, script).expect("write the stand-in docker");
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
    bin
}

/// Runs `procly up db` in the Main worktree with the stand-in `docker` of `bin` first on the `PATH`.
fn up_through(fixture: &Fixture, bin: &Path) -> std::process::Output {
    fixture
        .procly
        .command()
        .current_dir(&fixture.main)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default()),
        )
        .args(["up", "db"])
        .output()
        .expect("the procly binary runs")
}

/// How many `docker compose up` the stand-in `docker` of `bin` was asked for.
fn up_calls(bin: &Path) -> usize {
    std::fs::read_to_string(bin.join("up-calls")).map_or(0, |calls| calls.lines().count())
}

#[test]
fn docker_up_starts_the_container_the_engine_was_still_creating_when_compose_met_its_name() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let bin = name_conflicting_docker(&fixture, NameConflict::Once);

    let output = up_through(&fixture, &bin);

    assert_success(&output);
    assert!(stdout(&output).starts_with("db started"), "{}", stdout(&output));
    assert_eq!(up_calls(&bin), 2);
    assert!(fixture.project.is_running());
}

#[test]
fn docker_up_tries_compose_up_again_only_once_on_the_name_of_its_own_container() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let bin = name_conflicting_docker(&fixture, NameConflict::Always);

    let output = up_through(&fixture, &bin);

    assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
    let error = stderr(&output);
    assert!(
        error.contains("`docker compose up --detach --wait db` failed for service db: ")
            && error.contains("is already in use"),
        "{error}"
    );
    assert_eq!(up_calls(&bin), 2);
}

#[test]
fn docker_up_reports_a_foreign_container_that_took_its_name_meanwhile_as_a_conflict() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let name = format!("{}-db-1", fixture.project.name);
    let _removed = Foreign { name: name.clone() };
    let bin = name_conflicting_docker(&fixture, NameConflict::Foreign);

    let output = up_through(&fixture, &bin);

    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains(&format!("stop and remove it with `docker rm --force {name}`")),
        "{}",
        stderr(&output)
    );
    assert_eq!(up_calls(&bin), 1);
}

#[test]
fn docker_a_container_holding_the_lease_without_matching_labels_is_a_conflict_procly_never_stops() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    // Granted first, so that the Lease is the port the other container takes.
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let foreign = Foreign::run(&format!("{}-occupant", fixture.project.name), Some(port));

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let error = stderr(&output);
    let named = format!(
        "port {port} of its Lease is held by container {} started outside Procly, stop it with `docker stop {}`",
        foreign.name, foreign.name
    );
    // A busy engine may not name it in time, which Procly says, with the command that finds it.
    let unnamed = format!(
        "port {port} of its Lease is held by a container Docker did not name in time, find it with `docker ps \
         --filter publish={port}`"
    );
    assert!(error.contains(&named) || error.contains(&unnamed), "{error}");
    assert!(foreign.is_running(), "Procly stopped a container it does not own");
    assert!(
        fixture.project.container().is_empty(),
        "Procly created the container anyway"
    );

    let stop = if error.contains(&named) {
        error.clone()
    } else {
        format!("stop it with `docker stop {}`", foreign.name)
    };
    run_stop_command(&stop);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
}

/// A test server started by the test itself, outside Procly, killed when the test ends, passed or failed.
struct Outside(std::process::Child);

impl Outside {
    fn listen(port: u16) -> Self {
        let child = Command::new(test_server())
            .args(["--port", &port.to_string()])
            .stdout(std::process::Stdio::null())
            .spawn()
            .expect("the test server starts");
        let outside = Self(child);
        eventually("the test server to listen", || listens(port));
        outside
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn docker_a_process_holding_the_lease_is_a_conflict_naming_the_kill_command_procly_never_runs() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    // Granted first, so that the Lease is the port the process takes.
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let outside = Outside::listen(port);
    let pid = outside.0.id();

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let error = stderr(&output);
    assert!(
        error.contains(&format!(
            "port {port} of its Lease is held by process {pid} procly-test-server started outside Procly, stop it \
             with `kill {pid}`"
        )),
        "{error}"
    );
    assert!(listens(port), "Procly stopped a process it did not start");
    assert!(
        fixture.project.container().is_empty(),
        "Procly created the container anyway"
    );

    run_stop_command(&error);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
}

#[test]
fn docker_up_json_of_a_conflict_carries_the_conflicts_and_exits_5_as_the_text_does() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let foreign = Foreign::run(&format!("{}-occupant", fixture.project.name), Some(port));

    let output = fixture.procly.procly_in(&fixture.main, &["up", "--json", "db"]);

    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("started outside Procly"),
        "{}",
        stderr(&output)
    );
    let document = common::json_document(&output);
    assert_eq!(document["schema_version"], common::json_schema_version(&fixture.procly));
    assert_eq!(document["result"], serde_json::json!("conflict"));
    assert_eq!(document["service"], serde_json::json!("db"));
    assert_eq!(document["needed_by"], serde_json::json!(null));
    assert_eq!(
        document["conflicts"],
        serde_json::json!([{
            "held": { "kind": "port", "port": port },
            "occupant": { "kind": "container", "name": foreign.name, "project": null, "service": null },
            "stop": format!("docker stop {}", foreign.name),
        }])
    );
    assert!(foreign.is_running(), "Procly stopped a container it does not own");
}

#[test]
fn docker_a_service_with_an_smtp_and_an_http_port_prints_an_http_url_for_the_http_port_only() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let (smtp, http) = (fixture.port, free_port());
    // Shaped as `procly init` proposes a Mailpit: an `smtp` port its health check probes, and an `http` port.
    let compose = compose_file(&fixture.project.name).replace(
        "      - \"${DB_PORT:-1}:80\"\n",
        "      - \"${DB_PORT:-1}:80\"\n      - \"${PORT_HTTP:-1}:81\"\n",
    );
    assert!(
        compose.contains("PORT_HTTP"),
        "the compose file publishes the http port"
    );
    std::fs::write(fixture.main.join("compose.yaml"), compose).unwrap();
    std::fs::write(
        fixture.main.join("procly.toml"),
        format!(
            "[services.mail]\ncompose = \"db\"\nports = {{ http = {http}, smtp = {smtp} }}\nhealth = {{ port = \"smtp\" }}\n\
             env = {{ DB_PORT = \"{{services.mail.ports.smtp}}\" }}\n"
        ),
    )
    .unwrap();

    let output = fixture.procly.procly_in(&fixture.main, &["up", "mail"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("mail started smtp://localhost:{smtp} port {smtp}, http://localhost:{http} port {http}\n")
    );
    let document = json_succeeded(&fixture.procly.procly_in(&fixture.main, &["up", "--json", "mail"]));
    let service = &document["services"][0];
    assert_eq!(service["url"], serde_json::json!(format!("smtp://localhost:{smtp}")));
    assert_eq!(
        service["urls"],
        serde_json::json!({ "http": format!("http://localhost:{http}"), "smtp": format!("smtp://localhost:{smtp}") })
    );
}

#[test]
fn docker_a_postgres_as_procly_init_proposes_it_without_a_driver_prints_a_postgresql_url() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    // Credentials the bundled Driver does not know, so that `procly init` gives the service no Driver.
    let compose = format!(
        "name: {}\nservices:\n  db:\n    image: postgres:17-alpine\n    environment:\n      POSTGRES_PASSWORD: secret\n    \
         ports:\n      - \"${{DB_PORT:-{port}}}:5432\"\n",
        fixture.project.name
    );
    std::fs::write(fixture.main.join("compose.yaml"), compose).unwrap();
    std::fs::remove_file(fixture.main.join("procly.toml")).unwrap();
    assert_success(&fixture.procly.procly_in(&fixture.main, &["init"]));
    let proposed = std::fs::read_to_string(fixture.main.join("procly.toml")).unwrap();
    assert!(!proposed.contains("driver"), "{proposed}");

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("db started postgresql://localhost:{port} port {port}\n")
    );
    let document = json_succeeded(&fixture.procly.procly_in(&fixture.main, &["up", "--json", "db"]));
    let service = &document["services"][0];
    assert_eq!(
        service["url"],
        serde_json::json!(format!("postgresql://localhost:{port}"))
    );
    assert_eq!(
        service["urls"],
        serde_json::json!({ "db": format!("postgresql://localhost:{port}") })
    );
}

#[test]
fn docker_a_container_holding_the_container_name_without_matching_labels_is_a_conflict() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let foreign = Foreign::run(&format!("{}-db-1", fixture.project.name), None);

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let error = stderr(&output);
    assert!(
        error.contains(&format!(
            "container name {} is held by a container compose did not create for this service, stop and remove it \
             with `docker rm --force {}`",
            foreign.name, foreign.name
        )),
        "{error}"
    );
    assert!(foreign.is_running(), "Procly stopped a container it does not own");

    run_stop_command(&error);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
}

#[test]
fn docker_the_service_running_outside_procly_on_another_port_than_its_lease_is_a_conflict_left_running() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let elsewhere = free_port();
    compose_up_outside_procly(&fixture, elsewhere);
    let container = fixture.project.container();

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let error = stderr(&output);
    let project = &fixture.project.name;
    assert!(
        error.contains(&format!(
            "compose service db already runs outside Procly in container {project}-db-1, publishing port {elsewhere} \
             instead of its Lease, port {}, stop it with `docker compose --project-name {project} stop db`",
            fixture.port
        )),
        "{error}"
    );
    // Neither stopped nor recreated with the Lease.
    assert!(fixture.project.is_running());
    assert_eq!(fixture.project.container(), container);
    assert!(listens(elsewhere));

    run_stop_command(&error);
    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_success(&output);
    assert!(stdout(&output).starts_with("db started "), "{}", stdout(&output));
}

#[test]
fn docker_a_container_started_outside_procly_is_a_foreign_process_in_status_until_it_is_adopted() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    compose_up_outside_procly(&fixture, port);
    let project = &fixture.project.name;

    let status = stdout(&fixture.procly.procly_in(&fixture.main, &["status"]));

    assert!(
        status.contains(&format!(
            "    foreign container {project}-db-1 (compose project {project}, service db) port {port}, started \
             outside Procly\n"
        )),
        "{status}"
    );
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let status = stdout(&fixture.procly.procly_in(&fixture.main, &["status"]));
    assert!(!status.contains("foreign container"), "{status}");
}

#[test]
fn docker_eject_stops_the_container_at_once_and_keeps_it_with_its_volume() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1h\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let container = fixture.project.container();
    assert!(fixture.project.is_running());

    let output = fixture.procly.procly_in(&fixture.other, &["eject", "--repository"]);

    // Without waiting for the Grace period, since the Repository is going back to how it was.
    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains("stopped db (Compose service, its volumes are kept)"),
        "{text}"
    );
    // The container serves the other Worktree too, so that it is announced before anything stops.
    let will = text.find("will stop db (Compose service, its volumes are kept)");
    assert!(
        will.is_some_and(|will| will < text.find("stopped db").expect("stopped")),
        "{text}"
    );
    assert!(!fixture.project.is_running());
    wait_until_host_port_closes(fixture.port);
    // Stopped, never removed, and the data stays.
    assert_eq!(fixture.project.container(), container);
    assert!(fixture.project.volume_exists());
}

#[test]
fn docker_eject_of_one_worktree_keeps_the_container_another_worktree_still_needs() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1h\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));

    let output = fixture.procly.procly_in(&fixture.other, &["eject"]);

    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains("kept db (Compose service), other Worktrees still need its container"),
        "{text}"
    );
    assert!(!text.contains("stopped db"), "{text}");
    assert!(
        fixture.project.is_running(),
        "the container another Worktree needs was stopped"
    );
    assert!(listens(fixture.port));

    // The last Worktree that needs it takes it down with it, at once.
    let output = fixture.procly.procly_in(&fixture.main, &["eject"]);

    assert_success(&output);
    assert!(
        stdout(&output).contains("stopped db (Compose service, its volumes are kept)"),
        "{}",
        stdout(&output)
    );
    assert!(!fixture.project.is_running());
    assert!(fixture.project.volume_exists());
}

#[test]
fn an_unreadable_container_document_fails_up_down_status_and_eject_with_125_naming_it() {
    let fixture = fixture("");
    std::fs::create_dir_all(fixture.procly.state_dir()).unwrap();
    let document = fixture.procly.state_dir().join("containers.json");
    std::fs::write(&document, "{ not json").unwrap();

    for args in [&["up", "db"][..], &["down"], &["status"], &["eject"]] {
        let output = fixture.procly.procly_in(&fixture.main, args);

        assert_eq!(output.status.code(), Some(125), "{args:?}");
        assert!(
            stderr(&output).contains(&format!("cannot parse {}, fix or remove it", document.display())),
            "{args:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn docker_after_a_daemon_crash_the_container_is_still_counted_for_both_worktrees_until_its_grace_period() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let container = fixture.project.container();

    fixture.procly.kill_daemon();

    let port = fixture.port;
    let output = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&output);
    assert_eq!(stdout(&output), format!("db reused db port {port}\n"));
    assert_eq!(fixture.project.container(), container);
    let first = fixture.procly.procly_in(&fixture.main, &["down", "db"]);
    assert_success(&first);
    assert_eq!(stdout(&first), "db released, 1 other Worktree still needs it\n");

    let last = fixture.procly.procly_in(&fixture.other, &["down", "db"]);
    assert_success(&last);
    assert_eq!(
        stdout(&last),
        "db released, it stops after 1m unless a Worktree needs it again\n"
    );
    fixture.procly.advance_clock(Duration::from_secs(61));
    eventually("the container to stop after the Grace period", || {
        !fixture.project.is_running()
    });
    // Stopped, never removed, and the data stays.
    assert_eq!(fixture.project.container(), container);
    assert!(fixture.project.volume_exists());
}

#[test]
fn docker_a_grace_period_running_when_the_daemon_was_killed_resumes_from_its_deadline() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    fixture.procly.advance_clock(Duration::from_secs(30));

    fixture.procly.kill_daemon();
    assert_success(&fixture.procly.procly_in(&fixture.main, &["status"]));

    fixture.procly.advance_clock(Duration::from_secs(29));
    std::thread::sleep(Duration::from_millis(500));
    assert!(fixture.project.is_running(), "stopped before the recorded deadline");
    // A Grace period started again by the new Daemon would still have half a minute to run.
    fixture.procly.advance_clock(Duration::from_secs(2));
    eventually("the container to stop at its recorded deadline", || {
        !fixture.project.is_running()
    });
}

#[test]
fn docker_a_grace_period_that_ended_while_no_daemon_ran_stops_the_container_at_reconciliation() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let container = fixture.project.container();
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    fixture.procly.kill_daemon();
    fixture.procly.advance_clock(Duration::from_mins(2));

    assert_success(&fixture.procly.procly_in(&fixture.main, &["status"]));

    // Before `status` answered.
    assert!(!fixture.project.is_running());
    assert_eq!(fixture.project.container(), container);
    assert!(fixture.project.volume_exists());
}

#[test]
fn docker_a_clean_daemon_exit_leaves_the_container_running_and_counted() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let container = fixture.project.container();

    fixture.procly.stop_daemon();

    assert!(fixture.project.is_running());
    let output = fixture.procly.procly_in(&fixture.main, &["down", "db"]);
    assert_success(&output);
    assert_eq!(stdout(&output), "db released, 1 other Worktree still needs it\n");
    assert!(stdout(&fixture.procly.procly_in(&fixture.other, &["up", "db"])).starts_with("db reused "));
    assert_eq!(fixture.project.container(), container);
}

#[test]
fn docker_a_worktree_removed_without_down_stops_counting() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    git(
        &fixture.main,
        &["worktree", "remove", "--force", &fixture.other.to_string_lossy()],
    );

    let output = fixture.procly.procly_in(&fixture.main, &["down", "db"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        "db released, it stops after 1m unless a Worktree needs it again\n"
    );
    fixture.procly.advance_clock(Duration::from_secs(61));
    eventually("the container to stop after the Grace period", || {
        !fixture.project.is_running()
    });
}

#[test]
fn docker_a_worktree_removed_while_no_daemon_ran_starts_the_grace_period_at_reconciliation() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    fixture.procly.kill_daemon();
    git(
        &fixture.main,
        &["worktree", "remove", "--force", &fixture.other.to_string_lossy()],
    );

    assert_success(&fixture.procly.procly_in(&fixture.main, &["status"]));

    std::thread::sleep(Duration::from_millis(500));
    assert!(fixture.project.is_running(), "stopped without its Grace period");
    fixture.procly.advance_clock(Duration::from_secs(61));
    eventually("the container to stop after the Grace period", || {
        !fixture.project.is_running()
    });
}

#[test]
fn docker_status_and_eject_see_the_container_of_a_previous_daemon() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1h\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let container = fixture.project.container();
    fixture.procly.kill_daemon();

    let status = stdout(&fixture.procly.procly_in(&fixture.main, &["status"]));
    assert!(!status.contains("foreign container"), "{status}");

    let output = fixture.procly.procly_in(&fixture.main, &["eject"]);
    assert_success(&output);
    assert!(
        stdout(&output).contains("stopped db (Compose service, its volumes are kept)"),
        "{}",
        stdout(&output)
    );
    assert!(!fixture.project.is_running());
    assert_eq!(fixture.project.container(), container);
    assert!(fixture.project.volume_exists());
}

#[test]
fn docker_a_recorded_container_that_no_longer_runs_is_forgotten_and_never_stopped() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    fixture.procly.kill_daemon();
    fixture.project.docker(&["stop", "db"]);

    assert_success(&fixture.procly.procly_in(&fixture.main, &["status"]));

    // Started again outside Procly, after the new Daemon forgot it.
    fixture.project.docker(&["start", "db"]);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    fixture.procly.advance_clock(Duration::from_mins(2));
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        fixture.project.is_running(),
        "Procly stopped a container it no longer owns"
    );
    assert!(
        fixture
            .procly
            .daemon_log()
            .contains("no longer runs with the labels of its compose service"),
        "{}",
        fixture.procly.daemon_log()
    );
}

#[test]
fn docker_a_recorded_container_replaced_by_one_without_matching_labels_is_forgotten_and_never_stopped() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    fixture.procly.kill_daemon();
    // The same name and the same port, started by plain `docker run`, so without the labels of compose.
    assert_success(&fixture.project.docker(&["rm", "--stop", "--force", "db"]));
    let foreign = Foreign::run(&format!("{}-db-1", fixture.project.name), Some(port));

    assert_success(&fixture.procly.procly_in(&fixture.main, &["status"]));

    assert!(
        fixture
            .procly
            .daemon_log()
            .contains("no longer runs with the labels of its compose service"),
        "{}",
        fixture.procly.daemon_log()
    );
    // No longer counted as the container of db, so there is nothing to let go of.
    let down = fixture.procly.procly_in(&fixture.main, &["down", "db"]);
    assert_success(&down);
    assert_eq!(stdout(&down), "db not running\n");
    fixture.procly.advance_clock(Duration::from_mins(2));
    std::thread::sleep(Duration::from_millis(500));
    assert!(foreign.is_running(), "Procly stopped a container it no longer owns");
    // Neither its own container nor reused, it is what keeps db from starting.
    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains(&format!(
            "container name {} is held by a container compose did not create for this service",
            foreign.name
        )),
        "{}",
        stderr(&output)
    );
    assert!(foreign.is_running(), "Procly stopped a container it does not own");
}

#[test]
fn docker_logs_of_a_compose_service_prints_the_recent_output_of_its_container() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let talking = talking_compose_file(&fixture.project.name);
    std::fs::write(fixture.main.join("compose.yaml"), talking).expect("write the compose file");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));

    // From the other Worktree too, since the container serves every Worktree of the Repository.
    let text = fixture.procly.procly_in(&fixture.other, &["logs", "db"]);
    let json = fixture.procly.procly_in(&fixture.main, &["logs", "db", "--json"]);

    assert_success(&text);
    assert!(stdout(&text).contains("procly-logs-marker"), "{}", stdout(&text));
    assert_success(&json);
    let document: serde_json::Value = serde_json::from_str(&stdout(&json)).expect("logs --json prints one document");
    assert_eq!(document["name"], "db", "{document}");
    assert!(
        document["output"]
            .as_str()
            .is_some_and(|output| output.contains("procly-logs-marker")),
        "{document}"
    );
}

const COMPOSE_FILE: (&str, &str) = ("COMPOSE_FILE", "sub/compose.yaml");

/// The fixture with its compose file in `sub/compose.yaml`, which only a `COMPOSE_FILE` of the caller names: no setting
/// declares it. Its container prints a marker before it listens.
fn fixture_of_a_caller_compose_file(extra: &str) -> Fixture {
    let fixture = fixture(extra);
    let talking = talking_compose_file(&fixture.project.name);
    std::fs::remove_file(fixture.main.join("compose.yaml")).expect("remove the compose file of the root");
    std::fs::create_dir(fixture.main.join("sub")).expect("create the directory of the compose file");
    std::fs::write(fixture.main.join("sub/compose.yaml"), talking).expect("write the compose file");
    fixture
}

/// Runs `procly` from `dir` with `env` on top of the environment of the test.
fn procly_with(fixture: &Fixture, dir: &Path, env: &[(&str, &str)], args: &[&str]) -> std::process::Output {
    fixture
        .procly
        .command()
        .current_dir(dir)
        .envs(env.iter().copied())
        .args(args)
        .output()
        .expect("the procly binary runs")
}

/// Starts `db` from the Main worktree with `env`, and waits until Docker has delivered the marker of its container,
/// which may come after the container listens.
fn start_printing_the_marker(fixture: &Fixture, env: &[(&str, &str)]) {
    let started = procly_with(fixture, &fixture.main, env, &["up", "db"]);
    assert_success(&started);
    assert_eq!(stdout(&started), format!("db started db port {}\n", fixture.port));
    common::eventually_within(
        DOCKER_DEADLINE,
        "the container to print its marker",
        || stdout(&procly_with(fixture, &fixture.main, env, &["logs", "db"])).contains("procly-logs-marker"),
        || fixture.procly.daemon_log(),
    );
}

/// Finds `db` running from a shell with `env`, which holds that environment as the one of its last `up`.
fn reuse(fixture: &Fixture, env: &[(&str, &str)]) {
    let reused = procly_with(fixture, &fixture.main, env, &["up", "db"]);
    assert_success(&reused);
    assert_eq!(stdout(&reused), format!("db reused db port {}\n", fixture.port));
}

fn assert_prints_the_marker(output: &std::process::Output) {
    assert_success(output);
    assert!(stdout(output).contains("procly-logs-marker"), "{}", stdout(output));
}

#[test]
fn docker_logs_of_a_running_container_do_not_depend_on_the_compose_file_of_the_caller() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture_of_a_caller_compose_file("");
    start_printing_the_marker(&fixture, &[COMPOSE_FILE]);

    reuse(&fixture, &[]);

    assert_prints_the_marker(&procly_with(&fixture, &fixture.main, &[], &["logs", "db"]));
    assert_prints_the_marker(&procly_with(&fixture, &fixture.main, &[COMPOSE_FILE], &["logs", "db"]));
    // The container serves every Worktree, this one never ran `up`.
    assert_prints_the_marker(&procly_with(&fixture, &fixture.other, &[], &["logs", "db"]));
    // The next Daemon holds no environment, only the record of the container.
    fixture.procly.stop_daemon();
    assert_prints_the_marker(&procly_with(&fixture, &fixture.main, &[], &["logs", "db"]));
}

#[test]
fn docker_logs_of_a_running_container_are_read_under_the_project_name_it_started_with() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture_of_a_caller_compose_file("");
    let own = Project {
        name: format!("{}-own", fixture.project.name),
        dir: fixture.main.clone(),
    };
    start_printing_the_marker(&fixture, &[COMPOSE_FILE, ("COMPOSE_PROJECT_NAME", &own.name)]);

    reuse(&fixture, &[COMPOSE_FILE]);

    assert_prints_the_marker(&procly_with(&fixture, &fixture.main, &[COMPOSE_FILE], &["logs", "db"]));
    let follow = procly_with(&fixture, &fixture.main, &[COMPOSE_FILE], &["logs", "--follow", "db"]);
    assert_eq!(follow.status.code(), Some(125), "{}", stderr(&follow));
    let message = stderr(&follow);
    let command = message.split('`').nth(1).expect("the message names a command");
    assert!(
        command.contains(&format!("--project-name {} logs -f db", own.name)),
        "{command}"
    );
    // As pasted in another shell, without following, which never ends.
    let pasted = Command::new("sh")
        .args(["-c", &command.replace(" logs -f ", " logs ")])
        .env_remove("COMPOSE_FILE")
        .env_remove("COMPOSE_PROJECT_NAME")
        .output()
        .expect("sh runs");
    assert_prints_the_marker(&pasted);
}

#[test]
fn docker_logs_of_a_container_that_stopped_are_read_in_the_environment_of_the_last_up_or_else_of_the_caller() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture_of_a_caller_compose_file("grace_period = \"1m\"\n");
    start_printing_the_marker(&fixture, &[COMPOSE_FILE]);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    fixture.procly.advance_clock(Duration::from_secs(61));
    // Logged once the Daemon no longer counts the container as running.
    eventually("the container to stop after the Grace period", || {
        fixture
            .procly
            .daemon_log()
            .contains("stopped the container of service db")
    });

    assert_prints_the_marker(&procly_with(&fixture, &fixture.main, &[], &["logs", "db"]));

    // The next Daemon holds no environment and has no record of a container that stopped, so the caller's is used.
    fixture.procly.stop_daemon();
    assert_prints_the_marker(&procly_with(&fixture, &fixture.main, &[COMPOSE_FILE], &["logs", "db"]));
    let without = procly_with(&fixture, &fixture.main, &[], &["logs", "db"]);
    assert_eq!(without.status.code(), Some(125), "{}", stdout(&without));
}

/// A Repository whose compose file is `apps/api/docker-compose.yml`, declared by `settings.compose_file`, with no
/// compose file at the root, and a second Worktree. Its container prints a marker before it listens.
fn subdirectory_fixture() -> Fixture {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let procly = Procly::with_clock();
    let name = format!(
        "pcl-sub-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    let api = main.join("apps/api");
    std::fs::create_dir_all(&api).expect("create the directory of the compose file");
    let talking = talking_compose_file(&name);
    std::fs::write(api.join("docker-compose.yml"), talking).expect("write the compose file");
    std::fs::write(
        main.join("procly.toml"),
        format!(
            "[settings]\ncompose_file = \"apps/api/docker-compose.yml\"\n{}",
            config(port, "grace_period = \"1m\"\n")
        ),
    )
    .expect("write the config");
    git(&main, &["add", "."]);
    git(&main, &["commit", "--quiet", "--message", "compose"]);
    let other = git_worktree_add(&main, "app-feature");
    Fixture {
        procly,
        project: Project { name, dir: api },
        main,
        other,
        port,
    }
}

#[test]
fn docker_a_declared_compose_file_in_a_subdirectory_runs_its_service_from_up_to_the_release_of_the_worktree() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = subdirectory_fixture();
    let port = fixture.port;

    let started = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_success(&started);
    assert_eq!(stdout(&started), format!("db started db port {port}\n"));
    assert!(listens(port), "nothing listens on {port}");
    let container = fixture.project.container();
    assert!(
        !container.is_empty(),
        "no container in the project of the declared compose file"
    );

    let reused = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_eq!(stdout(&reused), format!("db reused db port {port}\n"));
    assert_eq!(fixture.project.container(), container);

    let logs = fixture.procly.procly_in(&fixture.other, &["logs", "db"]);
    assert_success(&logs);
    assert!(stdout(&logs).contains("procly-logs-marker"), "{}", stdout(&logs));
    let follow = fixture.procly.procly_in(&fixture.main, &["logs", "--follow", "db"]);
    assert!(
        stderr(&follow).contains("--file apps/api/docker-compose.yml"),
        "{}",
        stderr(&follow)
    );

    // A Daemon that restarts stops the container from its record, through the declared compose file.
    fixture.procly.stop_daemon();
    let down = fixture.procly.procly_in(&fixture.main, &["down", "db"]);
    assert_success(&down);
    assert_eq!(stdout(&down), "db released, 1 other Worktree still needs it\n");
    let released = fixture.procly.procly_in(&fixture.other, &["worktree", "release"]);
    assert_success(&released);
    assert!(
        stdout(&released).starts_with("db released, it stops after 1m unless a Worktree needs it again\n"),
        "{}",
        stdout(&released)
    );
    fixture.procly.advance_clock(Duration::from_secs(61));
    eventually("the container to stop after the Grace period", || {
        !fixture.project.is_running()
    });
    assert_eq!(fixture.project.container(), container);
    assert!(fixture.project.volume_exists());
}

/// The compose file `settings.compose_file` declares in [`subdirectory_fixture`].
const DECLARED_FILE: &str = "apps/api/docker-compose.yml";

/// The fixture of [`subdirectory_fixture`] with `from` replaced by `to` in its declared compose file. Its project is
/// driven from the root, which holds no compose file, so that what the test asks Docker never depends on that file.
fn declared_fixture(from: &str, to: &str) -> Fixture {
    let mut fixture = subdirectory_fixture();
    common::replace_in(&fixture.main.join(DECLARED_FILE), from, to);
    fixture.project.dir.clone_from(&fixture.main);
    fixture
}

/// A container whose declared compose file requires `PCL_MARKER`, which only the shell of its `up` sets, under a Daemon
/// that did not start it. The record of the container leaves the variable out, as anything of the caller that may be a
/// secret, so `docker compose` cannot read the file any more.
fn reattached_needing_a_variable() -> Fixture {
    let fixture = declared_fixture("echo procly-logs-marker", "echo ${PCL_MARKER:?set by the shell of up}");
    start_printing_the_marker(&fixture, &[("PCL_MARKER", "procly-logs-marker")]);
    let record = std::fs::read_to_string(fixture.procly.state_dir().join("containers.json")).expect("read the record");
    assert!(record.contains(&fixture.project.name), "{record}");
    assert!(!record.contains("procly-logs-marker"), "{record}");
    fixture.procly.stop_daemon();
    fixture
}

/// Lets go of `db` from the Main worktree, the only one that needs it, and waits for its container to stop once its
/// Grace period has passed.
fn stops_after_its_grace_period(fixture: &Fixture) {
    let down = fixture.procly.procly_in(&fixture.main, &["down", "db"]);
    assert_success(&down);
    assert_eq!(
        stdout(&down),
        "db released, it stops after 1m unless a Worktree needs it again\n"
    );
    assert!(fixture.project.is_running());
    fixture.procly.advance_clock(Duration::from_secs(61));
    common::eventually_within(
        DOCKER_DEADLINE,
        "the container to stop after the Grace period",
        || !fixture.project.is_running(),
        || fixture.procly.daemon_log(),
    );
}

#[test]
fn docker_the_grace_period_stops_a_reattached_container_whose_compose_file_needs_a_variable() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = reattached_needing_a_variable();

    stops_after_its_grace_period(&fixture);

    // Logged once the container has stopped.
    eventually("the Daemon to log how it stopped the container", || {
        fixture
            .procly
            .daemon_log()
            .lines()
            .any(|line| line.contains("service db") && line.contains("pre_stop hook") && line.contains("did not run"))
    });
}

#[test]
fn docker_eject_stops_a_reattached_container_whose_compose_file_needs_a_variable() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = reattached_needing_a_variable();

    let ejected = fixture.procly.procly_in(&fixture.main, &["eject", "--repository"]);

    assert_success(&ejected);
    assert!(!fixture.project.is_running());
}

#[test]
fn docker_up_reuses_a_reattached_container_whose_compose_file_needs_a_variable_the_caller_lacks() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = reattached_needing_a_variable();
    let container = fixture.project.container();

    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&up);
    assert_eq!(stdout(&up), format!("db reused db port {}\n", fixture.port));
    assert_eq!(fixture.project.container(), container);
}

#[test]
fn docker_a_container_whose_declared_compose_file_moved_stops_after_its_grace_period() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let mut fixture = subdirectory_fixture();
    fixture.project.dir.clone_from(&fixture.main);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));

    std::fs::rename(
        fixture.main.join(DECLARED_FILE),
        fixture.main.join("apps/api/compose.yaml"),
    )
    .expect("move the compose file");

    stops_after_its_grace_period(&fixture);
}

#[test]
fn docker_a_container_whose_service_was_renamed_in_its_compose_file_stops_after_its_grace_period() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let mut fixture = subdirectory_fixture();
    fixture.project.dir.clone_from(&fixture.main);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));

    common::replace_in(&fixture.main.join(DECLARED_FILE), "\n  db:\n", "\n  database:\n");

    stops_after_its_grace_period(&fixture);
}

#[test]
fn docker_stopping_a_container_runs_the_pre_stop_hook_of_its_declared_compose_file() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = declared_fixture(
        "\n    init: true\n",
        "\n    init: true\n    pre_stop:\n      - command: [\"touch\", \"/pre-stop-ran\"]\n",
    );
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));

    let ejected = fixture.procly.procly_in(&fixture.main, &["eject", "--repository"]);

    assert_success(&ejected);
    assert!(!fixture.project.is_running());
    let written = Command::new("docker")
        .args(["cp", &format!("{}:/pre-stop-ran", fixture.project.container())])
        .arg(fixture.main.join("pre-stop-ran"))
        .output()
        .expect("docker runs");
    assert_success(&written);
}

#[test]
fn docker_a_pre_stop_hook_that_fails_keeps_the_container_running() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = declared_fixture(
        "\n    init: true\n",
        "\n    init: true\n    env_file: [db.env]\n    pre_stop:\n      - command: [\"false\"]\n",
    );
    let env_file = fixture.main.join("apps/api/db.env");
    std::fs::write(&env_file, "A=1\n").expect("write the env file");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    // `docker compose stop` still reads the compose file without it, unlike `docker compose config`.
    std::fs::remove_file(env_file).expect("remove the env file");

    let ejected = fixture.procly.procly_in(&fixture.main, &["eject", "--repository"]);

    assert_eq!(ejected.status.code(), Some(125), "{}", stdout(&ejected));
    assert!(stderr(&ejected).contains("hook"), "{}", stderr(&ejected));
    assert!(fixture.project.is_running());
}

#[test]
fn docker_logs_of_a_reattached_container_need_no_variable_of_the_declared_compose_file() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = reattached_needing_a_variable();

    assert_prints_the_marker(&procly_with(&fixture, &fixture.main, &[], &["logs", "db"]));
}

#[test]
fn docker_a_container_of_the_declared_compose_file_started_outside_procly_is_adopted_on_its_lease() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = subdirectory_fixture();
    let port = fixture.port;
    compose_up_outside_procly(&fixture, port);
    let container = fixture.project.container();

    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&up);
    assert_eq!(stdout(&up), format!("db reused db port {port}\n"));
    assert_eq!(fixture.project.container(), container);
    let status = stdout(&fixture.procly.procly_in(&fixture.main, &["status"]));
    assert!(!status.contains("foreign container"), "{status}");
}

#[test]
fn docker_a_daemon_that_restarts_keeps_the_declared_compose_file_of_the_container_it_reattaches() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = subdirectory_fixture();
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let container = fixture.project.container();
    let record = || std::fs::read_to_string(fixture.procly.state_dir().join("containers.json")).unwrap_or_default();
    assert!(
        record().contains("\"compose_file\": \"apps/api/docker-compose.yml\""),
        "{}",
        record()
    );

    fixture.procly.stop_daemon();
    // The verbs of the reattached container: its output, and a release that writes its record again.
    let logs = fixture.procly.procly_in(&fixture.other, &["logs", "db"]);
    assert_success(&logs);
    assert!(stdout(&logs).contains("procly-logs-marker"), "{}", stdout(&logs));
    let down = fixture.procly.procly_in(&fixture.other, &["down", "db"]);
    assert_eq!(stdout(&down), "db released, 1 other Worktree still needs it\n");

    // The record the next Daemon reads still names the file the container runs from.
    assert!(
        record().contains("\"compose_file\": \"apps/api/docker-compose.yml\""),
        "{}",
        record()
    );
    let ejected = fixture.procly.procly_in(&fixture.main, &["eject", "--repository"]);
    assert_success(&ejected);
    assert!(!fixture.project.is_running());
    assert_eq!(fixture.project.container(), container);
}

#[test]
fn docker_up_judges_the_declared_port_of_a_compose_service_only_when_it_starts_it() {
    let Some(_docker) = require_docker() else {
        return;
    };
    // `aaa` comes before `db` in the start order.
    let aaa = format!(
        "[services.aaa]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {port} }}\n",
        server = test_server().display(),
        port = free_port(),
    );
    let fixture = fixture(&aaa);
    // Grants the Lease of `db` and starts no container.
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let moved = free_port();
    std::fs::write(fixture.main.join("procly.toml"), config(moved, &aaa)).expect("move the declared port of db");
    let _foreign = std::net::TcpListener::bind(("127.0.0.1", moved)).expect("hold the new declared port of db");

    let refused = fixture.procly.procly_in(&fixture.main, &["up"]);

    assert_eq!(refused.status.code(), Some(125), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains(&format!("declared port {moved}")),
        "{}",
        stderr(&refused)
    );
    let aaa_runs = fixture.procly.procly_in(&fixture.main, &["up", "aaa"]);
    assert!(stdout(&aaa_runs).starts_with("aaa reused"), "{}", stdout(&aaa_runs));
}

/// The name under which Procly takes a process for one of the Docker engine, which forwards ports through `ssh` with
/// Lima.
const ENGINE: &str = "ssh";
/// A name Procly takes for no process of the Docker engine.
const NOT_ENGINE: &str = "procly-holder";
/// Longer than any test lasts.
const NEVER: Duration = Duration::from_mins(10);
/// The bound of the wait for a port the Docker engine is closing.
const WHOLE_WAIT: Duration = Duration::from_secs(10);
/// The latest a start that spent the whole wait reports its conflict, the looks under way and the command included.
const LATEST_AFTER_WHOLE_WAIT: Duration = Duration::from_secs(15);
/// What a report that waited for no port comes within, short of [`WHOLE_WAIT`].
const WITHOUT_WAITING: Duration = Duration::from_secs(8);

fn assert_reported_without_waiting(elapsed: Duration) {
    assert!(elapsed < WITHOUT_WAITING, "reported after {elapsed:?}");
}

fn assert_reported_after_the_whole_wait(waited: Duration) {
    assert!(
        (WHOLE_WAIT..=LATEST_AFTER_WHOLE_WAIT).contains(&waited),
        "reported after {waited:?}"
    );
}

/// A test server listening on a port under the process name a test gives it, which closes the port a set time after
/// its first connection, the one of the Daemon when it looks at what holds the port. Killed when the test ends.
struct Holder {
    child: std::process::Child,
    connected: mpsc::Receiver<Instant>,
}

impl Holder {
    /// Returns once it listens, which it says itself: a probe of the port would be its first connection.
    fn start(name: &str, port: u16, close_after: Duration) -> Self {
        let mut child = Command::new(test_server())
            .arg0(name)
            .args([
                "--port",
                &port.to_string(),
                "--close",
                &close_after.as_millis().to_string(),
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("the test server starts");
        let lines = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
        let (listening, listens) = mpsc::channel();
        let (connection, connected) = mpsc::channel();
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                if line.starts_with("listening on") {
                    let _ = listening.send(());
                } else if line.starts_with("closing in") {
                    let _ = connection.send(Instant::now());
                }
            }
        });
        let holder = Self { child, connected };
        listens.recv_timeout(DEADLINE).expect("the test server listens");
        holder
    }

    /// When the first connection reached it.
    fn connected_at(&self) -> Instant {
        self.connected
            .recv_timeout(DOCKER_DEADLINE)
            .expect("something connected to the port")
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A [`fixture`] whose service `db` has a second Lease, `http`, which it returns too.
fn fixture_with_2_leases() -> (Fixture, u16) {
    let fixture = fixture("");
    let http = free_port();
    let compose = compose_file(&fixture.project.name).replace(
        "      - \"${DB_PORT:-1}:80\"\n",
        "      - \"${DB_PORT:-1}:80\"\n      - \"${PORT_HTTP:-1}:81\"\n",
    );
    assert!(compose.contains("PORT_HTTP"), "the compose file publishes both ports");
    std::fs::write(fixture.main.join("compose.yaml"), compose).expect("write the compose file");
    std::fs::write(
        fixture.main.join("procly.toml"),
        format!(
            "[services.db]\ncompose = \"db\"\nports = {{ db = {db}, http = {http} }}\nhealth = {{ port = \"db\" }}\n\
             env = {{ DB_PORT = \"{{services.db.ports.db}}\" }}\n",
            db = fixture.port,
        ),
    )
    .expect("write the config");
    (fixture, http)
}

/// What `up` says of a port of a Lease held by something it cannot name.
fn unnamed_holder(port: u16) -> String {
    format!(
        "port {port} of its Lease is held by something Procly cannot name started outside Procly, find it with \
         `lsof -nP -iTCP:{port} -sTCP:LISTEN`"
    )
}

#[test]
fn docker_up_waits_for_a_port_only_the_engine_still_listens_on_and_starts_the_service_once_it_closes() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let _forward = Holder::start(ENGINE, port, Duration::from_millis(1500));

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&output);
    assert_eq!(stdout(&output), format!("db started db port {port}\n"));
    assert!(fixture.project.is_running());
    let log = fixture.procly.daemon_log();
    let waited: Vec<&str> = log.lines().filter(|line| line.starts_with("waited ")).collect();
    assert_eq!(waited.len(), 1, "{log}");
    assert!(waited[0].contains(&format!("for port {port} ")), "{log}");
}

#[test]
fn docker_up_reports_the_conflict_after_10_s_for_a_port_the_engine_never_closes() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let forward = Holder::start(ENGINE, port, NEVER);

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    let waited = forward.connected_at().elapsed();
    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains(&unnamed_holder(port)), "{}", stderr(&output));
    assert_reported_after_the_whole_wait(waited);
    assert!(fixture.project.container().is_empty(), "Procly created the container");
}

#[test]
fn docker_up_waits_10_s_for_the_whole_start_whatever_the_number_of_leases_the_engine_holds() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, http) = fixture_with_2_leases();
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let forward = Holder::start(ENGINE, port, NEVER);
    let _other = Holder::start(ENGINE, http, NEVER);

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    let waited = forward.connected_at().elapsed();
    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let error = stderr(&output);
    assert!(error.contains(&unnamed_holder(port)), "{error}");
    assert!(error.contains(&unnamed_holder(http)), "{error}");
    assert_reported_after_the_whole_wait(waited);
    assert!(fixture.project.container().is_empty(), "Procly created the container");
}

#[test]
fn docker_up_reports_at_once_a_lease_held_by_a_process_it_can_name() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let process = Holder::start(NOT_ENGINE, port, NEVER);

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    let elapsed = process.connected_at().elapsed();
    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let held = format!(
        "port {port} of its Lease is held by process {} {NOT_ENGINE} ",
        process.pid()
    );
    assert!(stderr(&output).contains(&held), "{}", stderr(&output));
    assert_reported_without_waiting(elapsed);
}

#[test]
fn docker_up_does_not_wait_for_the_engine_on_a_lease_when_another_is_held_by_a_named_process() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, http) = fixture_with_2_leases();
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let forward = Holder::start(ENGINE, port, NEVER);
    let process = Holder::start(NOT_ENGINE, http, NEVER);

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    let elapsed = forward.connected_at().elapsed();
    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let error = stderr(&output);
    let held = format!(
        "port {http} of its Lease is held by process {} {NOT_ENGINE} ",
        process.pid()
    );
    assert!(error.contains(&held), "{error}");
    assert!(error.contains(&unnamed_holder(port)), "{error}");
    assert_reported_without_waiting(elapsed);
}

#[test]
fn docker_up_names_a_process_that_takes_the_port_while_it_waits_without_waiting_longer() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let forward = Holder::start(ENGINE, port, NEVER);
    let up = fixture
        .procly
        .command()
        .current_dir(&fixture.main)
        .args(["up", "db"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the procly binary runs");
    let connected = forward.connected_at();
    // Past the first look, so that the process below is seen by a later one.
    std::thread::sleep(Duration::from_secs(2));
    // On the other loopback address, so that the port never stops answering while the process takes it.
    let _process = TcpListener::bind((Ipv6Addr::LOCALHOST, port)).expect("take the port on ::1");

    let output = up.wait_with_output().expect("up ends");

    let elapsed = connected.elapsed();
    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let held = format!("port {port} of its Lease is held by process {} ", std::process::id());
    assert!(stderr(&output).contains(&held), "{}", stderr(&output));
    assert!(elapsed < Duration::from_secs(9), "reported after {elapsed:?}");
}

#[test]
fn docker_up_does_not_wait_for_the_engine_on_a_lease_when_the_container_name_is_held() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let foreign = Foreign::run(&format!("{}-db-1", fixture.project.name), None);
    let forward = Holder::start(ENGINE, port, NEVER);

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    let elapsed = forward.connected_at().elapsed();
    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let error = stderr(&output);
    assert!(
        error.contains(&format!("docker rm --force {}", foreign.name)),
        "{error}"
    );
    assert!(error.contains(&unnamed_holder(port)), "{error}");
    assert_reported_without_waiting(elapsed);
}

#[test]
fn docker_up_does_not_wait_for_the_engine_when_the_container_of_the_service_runs_on_other_ports() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    compose_up_outside_procly(&fixture, free_port());
    let _forward = Holder::start(ENGINE, port, NEVER);
    let started = Instant::now();

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    let elapsed = started.elapsed();
    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let stop = format!("docker compose --project-name {} stop db", fixture.project.name);
    assert!(stderr(&output).contains(&stop), "{}", stderr(&output));
    assert_reported_without_waiting(elapsed);
}

/// A compose file whose service `db` answers HTTP 200, and only 1 s after its container started.
fn slow_http_compose_file(project: &str) -> String {
    format!(
        "name: {project}\nservices:\n  db:\n    image: alpine\n    init: true\n    command:\n      - sh\n      - -c\n      - |\n        \
         printf '%s\\n' 'while read -r line && [ \"$${{#line}}\" -gt 1 ]; do :; done' \
         'printf \"HTTP/1.1 200 OK\\r\\nContent-Length: 0\\r\\n\\r\\n\"' > /answer\n        \
         sleep 1\n        exec nc -lk -p 80 -e sh /answer\n    ports:\n      - \"${{DB_PORT:-1}}:80\"\n"
    )
}

#[test]
fn docker_up_leaves_the_wait_out_of_the_health_timeout() {
    let Some(_docker) = require_docker() else {
        return;
    };
    // Shorter than the wait the start goes through. The service answers only after its start, so a health timeout
    // the wait had spent leaves no time for it, while `docker compose up --wait` on a loaded machine and this delay fit
    // in it.
    let fixture = fixture("health = { path = \"/\", timeout = \"18s\" }\n");
    std::fs::write(
        fixture.main.join("compose.yaml"),
        slow_http_compose_file(&fixture.project.name),
    )
    .expect("write the compose file");
    let port = fixture.port;
    // The Daemon this starts waits for a port being closed longer than the 10 s of `CLOSING_BOUND`, so that the port can
    // be held longer than the health timeout.
    let env = fixture
        .procly
        .command()
        .current_dir(&fixture.main)
        .env("PROCLY_TEST_CLOSING_BOUND_MS", "30000")
        .args(["env", "db"])
        .output()
        .expect("the procly binary runs");
    assert_success(&env);
    let _forward = Holder::start(ENGINE, port, Duration::from_secs(20));

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("db started http://localhost:{port} port {port}\n")
    );
}

#[test]
fn docker_up_of_a_compose_service_that_never_answers_reports_the_timeout_declared() {
    let Some(_docker) = require_docker() else {
        return;
    };
    // The service echoes what it reads, never an HTTP answer. The timeout leaves `docker compose up --wait` the time to
    // create the container on a loaded runner: a `docker compose up` cut short leaves the engine creating it.
    let fixture = fixture("health = { path = \"/\", timeout = \"10s\" }\n");

    let output = fixture.procly.procly_in(&fixture.main, &["up", "--json", "db"]);

    assert_eq!(output.status.code(), Some(124), "stderr: {}", stderr(&output));
    let document = common::json_document(&output);
    assert_eq!(document["result"], serde_json::json!("unhealthy"), "{document}");
    let end = &document["end"];
    assert_eq!(end["kind"], serde_json::json!("health_timeout"), "{document}");
    assert_eq!(end["timeout_ms"], serde_json::json!(10000), "{document}");
    let starting = end["starting_ms"].as_u64().expect("the time the start took");
    assert!(starting > 0 && starting <= 10000, "{document}");

    let text = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(text.status.code(), Some(124), "stderr: {}", stderr(&text));
    let error = stderr(&text);
    assert!(
        error.contains("service db did not become healthy within 10s, ")
            && error.contains(" of it spent starting its container, its container was stopped"),
        "{error}"
    );
}

#[test]
fn doctor_reports_a_lease_only_the_engine_listens_on_without_waiting() {
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let forward = Holder::start(ENGINE, port, NEVER);

    let output = fixture.procly.procly_in(&fixture.main, &["doctor"]);

    let elapsed = forward.connected_at().elapsed();
    assert!(
        stdout(&output).contains(&format!("port {port} of "))
            && stdout(&output).contains("is held by something Procly cannot name"),
        "{}\n{}",
        stdout(&output),
        stderr(&output)
    );
    assert_reported_without_waiting(elapsed);
}

/// A stand-in `docker` for a Compose service that needs no Docker engine: `compose version` and `compose config`
/// answer for the service `db` of [`fixture`], publishing `$DB_PORT`, and `ps` lists nothing. While a `ps-hangs` file
/// sits next to it, a `ps` looking for what publishes a port runs past the time limit of the lookup, as a slow engine
/// does.
const STAND_IN_DOCKER: &str = r#"#!/bin/sh
dir=$(dirname "$0")
case "$*" in
    *"version --short"*) echo 2.29.1 ;;
    *"config --format json"*) printf '{"name":"stand-in","services":{"db":{"ports":[{"published":"%s"}]}}}\n' "$DB_PORT" ;;
    "ps "*publish=*) [ ! -f "$dir/ps-hangs" ] || exec sleep 8 ;;
esac
exit 0
"#;

/// The directory of a [`STAND_IN_DOCKER`], whose `ps` runs past the time limit of the lookup when `ps_hangs`.
fn stand_in_docker(fixture: &Fixture, ps_hangs: bool) -> PathBuf {
    let bin = fixture.procly.scratch().join("bin");
    std::fs::create_dir_all(&bin).expect("create the bin directory");
    let docker = bin.join("docker");
    std::fs::write(&docker, STAND_IN_DOCKER).expect("write the stand-in docker");
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
    if ps_hangs {
        std::fs::write(bin.join("ps-hangs"), "").expect("make ps hang");
    }
    bin
}

/// Runs `procly` in the Main worktree with the stand-in `docker` of `bin` first on the `PATH`. The Daemon it starts
/// keeps that `PATH` and waits for no port the engine may be closing.
fn procly_with_docker(fixture: &Fixture, bin: &Path, args: &[&str]) -> std::process::Output {
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    fixture
        .procly
        .command()
        .current_dir(&fixture.main)
        .env("PATH", path)
        .env("PROCLY_TEST_CLOSING_BOUND_MS", "1")
        .args(args)
        .output()
        .expect("the procly binary runs")
}

#[test]
fn a_lease_only_the_engine_listens_on_while_docker_does_not_answer_is_held_by_a_container_docker_did_not_name() {
    let fixture = fixture("");
    let port = fixture.port;
    let bin = stand_in_docker(&fixture, true);
    assert_success(&procly_with_docker(&fixture, &bin, &["env", "db"]));
    let _forward = Holder::start(ENGINE, port, NEVER);

    let output = procly_with_docker(&fixture, &bin, &["up", "--json", "db"]);

    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let document = common::json_document(&output);
    assert_eq!(
        document["conflicts"][0]["occupant"],
        serde_json::json!({ "kind": "unknown", "find": format!("docker ps --filter publish={port}"), "container": true }),
        "{document}"
    );

    let text = procly_with_docker(&fixture, &bin, &["up", "db"]);

    assert_eq!(text.status.code(), Some(5), "stderr: {}", stderr(&text));
    assert!(
        stderr(&text).contains(&format!(
            "port {port} of its Lease is held by a container Docker did not name in time, find it with `docker ps \
             --filter publish={port}`"
        )),
        "{}",
        stderr(&text)
    );

    let doctor = procly_with_docker(&fixture, &bin, &["doctor"]);

    assert!(
        stdout(&doctor).contains(&format!("port {port} of "))
            && stdout(&doctor).contains("is held by a container Docker did not name in time")
            && stdout(&doctor).contains(&format!("docker ps --filter publish={port}")),
        "{}\n{}",
        stdout(&doctor),
        stderr(&doctor)
    );
}

#[test]
fn a_lease_only_the_engine_listens_on_while_docker_lists_no_container_is_held_by_something_procly_cannot_name() {
    let fixture = fixture("");
    let port = fixture.port;
    let bin = stand_in_docker(&fixture, false);
    assert_success(&procly_with_docker(&fixture, &bin, &["env", "db"]));
    let _forward = Holder::start(ENGINE, port, NEVER);

    let output = procly_with_docker(&fixture, &bin, &["up", "--json", "db"]);

    assert_eq!(output.status.code(), Some(5), "stderr: {}", stderr(&output));
    let document = common::json_document(&output);
    assert_eq!(
        document["conflicts"][0]["occupant"],
        serde_json::json!({ "kind": "unknown", "find": format!("lsof -nP -iTCP:{port} -sTCP:LISTEN") }),
        "{document}"
    );

    let text = procly_with_docker(&fixture, &bin, &["up", "db"]);

    assert!(
        stderr(&text).contains(&format!(
            "port {port} of its Lease is held by something Procly cannot name started outside Procly, find it with \
             `lsof -nP -iTCP:{port} -sTCP:LISTEN`"
        )),
        "{}",
        stderr(&text)
    );
}

/// Declares another port for `db` in the `procly.toml` of the Worktree `dir`, with a Grace period of 1 minute.
fn declare(dir: &Path, port: u16) {
    std::fs::write(dir.join("procly.toml"), config(port, "grace_period = \"1m\"\n")).expect("write the config");
}

/// A [`fixture`] with a Grace period of 1 minute whose Main worktree brought `db` up on its declared port, let it go
/// when `let_go`, then declared the port returned instead.
fn declared_port_changed(let_go: bool) -> (Fixture, u16) {
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    if let_go {
        assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    }
    let moved = free_port();
    declare(&fixture.main, moved);
    (fixture, moved)
}

/// As [`declared_port_changed`], once the other Worktree needs the container and the Main worktree no longer does.
fn declared_port_changed_under_another_worktree() -> (Fixture, u16) {
    let fixture = fixture("grace_period = \"1m\"\n");
    for worktree in [&fixture.main, &fixture.other] {
        assert_success(&fixture.procly.procly_in(worktree, &["up", "db"]));
    }
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    let moved = free_port();
    declare(&fixture.main, moved);
    (fixture, moved)
}

/// The Lease of `db` in `leases.json`, its port and the declared port it was granted under.
fn stored_lease(fixture: &Fixture) -> (u64, u64) {
    let document = std::fs::read_to_string(fixture.procly.state_dir().join("leases.json")).expect("read the leases");
    let document: serde_json::Value = serde_json::from_str(&document).expect("the leases are JSON");
    let lease = document["leases"]
        .as_array()
        .expect("a list of leases")
        .iter()
        .find(|lease| lease["service"] == "db" && lease["port_name"] == "db")
        .unwrap_or_else(|| panic!("no Lease of db in {document}"));
    (
        lease["port"].as_u64().expect("a port"),
        lease["declared"].as_u64().expect("a declared port"),
    )
}

/// What `up` says once it started the container of `db`, which no Worktree needed, again on the Lease it moved.
fn started_again(from: u16, to: u16) -> String {
    format!(
        "procly: warning: Lease db.db moved from port {from} to port {to}, so the container of db, which no Worktree \
         needed, was stopped and started again on it\n"
    )
}

/// What `up` and `status` say of the Lease of `db` a container some Worktree needs keeps.
fn kept_until_down(port: u16, declared: u16) -> String {
    format!(
        "Lease db.db port {port} differs from its declared port {declared}, it moves there once db stops: run `procly \
         down db` in every Worktree that needs it, then `procly up db`\n"
    )
}

/// What `up` says in a Worktree that declares `here` for `db` while the Main worktree declares `main`.
fn declares_other_ports(here: u16, main: u16) -> String {
    format!(
        "procly: warning: this Worktree declares db = {here} for the ports of service db and the Main worktree declares \
         db = {main}: the container every Worktree shares runs on the ports of the Main worktree, declare the same ones \
         here, as by merging its change\n"
    )
}

/// The path of `dir` as Procly names it, its symbolic links resolved.
fn canonical(dir: &Path) -> String {
    dir.canonicalize().expect("the Worktree exists").display().to_string()
}

#[test]
fn docker_up_moves_a_container_in_its_grace_period_to_its_new_declared_port_and_says_so() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(true);
    fixture.procly.advance_clock(Duration::from_secs(30));
    assert!(fixture.project.is_running(), "stopped before the Grace period ended");

    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
    assert_eq!(stderr(&up), started_again(fixture.port, moved));
    assert_eq!(stored_lease(&fixture), (moved.into(), moved.into()));
    assert!(listens(moved), "nothing listens on {moved}");
    wait_until_host_port_closes(fixture.port);
    // The Grace period of the container it replaced never stops the one that is needed now.
    fixture.procly.advance_clock(Duration::from_mins(10));
    std::thread::sleep(Duration::from_millis(500));
    assert!(fixture.project.is_running());
    let again = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_eq!(stdout(&again), format!("db reused db port {moved}\n"));
    assert_eq!(stderr(&again), "");
}

#[test]
fn docker_up_moves_the_container_a_restarted_daemon_re_attached_to_its_new_declared_port() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(true);
    fixture.procly.kill_daemon();

    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
    assert_eq!(stderr(&up), started_again(fixture.port, moved));
}

#[test]
fn docker_env_moves_the_lease_of_a_container_in_its_grace_period_and_the_next_up_moves_the_container() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(true);

    let env = fixture.procly.procly_in(&fixture.main, &["env", "db"]);

    assert_eq!(db_port(&env), moved);
    assert_eq!(stored_lease(&fixture), (moved.into(), moved.into()));
    assert!(listens(fixture.port), "env stopped the container");
    // The Worktree that brings it up still declares the old port: the container joins the Lease, never the reverse.
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
    assert_eq!(
        stderr(&up),
        declares_other_ports(fixture.port, moved) + &started_again(fixture.port, moved)
    );
    assert!(listens(moved), "nothing listens on {moved}");
}

#[test]
fn docker_env_keeps_the_lease_a_container_is_being_started_on_when_its_declared_port_changes_again() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    let gate = fixture.procly.scratch().join("gate");
    std::fs::create_dir(&gate).expect("create the gate");
    std::fs::write(gate.join("db.go"), "").expect("open the gate");
    let up = fixture
        .procly
        .command()
        .current_dir(&fixture.main)
        .env("PROCLY_TEST_START_GATE", &gate)
        .args(["up", "db"])
        .output()
        .expect("procly runs");
    assert_success(&up);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    for file in ["db.go", "db.waiting"] {
        std::fs::remove_file(gate.join(file)).expect("close the gate");
    }
    let (moved, later) = (free_port(), free_port());
    declare(&fixture.main, moved);

    let (during, up) = std::thread::scope(|scope| {
        let up = scope.spawn(|| fixture.procly.procly_in(&fixture.main, &["up", "db"]));
        eventually("the start of db to wait at the gate", || {
            gate.join("db.waiting").exists() || up.is_finished()
        });
        assert!(gate.join("db.waiting").exists(), "the start never reached the gate");
        declare(&fixture.main, later);
        let during = fixture.procly.procly_in(&fixture.main, &["env", "db"]);
        std::fs::write(gate.join("db.go"), "").expect("open the gate");
        (during, up.join().expect("procly runs"))
    });

    assert_eq!(
        db_port(&during),
        moved,
        "the Lease moved under a container being started"
    );
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
}

#[test]
fn docker_a_restart_moves_the_container_only_its_worktree_needs_to_its_new_declared_port() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(false);

    let restart = fixture.procly.procly_in(&fixture.main, &["restart", "db"]);

    assert_success(&restart);
    assert_eq!(stdout(&restart), format!("db restarted db port {moved}\n"));
    assert_eq!(stderr(&restart), started_again(fixture.port, moved));
    assert!(listens(moved), "nothing listens on {moved}");
}

#[test]
fn docker_up_starts_a_container_stopped_outside_procly_on_its_new_declared_port() {
    let Some(_docker) = require_docker() else {
        return;
    };
    // Still counted for the Main worktree, the only one to need it.
    let (fixture, moved) = declared_port_changed(false);
    assert_success(&fixture.project.docker(&["stop", "db"]));

    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
    assert_eq!(stderr(&up), "");
    assert_eq!(stored_lease(&fixture), (moved.into(), moved.into()));
    assert!(listens(moved), "nothing listens on {moved}");
}

#[test]
fn docker_a_worktree_release_releases_the_lease_of_a_container_stopped_outside_procly() {
    let Some(_docker) = require_docker() else {
        return;
    };
    // Another Worktree is still counted, which keeps no Lease of a container that does not run.
    let (fixture, moved) = declared_port_changed_under_another_worktree();
    let port = fixture.port;
    assert_success(&fixture.project.docker(&["stop", "db"]));

    let dry_run = fixture
        .procly
        .procly_in(&fixture.main, &["worktree", "release", "--dry-run"]);
    let release = fixture.procly.procly_in(&fixture.main, &["worktree", "release"]);

    assert_success(&dry_run);
    assert_eq!(stdout(&dry_run), format!("lease db.db port {port} would release\n"));
    assert_success(&release);
    assert_eq!(stdout(&release), format!("lease db.db port {port} released\n"));
    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
}

#[test]
fn docker_a_worktree_release_keeps_the_lease_of_a_paused_container_and_of_one_docker_cannot_tell_about() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    let bin = failing_docker(&fixture);
    assert_success(&up_through(&fixture, &bin));
    let kept = format!("lease db.db port {} kept, its container still runs\n", fixture.port);
    assert_success(&fixture.project.docker(&["pause", "db"]));

    let paused = fixture.procly.procly_in(&fixture.main, &["worktree", "release"]);

    assert_success(&fixture.project.docker(&["unpause", "db"]));
    assert!(stdout(&paused).ends_with(&kept), "{}", stdout(&paused));
    std::fs::write(bin.join("fails"), "").expect("make docker fail");
    let untold = fixture.procly.procly_in(&fixture.main, &["worktree", "release"]);
    assert_eq!(stdout(&untold), format!("nothing to release\n{kept}"));
    // An `up` that Docker cannot answer loses no count of the container either.
    let up = up_through(&fixture, &bin);
    assert_eq!(up.status.code(), Some(125), "{}", stderr(&up));
    std::fs::remove_file(bin.join("fails")).expect("make docker answer");
    let reused = up_through(&fixture, &bin);
    assert_eq!(stdout(&reused), format!("db reused db port {}\n", fixture.port));
}

#[test]
fn docker_a_worktree_release_keeps_the_lease_of_a_stopped_container_another_worktree_is_starting_again() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let gate = fixture.procly.scratch().join("gate");
    std::fs::create_dir(&gate).expect("create the gate");
    std::fs::write(gate.join("db.go"), "").expect("open the gate");
    let up = fixture
        .procly
        .command()
        .current_dir(&fixture.main)
        .env("PROCLY_TEST_START_GATE", &gate)
        .args(["up", "db"])
        .output()
        .expect("procly runs");
    assert_success(&up);
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    assert_success(&fixture.project.docker(&["stop", "db"]));
    for file in ["db.go", "db.waiting"] {
        std::fs::remove_file(gate.join(file)).expect("close the gate");
    }

    let (dry_run, release, up) = std::thread::scope(|scope| {
        let up = scope.spawn(|| fixture.procly.procly_in(&fixture.other, &["up", "db"]));
        eventually("the start of db to wait at the gate", || {
            gate.join("db.waiting").exists() || up.is_finished()
        });
        assert!(gate.join("db.waiting").exists(), "the start never reached the gate");
        let dry_run = fixture
            .procly
            .procly_in(&fixture.main, &["worktree", "release", "--dry-run"]);
        let release = fixture.procly.procly_in(&fixture.main, &["worktree", "release"]);
        std::fs::write(gate.join("db.go"), "").expect("open the gate");
        (dry_run, release, up.join().expect("procly runs"))
    });

    let kept = format!("lease db.db port {} kept, its container still runs\n", fixture.port);
    assert!(stdout(&dry_run).ends_with(&kept), "{}", stdout(&dry_run));
    assert!(stdout(&release).ends_with(&kept), "{}", stdout(&release));
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {}\n", fixture.port));
}

/// A stand-in `docker` that passes every call to the real one, and fails each while a `fails` file sits next to it, as
/// an engine that is down does. Returns its directory.
fn failing_docker(fixture: &Fixture) -> PathBuf {
    let real = Command::new("sh")
        .args(["-c", "command -v docker"])
        .output()
        .expect("sh runs");
    let real = String::from_utf8(real.stdout).expect("a path").trim().to_owned();
    let bin = fixture.procly.scratch().join("bin");
    std::fs::create_dir_all(&bin).expect("create the bin directory");
    let docker = bin.join("docker");
    let script = format!("#!/bin/sh\n[ ! -f \"$(dirname \"$0\")/fails\" ] || exit 1\nexec \"{real}\" \"$@\"\n");
    std::fs::write(&docker, script).expect("write the stand-in docker");
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).expect("make it executable");
    bin
}

#[test]
fn docker_a_new_declared_port_is_refused_while_another_worktree_needs_the_container() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed_under_another_worktree();
    let port = fixture.port;
    let other = canonical(&fixture.other);
    let refusal = format!(
        "procly: the declared port of Port name db of service db changed from {port} to {moved}, but its container is \
         still needed on port {port} by {other}: let it go with `cd {other} && procly down db`, then run this command \
         again\n"
    );

    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(up.status.code(), Some(125), "{}", stderr(&up));
    assert_eq!(stderr(&up), refusal);
    assert_eq!(stored_lease(&fixture), (port.into(), port.into()));
    assert_eq!(db_port(&fixture.procly.procly_in(&fixture.main, &["env", "db"])), port);
    assert!(listens(port), "the container was stopped");
    // Stopped outside Procly, it is still the container that Worktree needs.
    assert_success(&fixture.project.docker(&["stop", "db"]));
    let stopped = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_eq!(stopped.status.code(), Some(125), "{}", stderr(&stopped));
    assert_eq!(stderr(&stopped), refusal);
    // The command it names frees it.
    assert_success(&fixture.procly.procly_in(&fixture.other, &["down", "db"]));
    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
}

#[test]
fn docker_a_refused_restart_onto_a_new_declared_port_lets_go_of_nothing_and_names_every_worktree() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(false);
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let (main, other) = (canonical(&fixture.main), canonical(&fixture.other));

    let restart = fixture.procly.procly_in(&fixture.main, &["restart", "db"]);

    assert_eq!(restart.status.code(), Some(125), "{}", stderr(&restart));
    assert_eq!(
        stderr(&restart),
        format!(
            "procly: the declared port of Port name db of service db changed from {port} to {moved}, but its container \
             is still needed on port {port} by {main} and {other}: let it go with `cd {main} && procly down db` and \
             `cd {other} && procly down db`, then run this command again\n"
        )
    );
    let down = fixture.procly.procly_in(&fixture.other, &["down", "db"]);
    assert_eq!(stdout(&down), "db released, 1 other Worktree still needs it\n");
}

#[test]
fn docker_a_reuse_on_the_old_port_says_in_up_and_in_status_that_a_down_moves_the_lease() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(false);
    let port = fixture.port;

    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&up);
    assert_eq!(stdout(&up), format!("db reused db port {port}\n"));
    assert_eq!(
        stderr(&up),
        format!("procly: warning: {}", kept_until_down(port, moved))
    );
    assert_eq!(db_port(&fixture.procly.procly_in(&fixture.main, &["env", "db"])), port);
    let status = stdout(&fixture.procly.procly_in(&fixture.main, &["status"]));
    assert!(
        status.contains(&format!("    {}", kept_until_down(port, moved))),
        "{status}"
    );
    let json = json_succeeded(&fixture.procly.procly_in(&fixture.main, &["status", "--json"]));
    assert_eq!(
        json["repositories"][0]["worktrees"][0]["stale_leases"],
        serde_json::json!([{ "service": "db", "port_name": "db", "port": port, "declared": moved }]),
        "{json}"
    );
    // The Worktree that does not need it is told nothing, nor is anyone once no Worktree does.
    let other = stdout(&fixture.procly.procly_in(&fixture.other, &["status"]));
    assert!(!other.contains("differs from its declared port"), "{other}");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    let after = fixture.procly.procly_in(&fixture.main, &["status", "--json"]);
    assert!(!stdout(&after).contains("stale_leases"), "{}", stdout(&after));
}

#[test]
fn docker_a_worktree_that_declares_the_old_port_reuses_the_container_and_never_moves_it_back() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(true);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));

    // Stopped outside Procly while the Main worktree needs it, it starts again on the same Lease.
    assert_success(&fixture.project.docker(&["stop", "db"]));
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
    // Needed by the Main worktree, then by none, during its Grace period.
    for needed in [true, false] {
        if !needed {
            assert_success(&fixture.procly.procly_in(&fixture.other, &["down", "db"]));
            assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
        }
        let env = fixture.procly.procly_in(&fixture.other, &["env", "db"]);
        assert_eq!(db_port(&env), moved, "needed: {needed}");
        let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
        assert_success(&up);
        assert_eq!(stdout(&up), format!("db reused db port {moved}\n"), "needed: {needed}");
        assert_eq!(
            stderr(&up),
            declares_other_ports(fixture.port, moved),
            "needed: {needed}"
        );
        assert_eq!(stored_lease(&fixture), (moved.into(), moved.into()), "needed: {needed}");
    }
}

#[test]
fn docker_a_worktree_that_merged_the_new_declared_port_moves_the_container_as_the_main_worktree_does() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(false);
    declare(&fixture.other, moved);

    let refused = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    let main = canonical(&fixture.main);
    assert_eq!(refused.status.code(), Some(125), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains(&format!("by {main}: let it go with `cd {main} && procly down db`")),
        "{}",
        stderr(&refused)
    );
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    let env = fixture.procly.procly_in(&fixture.other, &["env", "db"]);
    assert_eq!(db_port(&env), moved);
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
    assert_eq!(stderr(&up), started_again(fixture.port, moved));
}

#[test]
fn docker_a_new_declared_port_held_by_a_process_leaves_the_container_to_its_grace_period() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(true);
    let _held = TcpListener::bind(("127.0.0.1", moved)).expect("hold the new declared port");

    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(up.status.code(), Some(125), "{}", stderr(&up));
    assert!(
        stderr(&up).contains(&format!(
            "the declared port {moved} of Port name db of service db is held by"
        )),
        "{}",
        stderr(&up)
    );
    assert!(listens(fixture.port), "the container was stopped");
    fixture.procly.advance_clock(Duration::from_secs(61));
    eventually("the container to stop after the Grace period", || {
        !fixture.project.is_running()
    });
}

#[test]
fn docker_a_container_on_a_fallback_port_is_reused_in_its_grace_period_once_its_declared_port_is_free() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    // The fallback comes from the Range, which parallel tests must not share.
    fixture.procly.narrow_range();
    let held = TcpListener::bind(("127.0.0.1", fixture.port)).expect("hold the declared port");
    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_success(&up);
    let fallback = db_port(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    assert_ne!(fallback, fixture.port);
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    drop(held);

    // The declaration did not change, so nothing moves under a container that runs.
    let env = fixture.procly.procly_in(&fixture.main, &["env", "db"]);
    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(db_port(&env), fallback);
    assert_eq!(stdout(&up), format!("db reused db port {fallback}\n"));
    assert_eq!(stderr(&up), "");
}

#[test]
fn docker_2_port_names_whose_declared_ports_were_swapped_move_with_the_container_in_its_grace_period() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, http) = fixture_with_2_leases();
    let db = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    common::replace_in(
        &fixture.main.join("procly.toml"),
        &format!("ports = {{ db = {db}, http = {http} }}"),
        &format!("ports = {{ db = {http}, http = {db} }}"),
    );

    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_success(&up);
    let env = fixture.procly.procly_in(&fixture.main, &["env", "db"]);
    assert_eq!(db_port(&env), http);
    assert!(
        stdout(&env).contains(&format!("export PORT_HTTP='{db}'\n")),
        "{}",
        stdout(&env)
    );
    for (port_name, from, to) in [("db", db, http), ("http", http, db)] {
        let moved = format!("Lease db.{port_name} moved from port {from} to port {to}");
        assert!(stderr(&up).contains(&moved), "{}", stderr(&up));
    }
}

/// Makes the compose file of `fixture` publish `port`, whatever its environment.
fn publish(fixture: &Fixture, port: u16) {
    common::replace_in(
        &fixture.main.join("compose.yaml"),
        "\"${DB_PORT:-1}:80\"",
        &format!("\"{port}:80\""),
    );
}

#[test]
fn docker_a_compose_file_that_still_publishes_the_old_port_is_told_about_the_declared_port_change_each_time() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(true);
    let port = fixture.port;
    publish(&fixture, port);
    let refusal = format!(
        "procly: the declared port of Port name db of service db changed from {port} to {moved}, but the compose \
         service db still publishes port {port}: publish port {moved} there, or declare port {port} again in \
         {}/procly.toml\n",
        canonical(&fixture.main)
    );

    // The first `up` moved the Lease, so the next one finds it on the new port already.
    for attempt in 1..=2 {
        let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

        assert_eq!(up.status.code(), Some(125), "attempt {attempt}: {}", stderr(&up));
        assert_eq!(stderr(&up), refusal, "attempt {attempt}");
        assert!(fixture.project.is_running(), "attempt {attempt} stopped the container");
    }
    // The Lease moved while the container did not, which the status tells in the Worktree that holds the Lease.
    let left = format!(
        "    Lease db.db moved to port {moved} while the container of db was started on port {port}, the next `procly up \
         db` starts it again on its Lease\n"
    );
    let status = stdout(&fixture.procly.procly_in(&fixture.main, &["status"]));
    assert!(status.contains(&left), "{status}");
    let json = json_succeeded(&fixture.procly.procly_in(&fixture.main, &["status", "--json"]));
    assert_eq!(
        json["repositories"][0]["worktrees"][0]["moved_leases"],
        serde_json::json!([{ "service": "db", "port_name": "db", "port": moved, "started_on": port }]),
        "{json}"
    );
    let other = stdout(&fixture.procly.procly_in(&fixture.other, &["status"]));
    assert!(!other.contains("Lease db.db"), "{other}");
    // A compose file on a port that was never declared is not told about the change.
    common::replace_in(
        &fixture.main.join("compose.yaml"),
        &format!("\"{port}:80\""),
        &format!("\"{}:80\"", free_port()),
    );
    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert!(
        stderr(&up).contains(&format!("does not publish port {moved}, the Lease of Port name db")),
        "{}",
        stderr(&up)
    );
}

#[test]
fn docker_a_compose_file_on_the_new_port_while_the_lease_is_still_needed_names_who_needs_it() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(false);
    let port = fixture.port;
    // The Lease stays on the old port for the Main worktree, which still needs the container.
    assert_success(&fixture.project.docker(&["stop", "db"]));
    publish(&fixture, moved);

    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_eq!(up.status.code(), Some(125), "{}", stderr(&up));
    let main = canonical(&fixture.main);
    assert_eq!(
        stderr(&up),
        format!(
            "procly: the declared port of Port name db of service db changed from {port} to {moved}, but its container \
             is still needed on port {port} by {main}: let it go with `cd {main} && procly down db`, then run this \
             command again\n"
        )
    );
    // A compose file on neither port is not told about the change.
    let third = free_port();
    common::replace_in(
        &fixture.main.join("compose.yaml"),
        &format!("\"{moved}:80\""),
        &format!("\"{third}:80\""),
    );
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert!(
        stderr(&up).contains(&format!("does not publish port {port}, the Lease of Port name db")),
        "{}",
        stderr(&up)
    );
    // What the refusal names solves it, from the Worktree that was refused.
    common::replace_in(
        &fixture.main.join("compose.yaml"),
        &format!("\"{third}:80\""),
        &format!("\"{moved}:80\""),
    );
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
}

#[test]
fn docker_a_worktree_on_the_old_port_starts_a_stopped_container_on_the_port_of_the_main_worktree() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(true);

    for outside in [true, false] {
        assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
        for worktree in [&fixture.main, &fixture.other] {
            assert_success(&fixture.procly.procly_in(worktree, &["down", "db"]));
        }
        if outside {
            assert_success(&fixture.project.docker(&["stop", "db"]));
        } else {
            fixture.procly.advance_clock(Duration::from_secs(61));
            eventually("the container to stop after the Grace period", || {
                fixture.procly.daemon_log().contains("no Worktree needs it\n") && !fixture.project.is_running()
            });
        }
        wait_until_host_port_closes(moved);

        let env = fixture.procly.procly_in(&fixture.other, &["env", "db"]);
        assert_eq!(db_port(&env), moved, "outside: {outside}");
        assert_eq!(
            stored_lease(&fixture),
            (moved.into(), moved.into()),
            "outside: {outside}"
        );
        let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

        assert_success(&up);
        assert_eq!(
            stdout(&up),
            format!("db started db port {moved}\n"),
            "outside: {outside}"
        );
        assert_eq!(
            stderr(&up),
            declares_other_ports(fixture.port, moved),
            "outside: {outside}"
        );
        assert_eq!(
            stored_lease(&fixture),
            (moved.into(), moved.into()),
            "outside: {outside}"
        );
        let main = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
        assert_success(&main);
        assert_eq!(
            stdout(&main),
            format!("db reused db port {moved}\n"),
            "outside: {outside}"
        );
        assert_eq!(stderr(&main), "", "outside: {outside}");
    }
    let json = json_succeeded(&fixture.procly.procly_in(&fixture.other, &["up", "--json", "db"]));
    let warning = declares_other_ports(fixture.port, moved);
    assert_eq!(
        json["services"][0]["warnings"],
        serde_json::json!([warning.trim_start_matches("procly: warning: ").trim_end()]),
        "{json}"
    );
}

#[test]
fn docker_a_container_the_main_worktree_needs_starts_again_on_the_old_port_from_a_worktree_that_declares_it() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(false);
    let port = fixture.port;
    assert_success(&fixture.project.docker(&["stop", "db"]));

    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {port}\n"));
    assert_eq!(
        stderr(&up),
        declares_other_ports(port, moved) + "procly: warning: " + &kept_until_down(port, moved)
    );
    // The Lease of another Service on a Port name of the same name is not one the container left.
    let cache = config(free_port(), "")
        .replace("services.db", "services.cache")
        .replace("DB_PORT", "CACHE_PORT");
    std::fs::write(
        fixture.main.join("procly.toml"),
        config(moved, "grace_period = \"1m\"\n") + &cache,
    )
    .expect("write the config");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "cache"]));
    let status = stdout(&fixture.procly.procly_in(&fixture.main, &["status"]));
    assert!(!status.contains("moved to port"), "{status}");
}

#[test]
fn docker_the_only_worktree_to_need_a_container_on_the_old_port_moves_it_by_following_the_advice() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let moved = free_port();
    declare(&fixture.main, moved);

    let reuse = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_success(&reuse);
    assert_eq!(stdout(&reuse), format!("db reused db port {port}\n"));
    assert_eq!(
        stderr(&reuse),
        declares_other_ports(port, moved) + "procly: warning: " + &kept_until_down(port, moved)
    );
    let status = stdout(&fixture.procly.procly_in(&fixture.other, &["status"]));
    assert!(status.contains(&kept_until_down(port, moved)), "{status}");
    // The advice, followed from that Worktree, which still declares the old port.
    assert_success(&fixture.procly.procly_in(&fixture.other, &["down", "db"]));
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {moved}\n"));
    assert_eq!(
        stderr(&up),
        declares_other_ports(port, moved) + &started_again(port, moved)
    );
    let status = stdout(&fixture.procly.procly_in(&fixture.other, &["status"]));
    assert!(!status.contains("Lease db.db"), "{status}");
}

#[test]
fn docker_a_worktree_that_lacks_a_port_of_the_main_worktree_starts_the_container_on_both() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, http) = fixture_with_2_leases();
    let db = fixture.port;

    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_success(&up);
    assert_eq!(
        stdout(&up),
        format!("db started db port {db}, http://localhost:{http} port {http}\n")
    );
    assert!(
        stderr(&up).contains(&format!(
            "this Worktree declares db = {db} for the ports of service db and the Main worktree declares db = {db}, \
             http = {http}: "
        )),
        "{}",
        stderr(&up)
    );
    let main = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert!(stdout(&main).starts_with("db reused "), "{}", stdout(&main));
}

#[test]
fn a_main_worktree_whose_configuration_cannot_be_read_keeps_its_leases_from_the_ports_of_another_one() {
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    declare(&fixture.other, free_port());
    std::fs::write(fixture.main.join("procly.toml"), "[services.db\n").expect("break the config");

    let env = fixture.procly.procly_in(&fixture.other, &["env", "db"]);

    assert_eq!(db_port(&env), fixture.port);
}

#[test]
fn a_service_only_another_worktree_declares_never_takes_the_port_the_main_worktree_declares_for_its_own() {
    let fixture = fixture("");
    let (first, _) = fixture.procly.narrow_range();
    let port = fixture.port;
    // `later` declares the first port of the Range and has no Lease yet.
    let later = format!("[services.later]\nrun = \"sleep 60\"\nports = {{ http = {first} }}\n");
    std::fs::write(fixture.main.join("procly.toml"), config(port, &later)).expect("write the config");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let extra = config(port, "").replace("services.db", "services.extra");
    std::fs::write(fixture.other.join("procly.toml"), extra).expect("write the config");

    let extra = fixture.procly.procly_in(&fixture.other, &["env", "extra"]);

    assert!(![port, first].contains(&db_port(&extra)), "{}", stdout(&extra));
    assert_eq!(stored_lease(&fixture), (port.into(), port.into()));
}

#[test]
fn docker_a_worktree_whose_container_did_not_start_again_after_an_outside_stop_no_longer_counts_after_its_down() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.project.docker(&["stop", "db"]));
    let compose = std::fs::read_to_string(fixture.main.join("compose.yaml")).expect("read the compose file");
    publish(&fixture, free_port());
    let failed = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_eq!(failed.status.code(), Some(125), "{}", stderr(&failed));
    std::fs::write(fixture.main.join("compose.yaml"), compose).expect("restore the compose file");

    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));

    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let down = fixture.procly.procly_in(&fixture.other, &["down", "db"]);
    assert_eq!(
        stdout(&down),
        "db released, it stops after 1m unless a Worktree needs it again\n"
    );
}

/// Why the `procly.toml` of the Main worktree no longer declares `db`, while the Worktrees that declare it go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Undeclared {
    Unreadable,
    Absent,
    Missing,
}

impl Undeclared {
    const ALL: [Self; 3] = [Self::Unreadable, Self::Absent, Self::Missing];

    /// Makes it so in the Main worktree of `fixture`.
    fn apply(self, fixture: &Fixture) {
        let file = fixture.main.join("procly.toml");
        match self {
            Self::Unreadable => std::fs::write(file, "[services.db\n").expect("break the config"),
            Self::Absent => std::fs::remove_file(file).expect("remove the config"),
            Self::Missing => {
                std::fs::write(file, "[services.web]\nrun = \"sleep 60\"\n").expect("write the config");
            }
        }
    }

    /// What `env` and `up` say in a Worktree that declares `here` while the Lease of `db` stays on `port`.
    fn warning(self, fixture: &Fixture, port: u16, here: u16) -> String {
        let file = format!("{}/procly.toml", canonical(&fixture.main));
        let (reason, fix) = match self {
            Self::Unreadable => (
                format!("its configuration cannot be read: invalid TOML in {file}"),
                "fix it",
            ),
            Self::Absent => (format!("{file} does not exist"), "declare service db there"),
            Self::Missing => (
                format!("{file} does not declare service db"),
                "declare service db there",
            ),
        };
        format!(
            "Lease db.db stays on port {port} although this Worktree declares port {here}: only the Main worktree \
             moves the Leases of a container every Worktree shares, and {reason}, {fix} to have them follow it"
        )
    }
}

/// Where the container of `db` stands once the Main worktree brought it up on its declared port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    /// It runs out its Grace period.
    InGracePeriod,
    /// It was stopped from outside Procly during its Grace period.
    StoppedInGracePeriod,
    /// It was stopped from outside Procly while the Main worktree needs it.
    StoppedWhileNeeded,
}

/// Checks that a Worktree declaring another port for `db` moves neither its Lease nor its container while `undeclared`
/// holds in the Main worktree, wherever the container stands, and that the Main worktree finds it on its port after.
fn assert_the_container_stays_on_the_port_of_the_main_worktree(undeclared: Undeclared) {
    let fixture = fixture("grace_period = \"1m\"\n");
    let port = fixture.port;
    let restored = std::fs::read_to_string(fixture.main.join("procly.toml")).expect("read the config");
    let here = free_port();
    declare(&fixture.other, here);
    let stays = undeclared.warning(&fixture, port, here);
    let warned = format!("procly: warning: {stays}\n");

    for left in [
        Left::InGracePeriod,
        Left::StoppedInGracePeriod,
        Left::StoppedWhileNeeded,
    ] {
        assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
        if left != Left::StoppedWhileNeeded {
            for worktree in [&fixture.main, &fixture.other] {
                assert_success(&fixture.procly.procly_in(worktree, &["down", "db"]));
            }
        }
        if left != Left::InGracePeriod {
            assert_success(&fixture.project.docker(&["stop", "db"]));
            wait_until_host_port_closes(port);
        }
        undeclared.apply(&fixture);

        let env = fixture.procly.procly_in(&fixture.other, &["env", "db"]);
        assert_eq!(db_port(&env), port, "{left:?}");
        assert_eq!(stderr(&env), warned, "{left:?}");
        assert_eq!(stored_lease(&fixture), (port.into(), port.into()), "{left:?}");
        let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
        assert_success(&up);
        let outcome = if left == Left::InGracePeriod {
            "reused"
        } else {
            "started"
        };
        assert_eq!(stdout(&up), format!("db {outcome} db port {port}\n"), "{left:?}");
        assert_eq!(stderr(&up), warned, "{left:?}");
        assert_eq!(stored_lease(&fixture), (port.into(), port.into()), "{left:?}");
        assert!(listens(port), "{left:?}: nothing listens on {port}");
        let json = json_succeeded(&fixture.procly.procly_in(&fixture.other, &["up", "--json", "db"]));
        assert_eq!(
            json["services"][0]["warnings"],
            serde_json::json!([stays]),
            "{left:?}: {json}"
        );
        if left == Left::InGracePeriod {
            let restart = fixture.procly.procly_in(&fixture.other, &["restart", "db"]);
            assert_success(&restart);
            assert_eq!(stdout(&restart), format!("db reused db port {port}\n"));
            assert_eq!(stored_lease(&fixture), (port.into(), port.into()));
        }

        std::fs::write(fixture.main.join("procly.toml"), &restored).expect("restore the config");
        let main = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
        assert_success(&main);
        assert_eq!(stdout(&main), format!("db reused db port {port}\n"), "{left:?}");
        assert_eq!(stderr(&main), "", "{left:?}");
        assert_eq!(stored_lease(&fixture), (port.into(), port.into()), "{left:?}");
    }
}

#[test]
fn docker_an_unreadable_main_configuration_leaves_the_container_on_its_port_for_a_worktree_that_declares_another() {
    let Some(_docker) = require_docker() else {
        return;
    };
    assert_the_container_stays_on_the_port_of_the_main_worktree(Undeclared::Unreadable);
}

#[test]
fn docker_an_absent_main_configuration_leaves_the_container_on_its_port_for_a_worktree_that_declares_another() {
    let Some(_docker) = require_docker() else {
        return;
    };
    assert_the_container_stays_on_the_port_of_the_main_worktree(Undeclared::Absent);
}

#[test]
fn docker_a_main_configuration_without_the_service_leaves_the_container_on_its_port_for_a_worktree_that_declares_another()
 {
    let Some(_docker) = require_docker() else {
        return;
    };
    assert_the_container_stays_on_the_port_of_the_main_worktree(Undeclared::Missing);
}

/// What makes `db` a Logical Service.
const LOGICAL: &str = "driver = \"postgres\"\nresources = { dev = { name = \"app\" } }\n";

#[test]
fn env_keeps_the_lease_of_a_container_the_main_worktree_no_longer_declares_and_says_why() {
    for (undeclared, isolation) in Undeclared::ALL
        .into_iter()
        .flat_map(|undeclared| [(undeclared, ""), (undeclared, LOGICAL)])
    {
        let case = format!("{undeclared:?} {isolation}");
        let fixture = fixture(isolation);
        let port = fixture.port;
        assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
        let agreeing = std::fs::read_to_string(fixture.main.join("procly.toml")).expect("read the config");
        undeclared.apply(&fixture);
        // A Worktree that declares the port of the Lease has nothing to be told.
        let agreed = fixture.procly.procly_in(&fixture.other, &["env", "db"]);
        assert_eq!((db_port(&agreed), stderr(&agreed).as_str()), (port, ""), "{case}");
        let here = free_port();
        std::fs::write(fixture.other.join("procly.toml"), config(here, isolation)).expect("write the config");

        let env = fixture.procly.procly_in(&fixture.other, &["env", "db"]);
        let json = json_succeeded(&fixture.procly.procly_in(&fixture.other, &["env", "--json", "db"]));

        let stays = undeclared.warning(&fixture, port, here);
        assert_eq!(db_port(&env), port, "{case}");
        assert_eq!(stderr(&env), format!("procly: warning: {stays}\n"), "{case}");
        assert_eq!(json["warnings"], serde_json::json!([stays]), "{case}: {json}");
        assert_eq!(stored_lease(&fixture), (port.into(), port.into()), "{case}");
        // The Main worktree that declares it again finds it where it was, and says nothing.
        std::fs::write(fixture.main.join("procly.toml"), agreeing).expect("restore the config");
        let main = fixture.procly.procly_in(&fixture.main, &["env", "--json", "db"]);
        let main = json_succeeded(&main);
        assert_eq!(main["variables"]["PORT_DB"], port.to_string(), "{case}: {main}");
        assert!(main.get("warnings").is_none(), "{case}: {main}");
    }
}

#[test]
fn the_first_lease_of_a_container_the_main_worktree_does_not_declare_is_the_one_its_worktree_declares() {
    for undeclared in Undeclared::ALL {
        let fixture = fixture("");
        undeclared.apply(&fixture);
        let here = free_port();
        declare(&fixture.other, here);

        let env = fixture.procly.procly_in(&fixture.other, &["env", "db"]);

        assert_eq!(db_port(&env), here, "{undeclared:?}");
        assert_eq!(stderr(&env), "", "{undeclared:?}");
        assert_eq!(stored_lease(&fixture), (here.into(), here.into()), "{undeclared:?}");
    }
}

#[test]
fn a_worktree_takes_no_port_from_a_lease_the_main_worktree_cannot_be_asked_about() {
    for undeclared in [Undeclared::Unreadable, Undeclared::Absent] {
        let fixture = fixture("");
        fixture.procly.narrow_range();
        let held = free_port();
        let web = format!("[services.web]\nrun = \"sleep 60\"\nports = {{ http = {held} }}\n");
        std::fs::write(fixture.main.join("procly.toml"), web).expect("write the config");
        assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "web"]));
        undeclared.apply(&fixture);
        // `db` has no Lease yet and declares the port of `web`, which this Worktree knows nothing of.
        declare(&fixture.other, held);

        let env = fixture.procly.procly_in(&fixture.other, &["env", "db"]);

        assert_ne!(db_port(&env), held, "{undeclared:?}");
        let leases = std::fs::read_to_string(fixture.procly.state_dir().join("leases.json")).expect("read the leases");
        assert!(leases.contains("\"web\""), "{undeclared:?}: {leases}");
    }
}

#[test]
fn a_service_the_main_worktree_renamed_takes_its_port_over_from_a_worktree_that_merged_the_change() {
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let renamed = config(port, "").replace("services.db", "services.store");
    for worktree in [&fixture.main, &fixture.other] {
        std::fs::write(worktree.join("procly.toml"), &renamed).expect("write the config");
    }

    let env = fixture.procly.procly_in(&fixture.other, &["env", "store"]);

    assert_eq!(db_port(&env), port);
}

#[test]
fn docker_env_and_up_agree_on_the_port_of_a_container_stopped_outside_procly_that_is_still_counted() {
    let Some(_docker) = require_docker() else {
        return;
    };
    // Its declared port changed, while it is needed and during its Grace period.
    for let_go in [false, true] {
        let (fixture, moved) = declared_port_changed(let_go);
        assert_success(&fixture.project.docker(&["stop", "db"]));

        let env = fixture.procly.procly_in(&fixture.main, &["env", "db"]);
        let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

        assert_eq!(db_port(&env), moved, "let go: {let_go}");
        assert_success(&up);
        assert_eq!(stdout(&up), format!("db started db port {moved}\n"), "let go: {let_go}");
        assert_eq!(stderr(&up), "", "let go: {let_go}");
    }
    // It runs on a fallback port, and its declared port is free again.
    for let_go in [false, true] {
        let fixture = fixture("grace_period = \"1m\"\n");
        fixture.procly.narrow_range();
        let held = TcpListener::bind(("127.0.0.1", fixture.port)).expect("hold the declared port");
        assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
        if let_go {
            assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
        }
        drop(held);
        let running = db_port(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
        assert_ne!(running, fixture.port, "let go: {let_go}");
        assert_success(&fixture.project.docker(&["stop", "db"]));

        let env = fixture.procly.procly_in(&fixture.main, &["env", "db"]);
        let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

        assert_eq!(db_port(&env), fixture.port, "let go: {let_go}");
        assert_success(&up);
        assert_eq!(
            stdout(&up),
            format!("db started db port {}\n", fixture.port),
            "let go: {let_go}"
        );
    }
}

#[test]
fn docker_env_and_up_keep_the_port_of_a_container_stopped_outside_procly_another_worktree_needs() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("grace_period = \"1m\"\n");
    fixture.procly.narrow_range();
    let held = TcpListener::bind(("127.0.0.1", fixture.port)).expect("hold the declared port");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    drop(held);
    assert_success(&fixture.project.docker(&["stop", "db"]));

    let env = fixture.procly.procly_in(&fixture.other, &["env", "db"]);
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    let fallback = db_port(&env);
    assert_ne!(fallback, fixture.port);
    assert_success(&up);
    assert_eq!(stdout(&up), format!("db started db port {fallback}\n"));
}

#[test]
fn docker_a_compose_file_2_declared_port_changes_behind_is_still_told_about_the_change() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let (fixture, moved) = declared_port_changed(true);
    let port = fixture.port;
    publish(&fixture, port);
    assert_eq!(
        fixture.procly.procly_in(&fixture.main, &["up", "db"]).status.code(),
        Some(125)
    );
    let later = free_port();
    declare(&fixture.main, later);
    let file = format!("{}/procly.toml", canonical(&fixture.main));

    // Behind by 2 changes, then by 1, from the Worktree whose own `procly.toml` is not the one to edit.
    for published in [port, moved] {
        if published == moved {
            common::replace_in(
                &fixture.main.join("compose.yaml"),
                &format!("\"{port}:80\""),
                &format!("\"{moved}:80\""),
            );
        }
        let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

        assert_eq!(up.status.code(), Some(125), "{}", stderr(&up));
        assert_eq!(
            stderr(&up),
            format!(
                "procly: the declared port of Port name db of service db changed from {published} to {later}, but the \
                 compose service db still publishes port {published}: publish port {later} there, or declare port \
                 {published} again in {file}\n"
            )
        );
    }
}

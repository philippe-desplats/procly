//! Compose services in Isolated mode: one container per Worktree, under a compose project name of its own. The tests
//! marked Docker drive a real engine and skip themselves when `docker compose` v2 is unavailable, they start containers
//! of projects named after the test and remove them at the end.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use common::{
    Procly, assert_success, free_port, git, git_repository, git_worktree_add, json_document, json_succeeded, listens,
    require_docker, stderr, stdout, wait_until_host_port_answers, wait_until_host_port_closes,
};

/// A compose file running a TCP listener in `alpine` whose port comes from `DB_PORT`, with its data in a named volume.
fn compose_file(project: &str, extra: &str) -> String {
    format!(
        "name: {project}\nservices:\n  db:\n    image: alpine\n    init: true\n    command: [\"nc\", \"-lk\", \"-p\", \"80\", \"-e\", \"/bin/cat\"]\n    \
         ports:\n      - \"${{DB_PORT:-1}}:80\"\n    volumes:\n      - data:/data\n{extra}volumes:\n  data:\n"
    )
}

/// The `procly.toml` of a Repository whose service `db` is the compose service `db`, one container per Worktree.
fn config(port: u16) -> String {
    format!(
        "[services.db]\ncompose = \"db\"\nisolation = \"isolated\"\nports = {{ db = {port} }}\n\
         env = {{ DB_PORT = \"{{services.db.ports.db}}\" }}\n"
    )
}

/// Removes the containers, network and volumes of one compose project when the test ends, passed or failed.
struct Project {
    name: String,
    dir: PathBuf,
}

impl Project {
    fn try_docker(&self, args: &[&str]) -> std::io::Result<std::process::Output> {
        // A project is found by its name alone once its Worktree is removed.
        let dir = if self.dir.exists() {
            self.dir.clone()
        } else {
            std::env::temp_dir()
        };
        Command::new("docker")
            .args(["compose", "-p", &self.name])
            .args(args)
            .current_dir(dir)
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

    /// The names of the networks compose created for the project, none once it is gone.
    fn networks(&self) -> Vec<String> {
        let output = Command::new("docker")
            .args(["network", "ls", "--format", "{{.Name}}", "--filter"])
            .arg(format!("label=com.docker.compose.project={}", self.name))
            .output()
            .expect("docker runs");
        stdout(&output).lines().map(str::to_owned).collect()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        // A test that needs no Docker never started anything, and may run where Docker is absent.
        let _ = self.try_docker(&["down", "--volumes", "--remove-orphans"]);
    }
}

/// A Repository with a compose file and a `procly.toml`, and a second Worktree, each with a project of its own.
struct Fixture {
    // First, so that the containers are removed while the working directories still exist.
    main_project: Project,
    other_project: Project,
    procly: Procly,
    main: PathBuf,
    other: PathBuf,
    port: u16,
}

/// The fixture, with `extra` added to the compose service `db`.
fn fixture(extra: &str) -> Fixture {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let procly = Procly::with_clock();
    // The Worktree other than the Main worktree draws from the Range, which parallel tests must not share.
    procly.narrow_range();
    let name = format!(
        "pcl-iso-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    std::fs::write(main.join("compose.yaml"), compose_file(&name, extra)).expect("write the compose file");
    std::fs::write(main.join("procly.toml"), config(port)).expect("write the config");
    git(&main, &["add", "."]);
    git(&main, &["commit", "--quiet", "--message", "compose"]);
    let other = git_worktree_add(&main, "app-feature");
    Fixture {
        procly,
        // The Main worktree keeps the project name of the compose file, another one appends its Worktree slug.
        main_project: Project {
            name: name.clone(),
            dir: main.clone(),
        },
        other_project: Project {
            name: format!("{name}-app_feature"),
            dir: other.clone(),
        },
        main,
        other,
        port,
    }
}

/// The port `up` printed in `db started db port 24001`.
fn printed_port(output: &std::process::Output) -> u16 {
    stdout(output)
        .trim()
        .rsplit(' ')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("no port in {:?}", stdout(output)))
}

#[test]
fn each_worktree_gets_leases_of_its_own_and_the_main_worktree_keeps_the_declared_port() {
    let fixture = fixture("");

    let main = stdout(&fixture.procly.procly_in(&fixture.main, &["env", "db"]));
    let other = stdout(&fixture.procly.procly_in(&fixture.other, &["env", "db"]));

    let port = fixture.port;
    assert!(main.contains(&format!("export PORT_DB='{port}'\n")), "{main}");
    assert!(!other.contains(&format!("PORT_DB='{port}'")), "{other}");
    assert!(other.contains("export PORT_DB='"), "{other}");
}

#[test]
fn a_retention_on_a_shared_or_logical_service_fails_up_with_125_before_anything_starts() {
    let fixture = fixture("");
    for (declared, isolation) in [
        ("", "shared"),
        ("driver = \"postgres\"\nresources = { dev = {} }\n", "logical"),
    ] {
        std::fs::write(
            fixture.main.join("procly.toml"),
            format!("[services.db]\ncompose = \"db\"\nretention = \"delete\"\n{declared}"),
        )
        .expect("write the config");

        let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

        assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
        assert!(
            stderr(&output).contains(&format!(
                "service db sets `retention`, which only an Isolated Compose service has, and its isolation is \
                 \"{isolation}\""
            )),
            "{}",
            stderr(&output)
        );
    }
}

#[test]
fn docker_2_worktrees_run_2_containers_side_by_side_each_on_its_own_lease() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");

    let main = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    let other = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_success(&main);
    assert_success(&other);
    let port = fixture.port;
    assert_eq!(stdout(&main), format!("db started db port {port}\n"));
    let other_port = printed_port(&other);
    assert_ne!(other_port, port);
    assert_eq!(stdout(&other), format!("db started db port {other_port}\n"));
    // 2 containers, each in a project of its own and with a volume of its own.
    let (main_container, other_container) = (fixture.main_project.container(), fixture.other_project.container());
    assert!(!main_container.is_empty() && !other_container.is_empty());
    assert_ne!(main_container, other_container);
    assert!(fixture.main_project.is_running() && fixture.other_project.is_running());
    assert!(listens(port) && listens(other_port));
    assert!(fixture.main_project.volume_exists() && fixture.other_project.volume_exists());
}

#[test]
fn docker_up_again_in_the_same_worktree_reuses_its_own_container() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let first = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&first);
    let container = fixture.other_project.container();

    let again = fixture.procly.procly_in(&fixture.other, &["up", "--json", "db"]);

    let document = json_succeeded(&again);
    let port = printed_port(&first);
    assert_eq!(document["services"][0]["outcome"], "reused", "{document}");
    assert_eq!(document["services"][0]["ports"], serde_json::json!({ "db": port }));
    assert_eq!(fixture.other_project.container(), container);
    // Reusing the container of one Worktree never starts the one of another.
    assert_eq!(fixture.main_project.container(), "");
}

#[test]
fn docker_a_compose_file_that_fixes_the_container_name_is_refused_with_the_offending_line() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("    container_name: pcl-iso-fixed-db\n");

    let output = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
    let message = stderr(&output);
    let compose = fixture.other.join("compose.yaml");
    assert!(
        message.contains(&format!("{}:11: container_name: pcl-iso-fixed-db", compose.display())),
        "{message}"
    );
    assert!(message.contains("isolation = \"isolated\""), "{message}");
    assert!(fixture.other_project.container().is_empty(), "a container was created");
}

#[test]
fn docker_a_compose_file_that_fixes_a_network_name_is_refused_with_the_offending_line() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("    networks:\n      - back\nnetworks:\n  back:\n    name: pcl-iso-fixed-net\n");

    let output = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(output.status.code(), Some(125), "{}", stderr(&output));
    let message = stderr(&output);
    let compose = fixture.main.join("compose.yaml");
    assert!(
        message.contains(&format!("{}:15: name: pcl-iso-fixed-net", compose.display())),
        "{message}"
    );
    assert!(fixture.main_project.container().is_empty(), "a container was created");
}

#[test]
fn docker_down_stops_the_container_of_the_worktree_at_once_and_keeps_it_with_its_volume() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let other_port = printed_port(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let container = fixture.other_project.container();

    let output = fixture.procly.procly_in(&fixture.other, &["down", "db"]);

    assert_success(&output);
    assert_eq!(stdout(&output), "db stopped\n");
    // Without a Grace period, nobody else needs it.
    assert!(!fixture.other_project.is_running());
    wait_until_host_port_closes(other_port);
    assert_eq!(fixture.other_project.container(), container);
    assert!(fixture.other_project.volume_exists());
    // The container of the other Worktree is its own business.
    assert!(fixture.main_project.is_running());
    let again = fixture.procly.procly_in(&fixture.other, &["down", "db"]);
    assert_eq!(stdout(&again), "db not running\n");
}

#[test]
fn docker_a_worktree_release_stops_the_container_of_the_worktree_at_once_and_releases_its_lease() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let other_port = printed_port(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let container = fixture.other_project.container();

    let output = fixture.procly.procly_in(&fixture.other, &["worktree", "release"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("db stopped\nlease db.db port {other_port} released\n")
    );
    assert!(!fixture.other_project.is_running());
    wait_until_host_port_closes(other_port);
    assert_eq!(fixture.other_project.container(), container);
    assert!(fixture.other_project.volume_exists());
    // The container of the other Worktree is its own business.
    assert!(fixture.main_project.is_running());
    let again = fixture.procly.procly_in(&fixture.other, &["worktree", "release"]);
    assert_eq!(stdout(&again), "nothing to release\n");
}

#[test]
fn docker_a_dry_run_of_a_worktree_release_names_the_isolated_container_it_would_stop_and_stops_nothing() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let other_port = printed_port(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));

    let output = fixture
        .procly
        .procly_in(&fixture.other, &["worktree", "release", "--dry-run"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("db would stop\nlease db.db port {other_port} would release\n")
    );
    assert!(fixture.other_project.is_running(), "a dry run stopped the container");
    assert!(listens(other_port));
    let real = fixture.procly.procly_in(&fixture.other, &["worktree", "release"]);
    assert_eq!(
        stdout(&real),
        format!("db stopped\nlease db.db port {other_port} released\n")
    );
}

#[test]
fn docker_status_shows_the_containers_of_the_worktree_and_its_json_lists_them() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let other_port = printed_port(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let project = &fixture.other_project.name;

    let text = stdout(&fixture.procly.procly_in(&fixture.other, &["status"]));
    let document = json_succeeded(&fixture.procly.procly_in(&fixture.other, &["status", "--json"]));

    assert!(
        text.contains(&format!(
            "    container of service db (compose project {project}, service db) port {other_port}, Isolated\n"
        )),
        "{text}"
    );
    // Only the container of the current Worktree, and never as a Foreign process.
    let main_project = &fixture.main_project.name;
    assert!(!text.contains(&format!("compose project {main_project}, ")), "{text}");
    assert!(!text.contains("foreign"), "{text}");
    let worktree = &document["repositories"][0]["worktrees"][0];
    assert_eq!(
        worktree["containers"],
        serde_json::json!([{ "service": "db", "project": project, "compose": "db", "port": other_port }]),
        "{document}"
    );
}

#[test]
fn docker_eject_stops_the_containers_of_every_worktree_and_keeps_them_with_their_volumes() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let containers = (fixture.main_project.container(), fixture.other_project.container());

    let output = fixture.procly.procly_in(&fixture.main, &["eject", "--repository"]);

    assert_success(&output);
    let text = stdout(&output);
    for worktree in [&fixture.main, &fixture.other] {
        assert!(
            text.contains(&format!(
                "stopped db of {} (Isolated Compose service, its container and volumes are kept)",
                worktree.display()
            )),
            "{text}"
        );
    }
    // Only the container of the other Worktree is announced, and before anything stops.
    let will = text.find(&format!(
        "will stop db of {} (Isolated Compose service, its container and volumes are kept)",
        fixture.other.display()
    ));
    assert!(
        will.is_some_and(|will| will < text.find("stopped db").expect("stopped")),
        "{text}"
    );
    assert!(
        !text.contains(&format!("will stop db of {} ", fixture.main.display())),
        "{text}"
    );
    assert!(!fixture.main_project.is_running() && !fixture.other_project.is_running());
    assert_eq!(
        (fixture.main_project.container(), fixture.other_project.container()),
        containers
    );
    assert!(fixture.main_project.volume_exists() && fixture.other_project.volume_exists());
}

#[test]
fn docker_eject_stops_the_isolated_container_of_the_current_worktree_only() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let other_container = fixture.other_project.container();

    let output = fixture.procly.procly_in(&fixture.main, &["eject"]);

    assert_success(&output);
    let text = stdout(&output);
    assert!(
        text.contains(&format!(
            "stopped db of {} (Isolated Compose service, its container and volumes are kept)",
            fixture.main.display()
        )),
        "{text}"
    );
    assert!(
        !text.contains(&format!("stopped db of {}", fixture.other.display())),
        "{text}"
    );
    assert!(!fixture.main_project.is_running());
    assert!(
        fixture.other_project.is_running(),
        "the container of the other Worktree was stopped"
    );
    assert_eq!(fixture.other_project.container(), other_container);
    assert!(fixture.main_project.volume_exists() && fixture.other_project.volume_exists());
}

#[test]
fn docker_logs_reads_the_container_of_the_worktree() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let talking = |marker: &str| {
        compose_file(&fixture.main_project.name, "").replace(
            "command: [\"nc\", \"-lk\", \"-p\", \"80\", \"-e\", \"/bin/cat\"]",
            &format!("command: [\"sh\", \"-c\", \"echo {marker}; exec nc -lk -p 80 -e /bin/cat\"]"),
        )
    };
    write(&fixture.main, &talking("procly-main-marker"));
    write(&fixture.other, &talking("procly-other-marker"));
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));

    // `up` answers once the container listens, which may be before Docker has delivered its first output.
    let mut output = fixture.procly.procly_in(&fixture.other, &["logs", "db"]);
    common::eventually_within(
        common::DOCKER_DEADLINE,
        "the container to print its marker",
        || {
            output = fixture.procly.procly_in(&fixture.other, &["logs", "db"]);
            stdout(&output).contains("procly-other-marker")
        },
        String::new,
    );

    assert_success(&output);
    let logs = stdout(&output);
    assert!(logs.contains("procly-other-marker"), "{logs}");
    assert!(!logs.contains("procly-main-marker"), "{logs}");
}

#[test]
fn docker_the_container_of_a_worktree_removed_without_down_stops_on_the_next_down() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    let container = fixture.other_project.container();
    git(
        &fixture.main,
        &["worktree", "remove", "--force", &fixture.other.to_string_lossy()],
    );

    let output = fixture.procly.procly_in(&fixture.main, &["down", "db"]);

    assert_success(&output);
    // The Main worktree tells of its own container only.
    assert_eq!(stdout(&output), "db stopped\n");
    assert!(!fixture.other_project.is_running());
    assert_eq!(fixture.other_project.container(), container);
    assert!(fixture.other_project.volume_exists());
}

#[test]
fn docker_after_a_daemon_crash_the_container_of_a_worktree_is_still_its_own() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let first = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&first);
    let container = fixture.other_project.container();

    fixture.procly.kill_daemon();

    let again = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&again);
    let port = printed_port(&first);
    assert_eq!(stdout(&again), format!("db reused db port {port}\n"));
    assert_eq!(fixture.other_project.container(), container);
    let status = stdout(&fixture.procly.procly_in(&fixture.other, &["status"]));
    assert!(status.contains("container of service db (compose project "), "{status}");
    // The Main worktree never had a container, and the one of the other Worktree is not its own.
    let down = fixture.procly.procly_in(&fixture.main, &["down", "db"]);
    assert_eq!(stdout(&down), "db not running\n");
    assert!(fixture.other_project.is_running());
    assert_success(&fixture.procly.procly_in(&fixture.other, &["down", "db"]));
    assert!(!fixture.other_project.is_running());
}

/// Replaces the compose file of the Worktree `worktree`, which reads its own.
fn write(worktree: &Path, compose: &str) {
    std::fs::write(worktree.join("compose.yaml"), compose).expect("write the compose file");
}

/// Brings up `db` in the Main worktree and in the other one, stops the one of the other Worktree, and removes that
/// Worktree as a worktree tool does, so that its container and its volume are left behind.
fn leave_behind_the_other_container(fixture: &Fixture) {
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["down", "db"]));
    git(
        &fixture.main,
        &["worktree", "remove", "--force", &fixture.other.to_string_lossy()],
    );
}

/// The lines of `gc` about Isolated containers and volumes, the Leases aside.
fn isolated_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|line| line.contains("isolated container ") || line.contains("isolated volume "))
        .map(str::to_owned)
        .collect()
}

#[test]
fn docker_gc_lists_the_container_and_volume_of_a_removed_worktree_and_gc_apply_removes_them() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_the_other_container(&fixture);
    let project = &fixture.other_project.name;
    let worktree = fixture.other.display();

    let listed = fixture.procly.procly(&["gc"]);

    assert_success(&listed);
    assert_eq!(
        isolated_lines(&stdout(&listed)),
        [
            format!("isolated container db (compose project {project}, service db) of {worktree}"),
            format!("isolated volume {project}_data (compose project {project}) of {worktree}"),
        ],
        "{}",
        stdout(&listed)
    );
    assert!(
        !fixture.other_project.container().is_empty(),
        "gc without --apply removed the container"
    );
    assert!(fixture.other_project.volume_exists());
    let document = json_succeeded(&fixture.procly.procly(&["gc", "--json"]));
    let orphans = document["orphans"].as_array().expect("a list of Orphans");
    assert!(
        orphans.contains(&serde_json::json!({
            "kind": "isolated_container", "service": "db", "project": project, "compose": "db",
            "repository": orphans[0]["repository"], "worktree": fixture.other, "deleted": false, "error": null,
        })),
        "{document}"
    );
    assert!(
        orphans.contains(&serde_json::json!({
            "kind": "isolated_volume", "project": project, "volume": format!("{project}_data"),
            "repository": orphans[0]["repository"], "worktree": fixture.other, "deleted": false, "error": null,
        })),
        "{document}"
    );

    // A container of another directory under the same compose project and service is not the one Procly started.
    let impostor = Holder(format!("{project}-impostor"));
    let created = Command::new("docker")
        .args(["create", "--name", &impostor.0])
        .args(["--label", &format!("com.docker.compose.project={project}")])
        .args(["--label", "com.docker.compose.service=db"])
        .args(["--label", "com.docker.compose.project.working_dir=/elsewhere"])
        .args(["alpine", "true"])
        .output()
        .expect("docker runs");
    assert_success(&created);

    let applied = fixture.procly.procly(&["gc", "--apply"]);

    assert_success(&applied);
    assert_eq!(
        isolated_lines(&stdout(&applied)),
        [
            format!("deleted isolated container db (compose project {project}, service db) of {worktree}"),
            format!("deleted isolated volume {project}_data (compose project {project}) of {worktree}"),
        ],
        "{}",
        stdout(&applied)
    );
    assert!(fixture.other_project.container().is_empty(), "the container is left");
    assert!(
        !impostor_id(&impostor).is_empty(),
        "the container of another directory was removed"
    );
    assert!(!fixture.other_project.volume_exists(), "the volume is left");
    // The impostor is still a container of the project, whose network goes with the last one.
    assert_eq!(
        fixture.other_project.networks(),
        [format!("{project}_default")],
        "the network was removed while a container of the project is left"
    );
    // The container of the Main worktree is not an Orphan.
    assert!(fixture.main_project.is_running() && fixture.main_project.volume_exists());
    assert_eq!(stdout(&fixture.procly.procly(&["gc"])), "no Orphans\n");
}

#[test]
fn docker_doctor_takes_the_container_of_a_worktree_that_left_its_pinned_branch_for_no_foreign_one() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let pinned = format!("{}[pinned.app-feature]\n", config(fixture.port));
    std::fs::write(fixture.other.join("procly.toml"), pinned).expect("write the config");
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&up);
    assert!(listens(printed_port(&up)));
    git(&fixture.other, &["switch", "--quiet", "--create", "elsewhere"]);

    let doctor = fixture.procly.procly_in(&fixture.other, &["doctor", "--json"]);

    let leased_ports = leased_ports_check(&doctor);
    assert_eq!(leased_ports["status"], "passed", "{leased_ports}");
}

#[test]
fn docker_doctor_fails_when_the_container_of_another_service_holds_the_lease_of_a_pinned_branch() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let web = format!(
        "{}[services.web]\nrun = 'exec true'\nports = {{ http = {} }}\n[pinned.app-feature]\n",
        config(fixture.port),
        free_port()
    );
    std::fs::write(fixture.other.join("procly.toml"), web).expect("write the config");
    let env = stdout(&fixture.procly.procly_in(&fixture.other, &["env", "web"]));
    let leased: u16 = env
        .lines()
        .find_map(|line| {
            line.strip_prefix("export PORT_HTTP='")?
                .strip_suffix('\'')?
                .parse()
                .ok()
        })
        .unwrap_or_else(|| panic!("no PORT_HTTP in {env}"));
    // The compose service `db` publishes the port Leased to `web` too.
    let published = format!("      - \"{leased}:81\"\n    volumes:\n      - data:/data\n");
    let compose =
        compose_file(&fixture.other_project.name, "").replacen("    volumes:\n      - data:/data\n", &published, 1);
    std::fs::write(fixture.other.join("compose.yaml"), compose).expect("write the compose file");
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    wait_until_host_port_answers(leased);

    let doctor = fixture.procly.procly_in(&fixture.other, &["doctor", "--json"]);

    let leased_ports = leased_ports_check(&doctor);
    assert_eq!(leased_ports["status"], "failed", "{leased_ports}");
    let message = leased_ports["message"].as_str().expect("a message is a string");
    assert!(
        message.starts_with(&format!(
            "lease web.http port {leased} of the Pinned branch app-feature is held by container "
        )),
        "{message}"
    );
}

/// A Shared container that publishes a hard-coded port, the Lease of `web.http` in the other Worktree, brought up from
/// the Main worktree, the other one, or both: `doctor` and `up` name it with the Worktrees that need it and give the
/// command that frees the port at once.
fn assert_shared_container_on_a_lease_is_freed(from_main: bool, from_other: bool) {
    let fixture = fixture("");
    // `web` fails on its own, so that `up` tells what holds its Lease whichever address the engine publishes it on.
    let shared = format!(
        "{}[services.web]\nrun = 'exit 1'\nports = {{ http = {} }}\n",
        config(fixture.port).replacen("isolation = \"isolated\"\n", "", 1),
        free_port()
    );
    std::fs::write(fixture.main.join("procly.toml"), &shared).expect("write the config");
    std::fs::write(fixture.other.join("procly.toml"), &shared).expect("write the config");
    let env = stdout(&fixture.procly.procly_in(&fixture.other, &["env", "web"]));
    let leased = exported(&env, "PORT");
    let published = format!("      - \"{leased}:81\"\n    volumes:\n      - data:/data\n");
    let compose =
        compose_file(&fixture.main_project.name, "").replacen("    volumes:\n      - data:/data\n", &published, 1);
    std::fs::write(fixture.main.join("compose.yaml"), compose).expect("write the compose file");
    let main = fixture.main.canonicalize().expect("canonicalize");
    let other = fixture.other.canonicalize().expect("canonicalize");
    let mut needing = Vec::new();
    for (wanted, worktree) in [(from_main, &main), (from_other, &other)] {
        if wanted {
            assert_success(&fixture.procly.procly_in(worktree, &["up", "db"]));
            needing.push(worktree.display().to_string());
        }
    }
    common::wait_until_host_port_answers(leased);
    let container = format!("{}-db-1", fixture.main_project.name);
    let stop = format!("docker stop {container}");
    let named = format!(
        "is held by container {container}, which service db shared by the Worktrees of {} runs, needed by {}",
        main.display(),
        needing.join(" and ")
    );

    let doctor = fixture.procly.procly_in(&fixture.other, &["doctor", "--json"]);

    let leased_ports = leased_ports_check(&doctor);
    let message = leased_ports["message"].as_str().expect("a message is a string");
    assert!(message.ends_with(&named), "{message}");
    assert_eq!(leased_ports["fix"], stop.as_str(), "{leased_ports}");
    let document = json_document(&doctor);
    let prompt = document["prompt"].as_str().expect("the document carries the prompt");
    assert!(prompt.contains(&format!("- {stop}\n")), "{prompt}");
    assert!(!prompt.contains("procly down"), "{prompt}");
    let up = fixture.procly.procly_in(&fixture.other, &["up", "web"]);
    assert_eq!(up.status.code(), Some(3), "stderr: {}", stderr(&up));
    assert!(
        stderr(&up).ends_with(&format!("{named}, stop it with `{stop}`\n")),
        "{}",
        stderr(&up)
    );

    if from_main && from_other {
        // A Worktree removed without `procly down` needs nothing any more.
        git(&main, &["worktree", "remove", "--force", &other.to_string_lossy()]);
        let doctor = fixture.procly.procly_in(&fixture.main, &["doctor", "--json"]);
        let leased_ports = leased_ports_check(&doctor);
        let message = leased_ports["message"].as_str().expect("a message is a string");
        let needed_by_main = format!("runs, needed by {}", main.display());
        assert!(message.ends_with(&needed_by_main), "{message}");
    }

    let stopped = Command::new("docker")
        .args(["stop", &container])
        .output()
        .expect("docker runs");

    assert!(stopped.status.success(), "{}", stderr(&stopped));
    wait_until_host_port_closes(leased);
    let doctor = fixture.procly.procly_in(&fixture.main, &["doctor", "--json"]);
    assert_eq!(leased_ports_check(&doctor)["status"], "passed");
}

#[test]
fn docker_the_fix_frees_the_lease_a_shared_container_holds_for_the_main_worktree() {
    let Some(_docker) = require_docker() else {
        return;
    };
    assert_shared_container_on_a_lease_is_freed(true, false);
}

#[test]
fn docker_the_fix_frees_the_lease_a_shared_container_holds_for_another_worktree() {
    let Some(_docker) = require_docker() else {
        return;
    };
    assert_shared_container_on_a_lease_is_freed(false, true);
}

#[test]
fn docker_the_fix_frees_the_lease_a_shared_container_holds_for_2_worktrees() {
    let Some(_docker) = require_docker() else {
        return;
    };
    assert_shared_container_on_a_lease_is_freed(true, true);
}

#[test]
fn docker_doctor_fails_when_the_container_of_another_worktree_holds_the_lease_of_a_pinned_branch() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let pinned = format!("{}[pinned.app-feature]\n", config(fixture.port));
    std::fs::write(fixture.other.join("procly.toml"), pinned).expect("write the config");
    let env = stdout(&fixture.procly.procly_in(&fixture.other, &["env", "db"]));
    let leased = exported(&env, "DB_PORT");
    // A third Worktree, never on the branch, whose compose file publishes that port on top of its own Lease.
    let third = git_worktree_add(&fixture.main, "app-third");
    let third_project = Project {
        name: format!("{}-app_third", fixture.main_project.name),
        dir: third.clone(),
    };
    let published = format!("      - \"{leased}:81\"\n    volumes:\n      - data:/data\n");
    let compose =
        compose_file(&fixture.main_project.name, "").replacen("    volumes:\n      - data:/data\n", &published, 1);
    std::fs::write(third.join("compose.yaml"), compose).expect("write the compose file");
    assert_success(&fixture.procly.procly_in(&third, &["up", "db"]));
    assert!(third_project.is_running());
    common::wait_until_host_port_answers(leased);

    let doctor = fixture.procly.procly_in(&fixture.other, &["doctor", "--json"]);

    let leased_ports = leased_ports_check(&doctor);
    assert_eq!(leased_ports["status"], "failed", "{leased_ports}");
    let message = leased_ports["message"].as_str().expect("a message is a string");
    assert!(
        message.starts_with(&format!(
            "lease db.db port {leased} of the Pinned branch app-feature is held by container "
        )),
        "{message}"
    );
    assert!(
        message.ends_with(&format!(
            ", which service db of {} runs",
            third.canonicalize().expect("canonicalize").display()
        )),
        "{message}"
    );
    let down = format!(
        "cd {} && procly down db",
        third.canonicalize().expect("canonicalize").display()
    );
    assert!(
        leased_ports["fix"].as_str().expect("a fix is a string").contains(&down),
        "{leased_ports}"
    );
}

#[test]
fn docker_up_of_a_container_left_running_on_a_switched_worktree_reports_the_port_it_publishes() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let pinned = format!("{}[pinned.develop]\n", config(fixture.port));
    std::fs::write(fixture.other.join("procly.toml"), pinned).expect("write the config");
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&up);
    let started_on = printed_port(&up);
    git(&fixture.other, &["switch", "--quiet", "--create", "develop"]);
    let env = stdout(&fixture.procly.procly_in(&fixture.other, &["env", "db"]));
    assert_ne!(
        exported(&env, "DB_PORT"),
        started_on,
        "the Worktree now reads the Lease of the branch"
    );

    let again = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_success(&again);
    assert_eq!(stdout(&again), format!("db reused db port {started_on}\n"));
}

/// The port `env` exports under `variable`.
fn exported(env: &str, variable: &str) -> u16 {
    env.lines()
        .find_map(|line| {
            line.strip_prefix(&format!("export {variable}='"))?
                .strip_suffix('\'')?
                .parse()
                .ok()
        })
        .unwrap_or_else(|| panic!("no {variable} in {env}"))
}

/// The `leased_ports` check of the document `doctor --json` printed.
fn leased_ports_check(doctor: &std::process::Output) -> serde_json::Value {
    let document = json_document(doctor);
    document["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["name"] == "leased_ports"))
        .unwrap_or_else(|| panic!("no leased_ports check in {document}"))
        .clone()
}

#[test]
fn docker_gc_never_removes_the_container_of_a_worktree_git_still_lists_or_of_a_pinned_branch() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    // The Worktree is on the branch `app-feature`, which the Worktree pins.
    let pinned = format!("{}[pinned.app-feature]\n", config(fixture.port));
    std::fs::write(fixture.other.join("procly.toml"), pinned).expect("write the config");
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["down", "db"]));
    // Its directory is gone, but git still lists it, as prunable.
    std::fs::remove_dir_all(&fixture.other).expect("remove the Worktree directory");

    let listed = stdout(&fixture.procly.procly(&["gc"]));

    assert_eq!(isolated_lines(&listed), Vec::<String>::new(), "{listed}");
    git(&fixture.main, &["worktree", "prune"]);

    let applied = fixture.procly.procly(&["gc", "--apply"]);

    assert_success(&applied);
    assert_eq!(
        isolated_lines(&stdout(&applied)),
        Vec::<String>::new(),
        "{}",
        stdout(&applied)
    );
    assert!(
        !fixture.other_project.container().is_empty(),
        "the container of a Pinned branch was removed"
    );
    assert!(fixture.other_project.volume_exists());
}

#[test]
fn docker_a_volume_gc_apply_cannot_remove_is_reported_and_removed_by_the_next_gc_apply() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_the_other_container(&fixture);
    let project = &fixture.other_project.name;
    let volume = format!("{project}_data");
    // A container outside Procly holds the volume, so that the engine refuses to remove it.
    let holder = Holder(format!("{project}-holder"));
    let held = Command::new("docker")
        .args(["run", "--detach", "--name", &holder.0, "--volume"])
        .arg(format!("{volume}:/data"))
        .args(["alpine", "sleep", "300"])
        .output()
        .expect("docker runs");
    assert_success(&held);
    let worktree = fixture.other.display();

    let failed = fixture.procly.procly(&["gc", "--apply"]);

    assert_eq!(failed.status.code(), Some(6), "{}", stderr(&failed));
    assert_eq!(
        isolated_lines(&stdout(&failed)),
        [format!(
            "deleted isolated container db (compose project {project}, service db) of {worktree}"
        )],
        "{}",
        stdout(&failed)
    );
    let message = stderr(&failed);
    assert!(
        message.contains(&format!(
            "procly: cannot delete isolated volume {volume} (compose project {project}) of {worktree}: "
        )),
        "{message}"
    );
    assert!(fixture.other_project.volume_exists());
    // The volume stays an Orphan, though its container is gone.
    let listed = stdout(&fixture.procly.procly(&["gc"]));
    assert_eq!(
        isolated_lines(&listed),
        [format!(
            "isolated volume {volume} (compose project {project}) of {worktree}"
        )],
        "{listed}"
    );
    drop(holder);

    let applied = fixture.procly.procly(&["gc", "--apply"]);

    assert_success(&applied);
    assert_eq!(
        isolated_lines(&stdout(&applied)),
        [format!(
            "deleted isolated volume {volume} (compose project {project}) of {worktree}"
        )],
        "{}",
        stdout(&applied)
    );
    assert!(!fixture.other_project.volume_exists());
}

#[test]
fn docker_gc_never_removes_the_container_compose_reused_for_a_worktree_of_the_same_compose_project() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let other_port = printed_port(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["down", "db"]));
    git(
        &fixture.main,
        &["worktree", "remove", "--force", &fixture.other.to_string_lossy()],
    );
    let container = fixture.other_project.container();
    // A Worktree of the same directory name has the same compose project. With the same configuration, compose
    // starts the stopped container again for it, labelled with the working directory of the removed Worktree.
    let again = fixture.procly.scratch().join("again").join("app-feature");
    git(
        &fixture.main,
        &["worktree", "add", "--quiet", "-b", "again", &again.to_string_lossy()],
    );
    let again = again.canonicalize().expect("canonicalize the worktree");
    write(
        &again,
        &compose_file(&fixture.main_project.name, "").replace("${DB_PORT:-1}", &other_port.to_string()),
    );
    std::fs::write(
        again.join("procly.toml"),
        "[services.db]\ncompose = \"db\"\nisolation = \"isolated\"\n",
    )
    .expect("write the config");
    assert_success(&fixture.procly.procly_in(&again, &["up", "db"]));
    assert_eq!(
        fixture.other_project.container(),
        container,
        "compose created another container"
    );

    let running = fixture.procly.procly(&["gc", "--apply"]);

    assert_success(&running);
    assert_eq!(
        isolated_lines(&stdout(&running)),
        Vec::<String>::new(),
        "{}",
        stdout(&running)
    );
    assert!(
        fixture.other_project.is_running(),
        "gc stopped the container of a Worktree"
    );
    assert_success(&fixture.procly.procly_in(&again, &["down", "db"]));

    let stopped = fixture.procly.procly(&["gc", "--apply"]);

    assert_success(&stopped);
    assert_eq!(
        isolated_lines(&stdout(&stopped)),
        Vec::<String>::new(),
        "{}",
        stdout(&stopped)
    );
    assert_eq!(
        fixture.other_project.container(),
        container,
        "gc removed the container of a Worktree"
    );
    assert!(
        fixture.other_project.volume_exists(),
        "gc removed the volume of a Worktree"
    );
}

/// The id of the container `holder`, empty when it no longer exists.
fn impostor_id(holder: &Holder) -> String {
    let output = Command::new("docker")
        .args(["inspect", "--format", "{{.Id}}", &holder.0])
        .output()
        .expect("docker runs");
    stdout(&output).trim().to_owned()
}

/// A container started outside Procly, removed when the test ends.
struct Holder(String);

impl Drop for Holder {
    fn drop(&mut self) {
        let _ = Command::new("docker").args(["rm", "--force", &self.0]).output();
    }
}

/// Gives the other Worktree of `fixture` the Retention policy `retention`, then leaves its container behind.
fn leave_behind_with_retention(fixture: &Fixture, retention: &str) {
    std::fs::write(
        fixture.other.join("procly.toml"),
        format!("{}retention = \"{retention}\"\n", config(fixture.port)),
    )
    .expect("write the config");
    leave_behind_the_other_container(fixture);
}

#[test]
fn docker_a_retention_delete_removes_the_container_and_volume_of_a_removed_worktree_on_the_next_release() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_with_retention(&fixture, "delete");
    assert!(
        !fixture.other_project.container().is_empty(),
        "the container is deleted before the release"
    );
    let project = &fixture.other_project.name;
    let worktree = fixture.other.display();

    let released = fixture.procly.procly_in(&fixture.main, &["worktree", "release"]);

    assert_success(&released);
    assert!(fixture.other_project.container().is_empty(), "the container is left");
    assert!(!fixture.other_project.volume_exists(), "the volume is left");
    let log = fixture.procly.daemon_log();
    assert!(
        log.contains(&format!(
            "retention policy delete of service db deleted isolated container db (compose project {project}, service \
             db) of {worktree}"
        )),
        "{log}"
    );
    assert!(
        log.contains(&format!(
            "retention policy delete of service db deleted isolated volume {project}_data (compose project {project}) \
             of {worktree}"
        )),
        "{log}"
    );
    // Deleted, they are no longer Orphans, and the container of the Main worktree is its own business.
    assert_eq!(
        isolated_lines(&stdout(&fixture.procly.procly(&["gc"]))),
        Vec::<String>::new()
    );
    assert!(!fixture.main_project.container().is_empty() && fixture.main_project.volume_exists());
}

#[test]
fn docker_a_retention_delete_leaves_no_container_volume_or_network_of_the_project() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_with_retention(&fixture, "delete");
    let project = &fixture.other_project.name;
    assert_eq!(
        fixture.other_project.networks(),
        [format!("{project}_default")],
        "the project has its network before the release"
    );

    assert_success(&fixture.procly.procly_in(&fixture.main, &["worktree", "release"]));

    assert!(fixture.other_project.container().is_empty(), "the container is left");
    assert!(!fixture.other_project.volume_exists(), "the volume is left");
    assert_eq!(
        fixture.other_project.networks(),
        Vec::<String>::new(),
        "the network is left"
    );
    // The Main worktree has a project of its own, and keeps its network.
    assert_eq!(
        fixture.main_project.networks(),
        [format!("{}_default", fixture.main_project.name)]
    );
}

#[test]
fn docker_a_network_still_used_by_another_container_is_kept_and_reported_by_a_retention_delete_and_a_dry_run_agrees() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_with_retention(&fixture, "delete");
    let project = &fixture.other_project.name;
    let network = format!("{project}_default");
    // A container outside Procly is attached to the network, so that the engine refuses to remove it.
    let holder = Holder(format!("{project}-holder"));
    let held = Command::new("docker")
        .args(["run", "--detach", "--name", &holder.0, "--network", &network])
        .args(["alpine", "sleep", "300"])
        .output()
        .expect("docker runs");
    assert_success(&held);

    let planned = json_succeeded(
        &fixture
            .procly
            .procly_in(&fixture.main, &["worktree", "release", "--dry-run", "--json"]),
    );
    let released = fixture
        .procly
        .procly_in(&fixture.main, &["worktree", "release", "--json"]);

    let released = json_succeeded(&released);
    assert_eq!(planned["retention"], released["retention"], "{planned} {released}");
    assert_eq!(planned["warnings"], released["warnings"], "{planned} {released}");
    assert!(fixture.other_project.container().is_empty(), "the container is left");
    assert!(!fixture.other_project.volume_exists(), "the volume is left");
    assert_eq!(
        fixture.other_project.networks(),
        std::slice::from_ref(&network),
        "the network was removed"
    );
    let log = fixture.procly.daemon_log();
    assert!(
        log.contains(&format!(
            "retention policy delete of service db: the network {network} of compose project {project} is kept: "
        )),
        "{log}"
    );
    let logged = log
        .lines()
        .find(|line| line.contains("is kept: "))
        .expect("a log line about the network");
    assert!(logged.contains("has active endpoints"), "{log}");
    assert!(!log.contains("exit status"), "{log}");
}

#[test]
fn docker_a_network_still_used_by_another_container_is_kept_and_reported_as_a_warning_by_gc_apply() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_the_other_container(&fixture);
    let project = &fixture.other_project.name;
    let network = format!("{project}_default");
    let holder = Holder(format!("{project}-holder"));
    let held = Command::new("docker")
        .args(["run", "--detach", "--name", &holder.0, "--network", &network])
        .args(["alpine", "sleep", "300"])
        .output()
        .expect("docker runs");
    assert_success(&held);
    let worktree = fixture.other.display();

    let applied = fixture.procly.procly(&["gc", "--apply"]);

    assert_success(&applied);
    assert_eq!(
        isolated_lines(&stdout(&applied)),
        [
            format!("deleted isolated container db (compose project {project}, service db) of {worktree}"),
            format!("deleted isolated volume {project}_data (compose project {project}) of {worktree}"),
        ],
        "{}",
        stdout(&applied)
    );
    assert!(
        stderr(&applied).contains(&format!(
            "procly: warning: the network {network} of compose project {project} is kept: "
        )),
        "{}",
        stderr(&applied)
    );
    // One line each, with the reason of Docker and nothing of the exit status of its command.
    let warning = stderr(&applied)
        .lines()
        .find(|line| line.contains("is kept: "))
        .map(str::to_owned)
        .expect("a warning about the network");
    assert!(warning.contains("has active endpoints"), "{warning}");
    let log = fixture.procly.daemon_log();
    let logged = log
        .lines()
        .find(|line| line.contains("is kept: "))
        .expect("a log line about the network");
    // What Docker prints after the reason differs between platforms, so only the order is checked.
    let reason_end = logged.find("has active endpoints");
    let requester = logged.find(", requested by ");
    assert!(
        logged.starts_with("gc: the network ")
            && reason_end.is_some()
            && requester.is_some_and(|requester| Some(requester) > reason_end),
        "{log}"
    );
    assert!(
        !stderr(&applied).contains("exit status") && !log.contains("exit status"),
        "{log}"
    );
    assert_eq!(fixture.other_project.networks(), [network], "the network was removed");
}

#[test]
fn docker_a_dry_run_of_a_worktree_release_applies_no_retention_policy_and_the_real_release_still_does() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_with_retention(&fixture, "delete");

    let planned = fixture
        .procly
        .procly_in(&fixture.main, &["worktree", "release", "--dry-run"]);

    assert_success(&planned);
    assert!(
        !fixture.other_project.container().is_empty(),
        "a dry run deleted the container"
    );
    assert!(fixture.other_project.volume_exists(), "a dry run deleted the volume");
    assert!(!fixture.procly.daemon_log().contains("retention policy"));

    assert_success(&fixture.procly.procly_in(&fixture.main, &["worktree", "release"]));

    assert!(fixture.other_project.container().is_empty(), "the container is left");
    assert!(!fixture.other_project.volume_exists(), "the volume is left");
}

#[test]
fn docker_the_retention_declared_when_the_container_last_came_up_is_the_one_applied() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    assert_success(&fixture.procly.procly_in(&fixture.other, &["up", "db"]));
    std::fs::write(
        fixture.other.join("procly.toml"),
        format!("{}retention = \"delete\"\n", config(fixture.port)),
    )
    .expect("write the config");
    let reused = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert!(stdout(&reused).starts_with("db reused"), "{}", stdout(&reused));
    assert_success(&fixture.procly.procly_in(&fixture.other, &["down", "db"]));
    git(
        &fixture.main,
        &["worktree", "remove", "--force", &fixture.other.to_string_lossy()],
    );

    assert_success(&fixture.procly.procly_in(&fixture.main, &["worktree", "release"]));

    assert!(fixture.other_project.container().is_empty(), "the container is left");
    assert!(!fixture.other_project.volume_exists(), "the volume is left");
}

#[test]
fn docker_a_retention_delete_removes_the_container_of_a_removed_worktree_when_the_daemon_reconciles() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_with_retention(&fixture, "delete");
    fixture.procly.stop_daemon();
    assert!(
        !fixture.other_project.container().is_empty(),
        "the container is deleted before the Daemon reconciles"
    );

    assert_success(&fixture.procly.procly_in(&fixture.main, &["status"]));

    common::eventually_within(
        common::DOCKER_DEADLINE,
        "the container and volume are deleted",
        || fixture.other_project.container().is_empty() && !fixture.other_project.volume_exists(),
        || fixture.procly.daemon_log(),
    );
    let log = fixture.procly.daemon_log();
    assert!(
        log.contains(&format!(
            "retention policy delete of service db deleted isolated container db (compose project {}, service db) of \
             {}",
            fixture.other_project.name,
            fixture.other.display()
        )),
        "{log}"
    );
}

#[test]
fn docker_a_retention_delete_docker_cannot_look_up_keeps_the_volume_and_is_retried() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    std::fs::write(
        fixture.other.join("procly.toml"),
        format!("{}retention = \"delete\"\n", config(fixture.port)),
    )
    .expect("write the config");
    // A `docker` that cannot list the volumes while `failing` exists, on the PATH the container is recorded with.
    let bin = fixture.procly.scratch().join("bin");
    std::fs::create_dir(&bin).expect("create the bin directory");
    let failing = fixture.procly.scratch().join("failing");
    let real = Command::new("sh")
        .args(["-c", "command -v docker"])
        .output()
        .expect("sh runs");
    let script = format!(
        "#!/bin/sh\nif [ \"$1 $2\" = \"volume ls\" ] && [ -e '{}' ]; then exit 1; fi\nexec '{}' \"$@\"\n",
        failing.display(),
        stdout(&real).trim()
    );
    std::fs::write(bin.join("docker"), script).expect("write the docker wrapper");
    std::fs::set_permissions(bin.join("docker"), std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("make the docker wrapper executable");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let in_other = |args: &[&str]| {
        fixture
            .procly
            .command()
            .current_dir(&fixture.other)
            .env("PATH", &path)
            .args(args)
            .output()
            .expect("the procly binary runs")
    };
    assert_success(&in_other(&["up", "db"]));
    assert_success(&in_other(&["down", "db"]));
    git(
        &fixture.main,
        &["worktree", "remove", "--force", &fixture.other.to_string_lossy()],
    );
    std::fs::write(&failing, "").expect("make the volume lookup fail");

    assert_success(&fixture.procly.procly_in(&fixture.main, &["worktree", "release"]));

    assert!(
        !fixture.other_project.container().is_empty(),
        "the container is deleted while its volumes are unknown"
    );
    assert!(fixture.other_project.volume_exists(), "the volume is deleted");
    std::fs::remove_file(&failing).expect("let the volume lookup succeed");
    common::eventually_within(
        common::DOCKER_DEADLINE,
        "the container and volume are deleted",
        || fixture.other_project.container().is_empty() && !fixture.other_project.volume_exists(),
        || fixture.procly.daemon_log(),
    );
}

#[test]
fn docker_a_retention_keep_never_deletes_the_container_of_a_removed_worktree() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_with_retention(&fixture, "keep");

    assert_success(&fixture.procly.procly_in(&fixture.main, &["worktree", "release"]));
    fixture.procly.stop_daemon();
    assert_success(&fixture.procly.procly_in(&fixture.main, &["status"]));
    fixture.procly.advance_clock(std::time::Duration::from_hours(24 * 365));
    assert_success(&fixture.procly.procly_in(&fixture.main, &["worktree", "release"]));

    assert!(
        !fixture.other_project.container().is_empty(),
        "the container was deleted"
    );
    assert!(fixture.other_project.volume_exists(), "the volume was deleted");
    // `gc --apply` is the only way it goes.
    assert_eq!(isolated_lines(&stdout(&fixture.procly.procly(&["gc"]))).len(), 2);
    assert!(!fixture.procly.daemon_log().contains("retention policy"));
}

#[test]
fn docker_a_retention_duration_deletes_that_long_after_the_worktree_was_found_removed_across_a_daemon_restart() {
    use std::time::Duration;

    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    leave_behind_with_retention(&fixture, "1h");
    // Long enough for a deletion run early to be seen.
    let settle = || std::thread::sleep(Duration::from_millis(500));
    let kept = |when: &str| {
        assert!(
            !fixture.other_project.container().is_empty(),
            "the container is deleted {when}"
        );
        assert!(fixture.other_project.volume_exists(), "the volume is deleted {when}");
    };
    // Removed for a while before the Daemon finds it, the hour counts from when it does.
    fixture.procly.advance_clock(Duration::from_hours(5));

    assert_success(&fixture.procly.procly_in(&fixture.main, &["worktree", "release"]));
    settle();
    kept("at once");
    let log = fixture.procly.daemon_log();
    assert!(
        log.contains(&format!(
            "the Worktree {} is removed, retention policy 1h of service db deletes the isolated container of service \
             db of {}",
            fixture.other.display(),
            fixture.other.display()
        )),
        "{log}"
    );
    fixture.procly.advance_clock(Duration::from_mins(30));
    settle();
    kept("after 30 minutes");

    // The pending deletion outlives the Daemon, and is not run early by the next one.
    fixture.procly.stop_daemon();
    assert_success(&fixture.procly.procly_in(&fixture.main, &["status"]));
    fixture.procly.advance_clock(Duration::from_mins(29));
    settle();
    kept("after 59 minutes and a restart");

    fixture.procly.advance_clock(Duration::from_mins(1));

    // Docker reports the volume gone before the Daemon has written that it deleted it, so the line is waited for too.
    let deleted = format!(
        "retention policy 1h of service db deleted isolated volume {}_data (compose project {}) of {}",
        fixture.other_project.name,
        fixture.other_project.name,
        fixture.other.display()
    );
    common::eventually_within(
        common::DOCKER_DEADLINE,
        "the container and volume are deleted and the deletion is logged",
        || {
            fixture.other_project.container().is_empty()
                && !fixture.other_project.volume_exists()
                && fixture.procly.daemon_log().contains(&deleted)
        },
        || fixture.procly.daemon_log(),
    );
}

/// When the container of service `db` of the compose project `project` last started, as Docker records it.
fn started_at(project: &Project) -> String {
    let output = Command::new("docker")
        .args(["inspect", "--format", "{{.State.StartedAt}}", &project.container()])
        .output()
        .expect("docker runs");
    assert_success(&output);
    stdout(&output).trim().to_owned()
}

#[test]
fn docker_a_restart_of_an_isolated_service_stops_its_container_and_starts_it_again_on_the_same_lease() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let up = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_success(&up);
    let port = printed_port(&up);
    let before = started_at(&fixture.other_project);

    let output = fixture.procly.procly_in(&fixture.other, &["restart", "db"]);

    assert_success(&output);
    // Down then up: the container was stopped, then started again, with its data and on its Lease.
    assert!(stdout(&output).starts_with("db restarted"), "{}", stdout(&output));
    assert_eq!(printed_port(&output), port);
    assert_ne!(started_at(&fixture.other_project), before);
    assert!(fixture.other_project.is_running());
    assert!(fixture.other_project.volume_exists());
    assert!(listens(port));
    assert!(fixture.procly.daemon_log().contains("down db of"));
}

#[test]
fn docker_an_isolated_container_of_the_main_worktree_moves_to_its_new_declared_port_after_a_down() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    let port = fixture.port;
    assert_success(&fixture.procly.procly_in(&fixture.main, &["up", "db"]));
    let moved = free_port();
    std::fs::write(fixture.main.join("procly.toml"), config(moved)).expect("write the config");

    let reuse = fixture.procly.procly_in(&fixture.main, &["up", "db"]);

    assert_eq!(printed_port(&reuse), port);
    let kept = format!(
        "Lease db.db port {port} differs from its declared port {moved}, it moves there once db stops: run `procly \
         down db` in every Worktree that needs it, then `procly up db`\n"
    );
    assert_eq!(stderr(&reuse), format!("procly: warning: {kept}"));
    let status = stdout(&fixture.procly.procly_in(&fixture.main, &["status"]));
    assert!(status.contains(&kept), "{status}");
    // Another Worktree runs a container of its own, on its own Lease, whatever the Main worktree declares.
    std::fs::write(fixture.other.join("procly.toml"), config(moved)).expect("write the config");
    for outcome in ["started", "reused"] {
        let other = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
        assert_success(&other);
        assert!(
            stdout(&other).starts_with(&format!("db {outcome} ")),
            "{}",
            stdout(&other)
        );
        assert_eq!(stderr(&other), "");
    }
    let status = stdout(&fixture.procly.procly_in(&fixture.other, &["status"]));
    assert!(!status.contains("Lease db.db"), "{status}");
    assert_success(&fixture.procly.procly_in(&fixture.main, &["down", "db"]));
    let up = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    assert_success(&up);
    assert_eq!(printed_port(&up), moved);
    assert_eq!(stderr(&up), "");
}

/// Removes the compose project `name` of `dir`, whose compose file needs `PCL_MARKER`, when the test ends.
struct NeedsMarker<'a>(&'a Project);

impl Drop for NeedsMarker<'_> {
    fn drop(&mut self) {
        let _ = Command::new("docker")
            .args(["compose", "-p", &self.0.name, "down", "--volumes", "--remove-orphans"])
            .current_dir(&self.0.dir)
            .env("DB_PORT", "1")
            .env("PCL_MARKER", "procly-cleanup")
            .output();
    }
}

#[test]
fn docker_logs_of_an_isolated_container_need_no_variable_of_the_shell_that_started_it() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = fixture("");
    // The compose file of the Worktree needs a variable that only the shell of its `up` sets.
    write(
        &fixture.other,
        &compose_file(&fixture.main_project.name, "").replace(
            "command: [\"nc\", \"-lk\", \"-p\", \"80\", \"-e\", \"/bin/cat\"]",
            "command: [\"sh\", \"-c\", \"echo ${PCL_MARKER:?set by the shell of up}; exec nc -lk -p 80 -e /bin/cat\"]",
        ),
    );
    let _cleanup = NeedsMarker(&fixture.other_project);
    let up = fixture
        .procly
        .command()
        .current_dir(&fixture.other)
        .env("PCL_MARKER", "procly-held-marker")
        .args(["up", "db"])
        .output()
        .expect("the procly binary runs");
    assert_success(&up);

    // This shell has no `PCL_MARKER`, which the compose file needs.
    // `up` answers once the container listens, which may be before Docker has delivered its first output.
    let mut output = fixture.procly.procly_in(&fixture.other, &["logs", "db"]);
    common::eventually_within(
        common::DOCKER_DEADLINE,
        "the container to print its marker",
        || {
            output = fixture.procly.procly_in(&fixture.other, &["logs", "db"]);
            stdout(&output).contains("procly-held-marker")
        },
        String::new,
    );

    assert_success(&output);
    assert!(stdout(&output).contains("procly-held-marker"), "{}", stdout(&output));

    // Nor does the next Daemon, whose record of the container leaves the variable out.
    fixture.procly.stop_daemon();
    let reattached = fixture.procly.procly_in(&fixture.other, &["logs", "db"]);
    assert_success(&reattached);
    assert!(
        stdout(&reattached).contains("procly-held-marker"),
        "{}",
        stdout(&reattached)
    );
}

/// The fixture with its compose file in `apps/api/docker-compose.yml`, declared by `settings.compose_file`, and none
/// at the root.
fn subdirectory_fixture() -> Fixture {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let procly = Procly::with_clock();
    procly.narrow_range();
    let name = format!(
        "pcl-iso-sub-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let main = git_repository(procly.scratch(), "app");
    let port = free_port();
    std::fs::create_dir_all(main.join("apps/api")).expect("create the directory of the compose file");
    std::fs::write(main.join("apps/api/docker-compose.yml"), compose_file(&name, "")).expect("write the compose file");
    std::fs::write(
        main.join("procly.toml"),
        format!(
            "[settings]\ncompose_file = \"apps/api/docker-compose.yml\"\n{}",
            config(port)
        ),
    )
    .expect("write the config");
    git(&main, &["add", "."]);
    git(&main, &["commit", "--quiet", "--message", "compose"]);
    let other = git_worktree_add(&main, "app-feature");
    Fixture {
        procly,
        main_project: Project {
            name: name.clone(),
            dir: main.join("apps/api"),
        },
        other_project: Project {
            name: format!("{name}-app_feature"),
            dir: other.join("apps/api"),
        },
        main,
        other,
        port,
    }
}

#[test]
fn docker_a_declared_compose_file_in_a_subdirectory_runs_one_container_per_worktree() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = subdirectory_fixture();

    let main = fixture.procly.procly_in(&fixture.main, &["up", "db"]);
    let other = fixture.procly.procly_in(&fixture.other, &["up", "db"]);

    assert_success(&main);
    assert_success(&other);
    let other_port = printed_port(&other);
    assert_ne!(other_port, fixture.port);
    let container = fixture.other_project.container();
    assert!(!container.is_empty() && !fixture.main_project.container().is_empty());
    assert_ne!(container, fixture.main_project.container());
    assert!(listens(fixture.port) && listens(other_port));
    let again = fixture.procly.procly_in(&fixture.other, &["up", "db"]);
    assert_eq!(stdout(&again), format!("db reused db port {other_port}\n"));

    let down = fixture.procly.procly_in(&fixture.other, &["down", "db"]);

    assert_success(&down);
    assert_eq!(stdout(&down), "db stopped\n");
    assert!(!fixture.other_project.is_running());
    assert_eq!(fixture.other_project.container(), container);
    assert!(fixture.main_project.is_running());
}

#[test]
fn docker_down_stops_a_reattached_container_whose_declared_compose_file_needs_a_variable() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let mut fixture = subdirectory_fixture();
    common::replace_in(
        &fixture.main.join("apps/api/docker-compose.yml"),
        "\n    init: true\n",
        "\n    init: true\n    environment:\n      MARKER: ${PCL_MARKER:?set by the shell of up}\n",
    );
    // No compose file there, so what the test asks Docker needs no variable.
    fixture.main_project.dir.clone_from(&fixture.main);
    let up = fixture
        .procly
        .command()
        .current_dir(&fixture.main)
        .env("PCL_MARKER", "procly-secret-marker")
        .args(["up", "db"])
        .output()
        .expect("the procly binary runs");
    assert_success(&up);
    for document in ["containers.json", "isolated.json"] {
        let record = std::fs::read_to_string(fixture.procly.state_dir().join(document)).expect("read the record");
        assert!(record.contains(&fixture.main_project.name), "{document} {record}");
        assert!(!record.contains("procly-secret-marker"), "{document} {record}");
    }
    fixture.procly.stop_daemon();

    let down = fixture.procly.procly_in(&fixture.main, &["down", "db"]);

    assert_success(&down);
    assert_eq!(stdout(&down), "db stopped\n");
    assert!(!fixture.main_project.is_running());
}

#[test]
fn docker_down_never_stops_the_container_of_another_worktree_named_by_the_project_name_of_the_caller() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let mut fixture = subdirectory_fixture();
    // No compose file there, so what the test asks Docker never depends on the one it moves.
    fixture.main_project.dir.clone_from(&fixture.main);
    fixture.other_project.dir.clone_from(&fixture.other);
    for worktree in [&fixture.main, &fixture.other] {
        let up = fixture
            .procly
            .command()
            .current_dir(worktree)
            .env("COMPOSE_PROJECT_NAME", &fixture.main_project.name)
            .args(["up", "db"])
            .output()
            .expect("the procly binary runs");
        assert_success(&up);
    }
    assert!(fixture.main_project.is_running() && fixture.other_project.is_running());
    let api = fixture.other.join("apps/api");
    std::fs::rename(api.join("docker-compose.yml"), api.join("compose.yaml")).expect("move the compose file");

    let down = fixture.procly.procly_in(&fixture.other, &["down", "db"]);

    assert_success(&down);
    assert!(fixture.main_project.is_running());
    assert!(!fixture.other_project.is_running());
}

#[test]
fn docker_gc_finds_and_removes_the_container_and_volume_of_a_declared_compose_file_in_a_subdirectory() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = subdirectory_fixture();
    leave_behind_the_other_container(&fixture);
    let project = &fixture.other_project.name;
    let worktree = fixture.other.display();

    let listed = fixture.procly.procly(&["gc"]);

    assert_success(&listed);
    assert_eq!(
        isolated_lines(&stdout(&listed)),
        [
            format!("isolated container db (compose project {project}, service db) of {worktree}"),
            format!("isolated volume {project}_data (compose project {project}) of {worktree}"),
        ],
        "{}",
        stdout(&listed)
    );

    let applied = fixture.procly.procly(&["gc", "--apply"]);

    assert_success(&applied);
    assert!(fixture.other_project.container().is_empty(), "the container is left");
    assert!(!fixture.other_project.volume_exists(), "the volume is left");
    assert!(
        stdout(&fixture.procly.procly(&["gc"])).contains("no Orphans"),
        "the record outlived gc --apply"
    );
    assert!(!fixture.main_project.container().is_empty() && fixture.main_project.volume_exists());
}

#[test]
fn docker_a_retention_delete_removes_the_container_of_a_declared_compose_file_in_a_subdirectory() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = subdirectory_fixture();
    std::fs::write(
        fixture.other.join("procly.toml"),
        format!(
            "[settings]\ncompose_file = \"apps/api/docker-compose.yml\"\n{}retention = \"delete\"\n",
            config(fixture.port)
        ),
    )
    .expect("write the config");
    leave_behind_the_other_container(&fixture);
    assert_ne!(fixture.other_project.container(), "");

    let released = fixture.procly.procly_in(&fixture.main, &["worktree", "release"]);

    assert_success(&released);
    assert!(fixture.other_project.container().is_empty(), "the container is left");
    assert!(!fixture.other_project.volume_exists(), "the volume is left");
    assert!(!fixture.main_project.container().is_empty() && fixture.main_project.volume_exists());
}

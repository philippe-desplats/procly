mod common;

use std::path::Path;
use std::time::Duration;

use common::{
    Procly, assert_success, days_last_used, eventually, free_port, git_repository, json_succeeded, listens, stderr,
    stdout, test_server,
};

/// Writes `content` to `name` at the root of the Worktree `dir`.
fn write(dir: &Path, name: &str, content: &str) {
    std::fs::write(dir.join(name), content).expect("write the config file");
}

/// The Lease of `service` in the Worktree `dir`, as `procly env` prints it.
///
/// A test never assumes that the Main worktree got the port it declared: `free_port` releases its port at once, and
/// another process can take it before the Daemon checks it with a bind, which sends the Lease to the Range. The test
/// reads the port it was given instead, once the Services it asks about run, since a running Service keeps its Lease.
fn lease_of(procly: &Procly, dir: &Path, service: &str) -> u16 {
    let output = procly.procly_in(dir, &["env", service]);
    assert_success(&output);
    stdout(&output)
        .lines()
        .find_map(|line| line.strip_prefix("export PORT='"))
        .and_then(|port| port.trim_end_matches('\'').parse().ok())
        .unwrap_or_else(|| panic!("no Lease of {service} in {}", stdout(&output)))
}

/// A monorepo whose dev command `dev` runs the test servers of `web` and `api` in one shell, from the Leases it is
/// handed. It appends a line to `starts` each time it starts and records its environment in `seen`. `web` and `api`
/// run on their own on their Lease, `web` and `api` being the ports they declare.
fn monorepo(web: u16, api: u16, starts: &Path, seen: &Path) -> String {
    let server = test_server();
    format!(
        "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {web} }}\n\
         [services.web.env]\nWEB_URL = 'http://localhost:{{services.web.ports.http}}'\n\
         [services.api]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {api} }}\n\
         [services.api.env]\nAPI_URL = 'http://localhost:{{services.api.ports.http}}'\n\
         [services.dev]\ncovers = ['web', 'api']\n\
         run = \"echo start >> {starts}; echo \\\"$PROCLY_SERVICE $WEB_URL $API_URL $PORT_WEB_HTTP $PORT_API_HTTP\\\" > {seen}; \
         {server} --port $PORT_WEB_HTTP & exec {server} --port $PORT_API_HTTP\"\n",
        server = server.display(),
        starts = starts.display(),
        seen = seen.display(),
    )
}

fn start_count(starts: &Path) -> usize {
    std::fs::read_to_string(starts).map_or(0, |starts| starts.lines().count())
}

/// A monorepo whose Service `web` appends a line to `starts` each time it starts, and which a Group `dev` covers.
/// Nothing in these tests starts the Group.
fn covered_web(web: u16, starts: &Path) -> String {
    let server = test_server();
    format!(
        "[services.web]\nrun = \"echo start >> {starts}; exec {server} --port {{ports.http}}\"\n\
         ports = {{ http = {web} }}\n\
         [services.dev]\ncovers = ['web']\nrun = '{server} --port $PORT_WEB_HTTP'\n",
        server = server.display(),
        starts = starts.display(),
    )
}

/// The command lines of every process on the machine, one per line, as `ps` prints them.
fn process_table() -> String {
    let output = std::process::Command::new("ps")
        .args(["-A", "-o", "command="])
        .output()
        .expect("run ps");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// How many test servers listen for `port` on their command line, the instances of `web` that run.
fn instances_on(port: u16) -> usize {
    let wanted = format!("--port {port}");
    process_table()
        .lines()
        .filter(|line| line.contains("procly-test-server") && line.contains(&wanted))
        .count()
}

/// How many writers of the output files of the Daemon of `procly` run.
fn writers_of(procly: &Procly) -> usize {
    let state = procly.state_dir().display().to_string();
    process_table()
        .lines()
        .filter(|line| line.contains("output-file") && line.contains(&state))
        .count()
}

#[test]
fn a_group_runs_as_one_unit_with_the_leases_and_derived_variables_of_every_service_it_covers() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));

    let output = procly.procly_in(&main, &["up", "dev"]);

    assert_success(&output);
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));
    assert_eq!(
        stdout(&output),
        format!(
            "dev started\n{}{}",
            covered_line("web", "started", web),
            covered_line("api", "started", api)
        )
    );
    assert!(
        listens(web) && listens(api),
        "both covered Services listen once up returns"
    );
    assert_eq!(
        std::fs::read_to_string(&seen).unwrap(),
        format!("dev http://localhost:{web} http://localhost:{api} {web} {api}\n")
    );

    // One unit: stopping the Group stops both servers.
    assert_success(&procly.procly_in(&main, &["down", "dev"]));
    eventually("both Services are gone", || !listens(web) && !listens(api));
    assert_eq!(start_count(&starts), 1);
}

#[test]
fn a_group_runs_on_the_leases_it_is_given_when_the_ports_its_services_declare_are_taken() {
    let procly = Procly::new();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    // Something else already listens on the declared ports, which sends the Leases of the Main worktree to the Range.
    let taken: Vec<_> = (0..2)
        .map(|_| std::net::TcpListener::bind(("127.0.0.1", 0)).expect("hold a port"))
        .collect();
    let [web, api] = [0, 1].map(|i| taken[i].local_addr().expect("read the port").port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));

    assert_success(&procly.procly_in(&main, &["up", "dev"]));

    let (leased_web, leased_api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));
    assert!(![web, api].contains(&leased_web) && ![web, api].contains(&leased_api));
    assert!(listens(leased_web) && listens(leased_api));
    assert_eq!(
        std::fs::read_to_string(&seen).unwrap(),
        format!("dev http://localhost:{leased_web} http://localhost:{leased_api} {leased_web} {leased_api}\n")
    );
    let reused = procly.procly_in(&main, &["up", "web"]);
    assert_eq!(
        stdout(&reused),
        format!("web reused (via dev) http://localhost:{leased_web} port {leased_web}\n")
    );
}

#[test]
fn a_start_request_for_a_covered_service_while_the_group_runs_answers_reused_via_the_group() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    let web = lease_of(&procly, &main, "web");

    let output = procly.procly_in(&main, &["up", "web"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!("web reused (via dev) http://localhost:{web} port {web}\n")
    );
    assert_eq!(start_count(&starts), 1);
    // Nothing of its own was started: stopping the Group is all it takes to free the port.
    assert_success(&procly.procly_in(&main, &["down", "dev"]));
    eventually("the covered Service is gone", || !listens(web));
}

/// The line `up` prints for the covered Service `service` reached through the Group `dev` on the Lease `port`.
fn covered_line(service: &str, outcome: &str, port: u16) -> String {
    format!("{service} {outcome} (via dev) http://localhost:{port} port {port}\n")
}

#[test]
fn up_of_a_group_prints_where_to_reach_each_service_it_covers_after_its_own_line() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(
        &main,
        "procly.toml",
        &monorepo(free_port(), free_port(), &starts, &seen),
    );

    let started = procly.procly_in(&main, &["up", "dev"]);

    assert_success(&started);
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));
    // In the order the Group covers them, on stdout like the line of the Group.
    assert_eq!(
        stdout(&started),
        format!(
            "dev started\n{}{}",
            covered_line("web", "started", web),
            covered_line("api", "started", api)
        )
    );
    let reused = procly.procly_in(&main, &["up", "dev"]);
    assert_eq!(
        stdout(&reused),
        format!(
            "dev reused\n{}{}",
            covered_line("web", "reused", web),
            covered_line("api", "reused", api)
        )
    );
    assert_eq!(stderr(&reused), "");
}

#[test]
fn up_without_arguments_prints_the_services_a_group_covers_after_it() {
    let procly = Procly::new();
    let main = monorepo_with(&procly, "");
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));

    let output = procly.procly_in(&main, &["up"]);

    assert_success(&output);
    assert_eq!(
        stdout(&output),
        format!(
            "dev reused\n{}{}",
            covered_line("web", "reused", web),
            covered_line("api", "reused", api)
        )
    );
}

#[test]
fn up_json_of_a_group_has_a_row_per_service_it_covers_reached_via_the_group() {
    let procly = Procly::new();
    let main = monorepo_with(&procly, "");

    let document = json_succeeded(&procly.procly_in(&main, &["up", "dev", "--json"]));

    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));
    let rows = document["services"].as_array().expect("a list of Services");
    let reached: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row["service"].as_str(),
                row["outcome"].as_str(),
                row["via"].as_str(),
                row["url"].as_str().map(str::to_owned),
                row["needed_by"].as_str(),
            )
        })
        .collect();
    assert_eq!(
        reached,
        [
            (Some("dev"), Some("started"), None, None, None),
            (
                Some("web"),
                Some("started"),
                Some("dev"),
                Some(format!("http://localhost:{web}")),
                None
            ),
            (
                Some("api"),
                Some("started"),
                Some("dev"),
                Some(format!("http://localhost:{api}")),
                None
            ),
        ]
    );
    // The Group has no Lease of its own, the row of a covered Service is the one `up <covered> --json` gives.
    assert_eq!(rows[0]["port"], serde_json::Value::Null);
    assert_eq!(rows[1]["port"], web);
    assert_eq!(rows[1]["ports"], serde_json::json!({ "http": web }));
    assert_eq!(
        rows[1]["urls"],
        serde_json::json!({ "http": format!("http://localhost:{web}") })
    );
    let alone = json_succeeded(&procly.procly_in(&main, &["up", "web", "--json"]));
    let mut through_the_group = rows[1].clone();
    through_the_group["outcome"] = "reused".into();
    assert_eq!(alone["services"][0], through_the_group);
}

#[test]
fn a_covered_service_without_a_port_is_listed_without_a_url_and_an_ended_group_lists_none() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let server = test_server();
    write(
        &main,
        "procly.toml",
        &format!(
            "{}[services.worker]\nrun = 'sleep 600'\n\
             [services.dev]\ncovers = ['web', 'worker']\nrun = '{server} --port $PORT_WEB_HTTP'\n",
            server_service("web", free_port(), ""),
            server = server.display()
        ),
    );

    let up = procly.procly_in(&main, &["up", "dev"]);

    assert_success(&up);
    let web = lease_of(&procly, &main, "web");
    assert_eq!(
        stdout(&up),
        format!(
            "dev started\n{}worker started (via dev)\n",
            covered_line("web", "started", web)
        )
    );
    let text = stdout(&procly.procly_in(&main, &["status"]));
    assert!(
        text.contains(&format!(
            "      covers web http://localhost:{web} port {web}\n      covers worker\n"
        )),
        "{text}"
    );
    assert_eq!(
        status_row(&procly, &main, "dev")["covers"][1],
        serde_json::json!({ "service": "worker", "port": null, "ports": {}, "urls": {} })
    );

    assert_success(&procly.procly_in(&main, &["down", "dev"]));

    let ended = status_row(&procly, &main, "dev");
    assert_eq!(ended["state"], "ended", "{ended}");
    assert_eq!(ended.get("covers"), None);
    let text = stdout(&procly.procly_in(&main, &["status"]));
    assert!(!text.contains("covers"), "{text}");
}

#[test]
fn a_group_brought_up_as_a_need_is_followed_by_the_services_it_covers_on_stderr_and_in_the_json() {
    let procly = Procly::new();
    let main = monorepo_with(&procly, &server_service("app", free_port(), "needs = ['web']\n"));

    let output = procly.procly_in(&main, &["up", "app"]);

    assert_success(&output);
    let (web, api, app) = (
        lease_of(&procly, &main, "web"),
        lease_of(&procly, &main, "api"),
        lease_of(&procly, &main, "app"),
    );
    assert_eq!(
        stdout(&output),
        format!("app started http://localhost:{app} port {app}\n")
    );
    assert_eq!(
        stderr(&output),
        format!(
            "dev started (needed by app)\n\
             web started (via dev) http://localhost:{web} port {web} (needed by app)\n\
             api started (via dev) http://localhost:{api} port {api} (needed by app)\n"
        )
    );
    let document = json_succeeded(&procly.procly_in(&main, &["up", "app", "--json"]));
    let rows: Vec<_> = document["services"]
        .as_array()
        .expect("a list of Services")
        .iter()
        .map(|row| (row["service"].as_str(), row["via"].as_str(), row["needed_by"].as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            (Some("dev"), None, Some("app")),
            (Some("web"), Some("dev"), Some("app")),
            (Some("api"), Some("dev"), Some("app")),
            (Some("app"), None, None),
        ]
    );
}

#[test]
fn up_json_without_arguments_has_a_row_per_service_a_group_covers_after_it() {
    let procly = Procly::new();
    let main = monorepo_with(&procly, "");

    let document = json_succeeded(&procly.procly_in(&main, &["up", "--json"]));

    let rows: Vec<_> = document["services"]
        .as_array()
        .expect("a list of Services")
        .iter()
        .map(|row| (row["service"].as_str(), row["via"].as_str()))
        .collect();
    assert_eq!(
        rows,
        [
            (Some("dev"), None),
            (Some("web"), Some("dev")),
            (Some("api"), Some("dev"))
        ]
    );
}

/// The row of `service` in what `procly status --json` lists for the Worktree `dir`.
fn status_row(procly: &Procly, dir: &Path, service: &str) -> serde_json::Value {
    let output = procly.procly_in(dir, &["status", "--json"]);
    assert_success(&output);
    let status: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("a JSON status");
    status["repositories"][0]["worktrees"][0]["services"]
        .as_array()
        .expect("a list of Services")
        .iter()
        .find(|row| row["service"] == service)
        .unwrap_or_else(|| panic!("no row of {service} in {status}"))
        .clone()
}

#[test]
fn status_lists_under_a_running_group_where_to_reach_each_service_it_covers() {
    let procly = Procly::new();
    let main = monorepo_with(&procly, "");
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));

    let text = stdout(&procly.procly_in(&main, &["status"]));

    let group = text
        .lines()
        .position(|line| line.starts_with("    service dev healthy"))
        .unwrap_or_else(|| panic!("no line of dev in {text}"));
    let covered: Vec<&str> = text.lines().skip(group + 1).take(2).collect();
    assert_eq!(
        covered,
        [
            format!("      covers web http://localhost:{web} port {web}"),
            format!("      covers api http://localhost:{api} port {api}"),
        ]
    );
    let row = status_row(&procly, &main, "dev");
    assert_eq!(
        row["covers"],
        serde_json::json!([
            {
                "service": "web",
                "port": web,
                "ports": { "http": web },
                "urls": { "http": format!("http://localhost:{web}") },
            },
            {
                "service": "api",
                "port": api,
                "ports": { "http": api },
                "urls": { "http": format!("http://localhost:{api}") },
            },
        ])
    );
}

#[test]
fn a_second_start_request_for_a_covered_service_running_on_its_own_answers_reused_and_starts_nothing() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let starts = procly.scratch().join("starts");
    write(&main, "procly.toml", &covered_web(free_port(), &starts));

    let first = procly.procly_in(&main, &["up", "web"]);
    assert_success(&first);
    let web = lease_of(&procly, &main, "web");
    let second = procly.procly_in(&main, &["up", "web"]);

    assert_eq!(
        stdout(&first),
        format!("web started http://localhost:{web} port {web}\n")
    );
    assert!(second.status.success(), "{}", common::failure_message(&second));
    assert_eq!(
        stdout(&second),
        format!("web reused http://localhost:{web} port {web}\n")
    );
    assert_eq!(start_count(&starts), 1, "web was started once");
    assert_eq!(instances_on(web), 1, "one instance of web runs");
}

#[test]
fn down_stops_a_covered_service_that_a_second_start_request_found_running() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let starts = procly.scratch().join("starts");
    write(&main, "procly.toml", &covered_web(free_port(), &starts));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    let web = lease_of(&procly, &main, "web");
    // The second request is the one that used to start a duplicate, whatever it answered.
    let _ = procly.procly_in(&main, &["up", "web"]);

    let down = procly.procly_in(&main, &["down"]);

    assert_success(&down);
    assert_eq!(stdout(&down), "web stopped\n");
    eventually("web to stop listening", || !listens(web));
    assert_eq!(instances_on(web), 0, "no instance of web is left");
}

#[test]
fn stopping_the_daemon_leaves_no_process_nor_writer_of_a_covered_service_started_twice() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let starts = procly.scratch().join("starts");
    write(&main, "procly.toml", &covered_web(free_port(), &starts));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    let web = lease_of(&procly, &main, "web");
    let _ = procly.procly_in(&main, &["up", "web"]);
    assert_eq!(
        writers_of(&procly),
        1,
        "web has the writer of its output before the Daemon stops"
    );

    assert_success(&procly.procly(&["daemon", "stop"]));

    eventually("no instance of web to be left", || instances_on(web) == 0);
    eventually("no writer to be left", || writers_of(&procly) == 0);
}

#[test]
fn a_group_and_a_service_it_covers_never_run_side_by_side() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    let api = lease_of(&procly, &main, "api");

    let refused = procly.procly_in(&main, &["up", "dev"]);

    assert_eq!(refused.status.code(), Some(5), "stderr: {}", stderr(&refused));
    let message = stderr(&refused);
    assert!(
        message.contains("dev") && message.contains("web") && message.contains("procly down"),
        "{message}"
    );
    assert_eq!(start_count(&starts), 0, "the Group was not started");
    assert!(!listens(api));

    // Once the covered Service is stopped, the Group starts.
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    assert_eq!(start_count(&starts), 1);
}

/// Each Service `procly status --json` lists for the Worktree `dir`, with the time it last started and its state, so
/// that a Service stopped and started again shows as changed.
fn service_rows(procly: &Procly, dir: &Path) -> Vec<(String, u64, String)> {
    let output = procly.procly_in(dir, &["status", "--json"]);
    assert_success(&output);
    let status: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("a JSON status");
    status["repositories"][0]["worktrees"][0]["services"]
        .as_array()
        .expect("a list of Services")
        .iter()
        .map(|service| {
            (
                service["service"].as_str().expect("a Service name").to_owned(),
                service["started_at"].as_u64().expect("a start time"),
                service["state"].as_str().expect("a state").to_owned(),
            )
        })
        .collect()
}

#[test]
fn up_of_a_group_whose_covered_services_run_on_their_own_is_a_conflict_that_starts_and_stops_nothing() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    assert_success(&procly.procly_in(&main, &["up", "api"]));
    let running = service_rows(&procly, &main);
    let expected = "procly: cannot start group dev, the services it covers run on their own: web, api, stop them first \
                    with `procly down web` and `procly down api`\n";

    for args in [&["up", "dev"][..], &["up", "dev", "--json"], &["up"], &["up", "--json"]] {
        let refused = procly.procly_in(&main, args);

        assert_eq!(refused.status.code(), Some(5), "{args:?}, stderr: {}", stderr(&refused));
        assert_eq!(stderr(&refused), expected, "{args:?}");
        assert_eq!(stdout(&refused), "", "{args:?}");
    }
    assert_eq!(start_count(&starts), 0, "the Group was never started");
    assert_eq!(
        service_rows(&procly, &main),
        running,
        "the covered Services kept running, none was stopped or started again"
    );
}

#[test]
fn restart_of_a_stopped_covered_service_while_another_runs_on_its_own_is_a_conflict_that_starts_and_stops_nothing() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    assert_success(&procly.procly_in(&main, &["up", "api"]));
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    let before = service_rows(&procly, &main);

    // `web` is restarted through its Group, which cannot start over `api`.
    for args in [&["restart", "web"][..], &["restart", "web", "--json"]] {
        let refused = procly.procly_in(&main, args);

        assert_eq!(refused.status.code(), Some(5), "{args:?}, stderr: {}", stderr(&refused));
        assert_eq!(
            stderr(&refused),
            "procly: cannot start group dev, the services it covers run on their own: api, stop them first with \
             `procly down api`\n",
            "{args:?}"
        );
        assert_eq!(stdout(&refused), "", "{args:?}");
    }
    assert_eq!(start_count(&starts), 0, "the Group was never started");
    assert_eq!(
        service_rows(&procly, &main),
        before,
        "api kept running and web stayed stopped, nothing was started or stopped"
    );
}

#[test]
fn restart_of_a_group_started_once_while_a_service_it_covers_runs_on_its_own_is_a_conflict_that_starts_and_stops_nothing()
 {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));
    // Once the Group was started, the Daemon holds its environment, which a Restart replays.
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    assert_success(&procly.procly_in(&main, &["down", "dev"]));
    assert_success(&procly.procly_in(&main, &["up", "api"]));
    let before = service_rows(&procly, &main);

    for args in [&["restart", "dev"][..], &["restart", "dev", "--json"]] {
        let refused = procly.procly_in(&main, args);

        assert_eq!(refused.status.code(), Some(5), "{args:?}, stderr: {}", stderr(&refused));
        assert_eq!(
            stderr(&refused),
            "procly: cannot start group dev, the services it covers run on their own: api, stop them first with \
             `procly down api`\n",
            "{args:?}"
        );
        assert_eq!(stdout(&refused), "", "{args:?}");
    }
    assert_eq!(
        start_count(&starts),
        1,
        "the Group was started once, before it was stopped, and never again"
    );
    assert_eq!(
        service_rows(&procly, &main),
        before,
        "api kept running and the Group stayed stopped, nothing was started or stopped"
    );
}

#[test]
fn up_of_a_service_that_needs_a_group_whose_covered_services_run_on_their_own_is_a_conflict_that_starts_and_stops_nothing()
 {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api, e2e) = (free_port(), free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    let e2e_starts = procly.scratch().join("e2e-starts");
    let needing = format!(
        "{}[services.e2e]\nrun = \"echo start >> {e2e_starts}; exec {server} --port {{ports.http}}\"\n\
         ports = {{ http = {e2e} }}\nneeds = ['dev']\n",
        monorepo(web, api, &starts, &seen),
        e2e_starts = e2e_starts.display(),
        server = test_server().display(),
    );
    write(&main, "procly.toml", &needing);
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    let running = service_rows(&procly, &main);

    for args in [&["up", "e2e"][..], &["up", "e2e", "--json"]] {
        let refused = procly.procly_in(&main, args);

        assert_eq!(refused.status.code(), Some(5), "{args:?}, stderr: {}", stderr(&refused));
        assert_eq!(
            stderr(&refused),
            "procly: cannot start group dev, the services it covers run on their own: web, stop them first with \
             `procly down web`\n",
            "{args:?}"
        );
        assert_eq!(stdout(&refused), "", "{args:?}");
    }
    assert_eq!(start_count(&starts), 0, "the Group was never started");
    assert_eq!(
        start_count(&e2e_starts),
        0,
        "the Service that needs the Group was never started"
    );
    assert_eq!(
        service_rows(&procly, &main),
        running,
        "web kept running, nothing was started or stopped"
    );
}

/// The names of the Services `procly status --json` lists for the Worktree `dir`, in the order it lists them.
fn listed_services(procly: &Procly, dir: &Path) -> Vec<String> {
    let output = procly.procly_in(dir, &["status", "--json"]);
    assert_success(&output);
    let status: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("a JSON status");
    status["repositories"][0]["worktrees"][0]["services"]
        .as_array()
        .expect("a list of Services")
        .iter()
        .map(|service| service["service"].as_str().expect("a Service name").to_owned())
        .collect()
}

#[test]
fn a_group_starting_makes_the_daemon_forget_the_ended_rows_of_the_services_it_covers() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    assert_success(&procly.procly_in(&main, &["down", "web"]));
    assert_eq!(
        listed_services(&procly, &main),
        ["web", "api", "dev"],
        "the Service that ended alone keeps its ended row until a Group stands for it, the ones that never ran follow"
    );

    assert_success(&procly.procly_in(&main, &["up", "dev"]));

    assert_eq!(
        listed_services(&procly, &main),
        ["dev"],
        "the Group is listed and no row of a Service it covers"
    );
}

#[test]
fn a_group_starting_leaves_the_ended_rows_of_the_services_it_does_not_cover() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api, worker) = (free_port(), free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    let config = format!(
        "{}[services.worker]\nrun = '{} --port {{ports.http}}'\nports = {{ http = {worker} }}\n",
        monorepo(web, api, &starts, &seen),
        test_server().display(),
    );
    write(&main, "procly.toml", &config);
    assert_success(&procly.procly_in(&main, &["up", "worker"]));
    assert_success(&procly.procly_in(&main, &["down", "worker"]));

    assert_success(&procly.procly_in(&main, &["up", "dev"]));

    assert_eq!(listed_services(&procly, &main), ["dev", "worker"]);
}

#[test]
fn stopping_a_covered_service_while_its_group_runs_points_to_the_group() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    let web = lease_of(&procly, &main, "web");

    let output = procly.procly_in(&main, &["down", "web"]);

    assert_eq!(output.status.code(), Some(125), "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("procly down dev"), "{}", stderr(&output));
    assert!(listens(web), "the Group keeps running");
}

#[test]
fn up_without_arguments_starts_every_declared_service_respecting_needs() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let server = test_server();
    write(
        &main,
        "procly.toml",
        &format!(
            "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {web} }}\nneeds = ['api']\n\
             [services.api]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {api} }}\n",
            server = server.display()
        ),
    );

    let output = procly.procly_in(&main, &["up"]);

    assert_success(&output);
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));
    assert_eq!(
        stdout(&output),
        format!("api started http://localhost:{api} port {api}\nweb started http://localhost:{web} port {web}\n")
    );
    let again = procly.procly_in(&main, &["up"]);
    assert_eq!(
        stdout(&again),
        format!("api reused http://localhost:{api} port {api}\nweb reused http://localhost:{web} port {web}\n")
    );
}

#[test]
fn up_without_arguments_starts_a_group_and_not_the_services_it_covers() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));

    let output = procly.procly_in(&main, &["up"]);

    assert_success(&output);
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));
    assert_eq!(
        stdout(&output),
        format!(
            "dev started\n{}{}",
            covered_line("web", "started", web),
            covered_line("api", "started", api)
        )
    );
    assert_eq!(start_count(&starts), 1);
    let covered = procly.procly_in(&main, &["up", "api"]);
    assert_eq!(
        stdout(&covered),
        format!("api reused (via dev) http://localhost:{api} port {api}\n")
    );
}

#[test]
fn up_without_arguments_fails_when_nothing_is_declared() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");

    let output = procly.procly_in(&main, &["up"]);

    assert_eq!(output.status.code(), Some(125), "stderr: {}", stderr(&output));
}

#[test]
fn a_group_is_healthy_only_once_every_service_it_covers_answers() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let server = test_server();
    // The dev command serves `web` and forgets `api`.
    write(
        &main,
        "procly.toml",
        &format!(
            "[services.web]\nrun = 'x'\nports = {{ http = {web} }}\n\
             [services.api]\nrun = 'x'\nports = {{ http = {api} }}\n\
             [services.dev]\ncovers = ['web', 'api']\nrun = '{server} --port $PORT_WEB_HTTP'\n\
             health = {{ timeout = '2s' }}\n",
            server = server.display()
        ),
    );

    let output = procly.procly_in(&main, &["up", "dev"]);

    assert_eq!(output.status.code(), Some(124), "stderr: {}", stderr(&output));
    assert!(stderr(&output).contains("within 2s"), "{}", stderr(&output));
    let web = lease_of(&procly, &main, "web");
    eventually("the group is stopped", || !listens(web));
}

#[test]
fn env_prints_what_a_group_receives() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));

    let output = procly.procly_in(&main, &["env", "dev"]);

    assert_success(&output);
    // Granted by the `env` above, and kept: a Lease stays as it is until a Service starts on it.
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));
    assert_eq!(
        stdout(&output),
        format!(
            "export API_URL='http://localhost:{api}'\nexport PORT_API_HTTP='{api}'\nexport PORT_WEB_HTTP='{web}'\n\
             export PROCLY='1'\nexport PROCLY_SERVICE='dev'\nexport WEB_URL='http://localhost:{web}'\n"
        )
    );
    assert_eq!(start_count(&starts), 0, "env starts nothing");
}

#[test]
fn a_group_running_when_the_daemon_was_killed_is_reattached_and_still_covers_its_services() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));

    procly.kill_daemon();
    let covered = procly.procly_in(&main, &["up", "web"]);

    assert_success(&covered);
    assert_eq!(
        stdout(&covered),
        format!("web reused (via dev) http://localhost:{web} port {web}\n")
    );
    let group = procly.procly_in(&main, &["up", "dev"]);
    assert_eq!(
        stdout(&group),
        format!(
            "dev reused\n{}{}",
            covered_line("web", "reused", web),
            covered_line("api", "reused", api)
        )
    );
    assert_eq!(start_count(&starts), 1);
    assert_success(&procly.procly_in(&main, &["down", "dev"]));
    eventually("both Services are gone", || !listens(web) && !listens(api));
}

/// The port of the health check `procly up` printed, at the end of the first Lease of its line.
fn port_of(output: &std::process::Output) -> u16 {
    assert_success(output);
    let line = stdout(output);
    line.trim_end()
        .split(", ")
        .next()
        .unwrap_or_default()
        .rsplit(' ')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("no port at the end of {line:?}"))
}

/// The configuration of a `web` Service and a Group `dev` that covers it, never stopped for being idle since the
/// clock jumps by days while it runs.
fn group_config() -> String {
    format!(
        "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {port} }}\n\
         [services.dev]\ncovers = ['web']\nrun = '{server} --port $PORT_WEB_HTTP'\nidle = {{ stop = false }}\n",
        port = free_port(),
        server = test_server().display()
    )
}

/// A Worktree of `main` named `name` holding `config`.
fn worktree_with(main: &Path, name: &str, config: &str) -> std::path::PathBuf {
    let worktree = common::git_worktree_add(main, name);
    write(&worktree, "procly.toml", config);
    worktree
}

#[test]
fn the_leases_of_the_services_a_group_covers_do_not_expire_while_it_runs() {
    let procly = Procly::with_clock();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let config = group_config();
    let long_running = worktree_with(&main, "app-long", &config);
    let leased = lease_of(&procly, &long_running, "web");
    assert_success(&procly.procly_in(&long_running, &["up", "dev"]));

    // 31 days since the Lease was granted, and the Group runs.
    procly.advance_clock(Duration::from_hours(31 * 24));

    assert_ne!(
        port_of(&procly.procly_in(&worktree_with(&main, "app-other", &config), &["up", "web"])),
        leased
    );
}

#[test]
fn the_leases_of_the_services_a_group_covers_are_dated_again_once_it_ends() {
    let procly = Procly::with_clock();
    procly.narrow_range();
    let main = git_repository(procly.scratch(), "app");
    let config = group_config();
    let long_running = worktree_with(&main, "app-long", &config);
    let leased = lease_of(&procly, &long_running, "web");
    assert_success(&procly.procly_in(&long_running, &["up", "dev"]));
    procly.advance_clock(Duration::from_hours(29 * 24));
    assert_success(&procly.procly_in(&long_running, &["down", "dev"]));

    // 31 days since the Lease was granted, 2 days since its Group ended.
    procly.advance_clock(Duration::from_hours(2 * 24));

    assert_ne!(
        port_of(&procly.procly_in(&worktree_with(&main, "app-other", &config), &["up", "web"])),
        leased
    );
}

#[test]
fn the_leases_of_the_services_a_group_of_a_previous_daemon_covers_are_dated_by_the_time_its_down_answers() {
    let procly = Procly::with_clock();
    let main = git_repository(procly.scratch(), "app");
    let config = format!(
        "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {web} }}\n\
         [services.api]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {api} }}\n\
         [services.dev]\ncovers = ['web', 'api']\n\
         run = '{server} --port $PORT_WEB_HTTP & exec {server} --port $PORT_API_HTTP'\nidle = {{ stop = false }}\n",
        web = free_port(),
        api = free_port(),
        server = test_server().display()
    );
    write(&main, "procly.toml", &config);
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    procly.kill_daemon();

    procly.advance_clock(Duration::from_hours(29 * 24));
    // The first request of the new Daemon, which has granted no Lease yet.
    let down = procly.procly_in(&main, &["down", "dev"]);

    assert!(stdout(&down).contains("dev"), "{}", stdout(&down));
    assert_eq!(
        days_last_used(&procly),
        [("api".to_owned(), 29), ("web".to_owned(), 29)]
    );
}

#[test]
fn a_group_that_no_longer_listens_on_the_lease_of_a_covered_service_is_not_reattached() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (server, web_pid) = (test_server(), procly.scratch().join("web-pid"));
    write(
        &main,
        "procly.toml",
        &format!(
            "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {web} }}\n\
             [services.api]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {api} }}\n\
             [services.dev]\ncovers = ['web', 'api']\n\
             run = '{server} --port $PORT_WEB_HTTP & echo $! > {web_pid}; exec {server} --port $PORT_API_HTTP'\n",
            server = server.display(),
            web_pid = web_pid.display(),
        ),
    );
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    let web = lease_of(&procly, &main, "web");
    procly.kill_daemon();
    // `web` dies while no Daemon watches, the leader of the Group and `api` live on.
    nix::sys::signal::kill(common::read_pid(&web_pid), nix::sys::signal::Signal::SIGKILL).expect("kill web");
    eventually("web is gone", || !listens(web));

    let output = procly.procly_in(&main, &["up", "api"]);

    // Not `reused (via dev)`: the Group was stopped, and `api` starts on its own, on the Lease it gets now.
    let api = port_of(&output);
    assert_eq!(
        stdout(&output),
        format!("api started http://localhost:{api} port {api}\n")
    );
    assert!(listens(api));
}

#[test]
fn logs_of_a_service_covered_by_a_running_group_print_the_output_of_the_group() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(
        &main,
        "procly.toml",
        &monorepo(free_port(), free_port(), &starts, &seen),
    );
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));

    eventually("the output of both servers of the group", || {
        let logs = stdout(&procly.procly_in(&main, &["logs", "dev"]));
        logs.contains(&format!("listening on {web}\n")) && logs.contains(&format!("listening on {api}\n"))
    });
    let logs = procly.procly_in(&main, &["logs", "web"]);
    let group_logs = procly.procly_in(&main, &["logs", "dev"]);

    assert_success(&logs);
    assert_eq!(stdout(&logs), stdout(&group_logs));
    assert_eq!(
        stderr(&logs),
        "procly: web is covered by the Group dev, this is the output of dev, every process it started included\n"
    );
    assert_eq!(stderr(&group_logs), "");

    // Both streams in one file, which keeps the order they were written in.
    let both = procly.scratch().join("both");
    let file = std::fs::File::create(&both).unwrap();
    let status = procly
        .command()
        .current_dir(&main)
        .args(["logs", "web"])
        .stdout(file.try_clone().unwrap())
        .stderr(file)
        .status()
        .expect("the procly binary runs");
    assert!(status.success(), "{status}");
    assert_eq!(
        std::fs::read_to_string(&both).unwrap(),
        format!("{}{}", stderr(&logs), stdout(&logs))
    );
}

#[test]
fn logs_json_names_the_group_for_a_service_it_covers_and_no_group_otherwise() {
    let procly = Procly::new();
    let main = monorepo_with(&procly, &server_service("worker", free_port(), ""));
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    assert_success(&procly.procly_in(&main, &["up", "worker"]));

    let covered = json_succeeded(&procly.procly_in(&main, &["logs", "web", "--json"]));
    let group = json_succeeded(&procly.procly_in(&main, &["logs", "dev", "--json"]));
    let alone = json_succeeded(&procly.procly_in(&main, &["logs", "worker", "--json"]));

    assert_eq!(covered["group"], "dev");
    assert_eq!(group.get("group"), None);
    assert_eq!(alone.get("group"), None);
}

#[test]
fn a_group_that_covers_one_service_is_reached_through_it_and_up_starts_the_others_on_their_own() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let server = test_server();
    // What `procly init` proposes for a root script that starts only `web` besides a third-party process.
    write(
        &main,
        "procly.toml",
        &format!(
            "[services.web]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {web} }}\n\
             [services.api]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {api} }}\n\
             [services.dev]\ncovers = ['web']\nrun = '{server} --port $PORT_WEB_HTTP'\n",
            server = server.display()
        ),
    );

    let output = procly.procly_in(&main, &["up"]);

    assert_success(&output);
    let (web, api) = (lease_of(&procly, &main, "web"), lease_of(&procly, &main, "api"));
    // The Group stands for `web`, and `api` starts on its own.
    assert_eq!(
        stdout(&output),
        format!(
            "api started http://localhost:{api} port {api}\ndev started\n{}",
            covered_line("web", "started", web)
        )
    );
    let through_the_group = procly.procly_in(&main, &["up", "web"]);
    assert_eq!(
        stdout(&through_the_group),
        format!("web reused (via dev) http://localhost:{web} port {web}\n")
    );
    let on_its_own = procly.procly_in(&main, &["up", "api"]);
    assert_eq!(
        stdout(&on_its_own),
        format!("api reused http://localhost:{api} port {api}\n")
    );
    assert!(listens(web) && listens(api));
}

/// The port of the Lease of `service` in the Lease document, read without granting anything.
fn stored_lease(procly: &Procly, service: &str) -> u64 {
    let text = std::fs::read_to_string(procly.state_dir().join("leases.json")).expect("read the Lease document");
    let document: serde_json::Value = serde_json::from_str(&text).expect("a JSON Lease document");
    document["leases"]
        .as_array()
        .and_then(|leases| leases.iter().find(|lease| lease["service"] == service))
        .and_then(|lease| lease["port"].as_u64())
        .unwrap_or_else(|| panic!("no Lease of {service} in {text}"))
}

#[test]
fn a_group_whose_covered_service_cannot_move_moves_no_lease_of_the_others() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (web, api) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(web, api, &starts, &seen));
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    assert_success(&procly.procly_in(&main, &["down", "dev"]));
    // web, granted first, could move, api, granted next, cannot.
    let (new_web, new_api) = (free_port(), free_port());
    write(&main, "procly.toml", &monorepo(new_web, new_api, &starts, &seen));
    let foreign = std::net::TcpListener::bind(("127.0.0.1", new_api)).expect("hold the new declared port of api");

    let refused = procly.procly_in(&main, &["up", "dev"]);

    assert_eq!(refused.status.code(), Some(125), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains(&format!("the declared port {new_api} of Port name http of service api")),
        "{}",
        stderr(&refused)
    );
    assert_eq!(stored_lease(&procly, "web"), u64::from(web));
    assert_eq!(stored_lease(&procly, "api"), u64::from(api));
    drop(foreign);
}

#[test]
fn restart_of_a_group_whose_declarations_were_crossed_while_it_ran_moves_each_lease_to_its_declared_port() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (first, second) = (free_port(), free_port());
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    write(&main, "procly.toml", &monorepo(first, second, &starts, &seen));
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    // Swapped while the Group runs, each port is held by its own tree.
    write(&main, "procly.toml", &monorepo(second, first, &starts, &seen));

    let restarted = procly.procly_in(&main, &["restart", "dev"]);

    assert_success(&restarted);
    assert_eq!(stored_lease(&procly, "web"), u64::from(second));
    assert_eq!(stored_lease(&procly, "api"), u64::from(first));
    assert!(listens(first) && listens(second));
}

/// The refusal of the Group `dev` while `service` runs on its own, as `procly` prints it.
fn refusal_over(service: &str) -> String {
    format!(
        "procly: cannot start group dev, the services it covers run on their own: {service}, stop them first with \
         `procly down {service}`\n"
    )
}

/// A Process service `name` listening on its Lease, declared as `port`, with `extra` keys.
fn server_service(name: &str, port: u16, extra: &str) -> String {
    format!(
        "[services.{name}]\nrun = '{server} --port {{ports.http}}'\nports = {{ http = {port} }}\n{extra}",
        server = test_server().display(),
    )
}

/// A Repository whose Main worktree declares the monorepo, followed by `more`. The keys `more` starts with belong to
/// `dev`, the last table of the monorepo.
fn monorepo_with(procly: &Procly, more: &str) -> std::path::PathBuf {
    let main = git_repository(procly.scratch(), "app");
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    let config = format!("{}{more}", monorepo(free_port(), free_port(), &starts, &seen));
    write(&main, "procly.toml", &config);
    main
}

/// Runs each of `commands` and checks that it is refused with `code`, prints nothing on stdout and leaves every Service
/// of the Worktree `dir` as it was. Returns what each one printed on stderr.
fn refused_leaving_everything(procly: &Procly, dir: &Path, commands: &[&[&str]], code: i32) -> Vec<String> {
    let before = service_rows(procly, dir);
    commands
        .iter()
        .map(|args| {
            let refused = procly.procly_in(dir, args);
            assert_eq!(
                refused.status.code(),
                Some(code),
                "{args:?}, stderr: {}",
                stderr(&refused)
            );
            assert_eq!(stdout(&refused), "", "{args:?}");
            assert_eq!(service_rows(procly, dir), before, "{args:?}");
            stderr(&refused)
        })
        .collect()
}

#[test]
fn up_without_arguments_starts_nothing_before_a_group_it_must_refuse() {
    let procly = Procly::new();
    // `aaa` comes before `dev` in the start order.
    let main = monorepo_with(&procly, &server_service("aaa", free_port(), ""));
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    let printed = refused_leaving_everything(&procly, &main, &[&["up"], &["up", "--json"]], 5);

    assert_eq!(printed, [refusal_over("web"), refusal_over("web")]);
}

#[test]
fn up_of_a_group_starts_none_of_what_it_needs_before_refusing() {
    let procly = Procly::new();
    let db = server_service("db", free_port(), "");
    let main = monorepo_with(&procly, &format!("needs = ['db']\n{db}"));
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    let printed = refused_leaving_everything(&procly, &main, &[&["up", "dev"], &["up", "dev", "--json"]], 5);

    assert_eq!(printed, [refusal_over("web"), refusal_over("web")]);
}

#[test]
fn up_of_a_service_starts_nothing_ordered_before_a_group_it_must_refuse() {
    let procly = Procly::new();
    let db = server_service("db", free_port(), "");
    let e2e = server_service("e2e", free_port(), "needs = ['db', 'dev']\n");
    let main = monorepo_with(&procly, &format!("{db}{e2e}"));
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    let printed = refused_leaving_everything(&procly, &main, &[&["up", "e2e"], &["up", "e2e", "--json"]], 5);

    assert_eq!(printed, [refusal_over("web"), refusal_over("web")]);
}

#[test]
fn restart_of_a_service_that_needs_a_refused_group_leaves_it_running() {
    let procly = Procly::new();
    let e2e = server_service("e2e", free_port(), "needs = ['dev']\n");
    let main = monorepo_with(&procly, &e2e);
    assert_success(&procly.procly_in(&main, &["up", "e2e"]));
    assert_success(&procly.procly_in(&main, &["down", "dev"]));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    assert!(
        service_rows(&procly, &main)
            .iter()
            .any(|(name, _, state)| name == "e2e" && state == "healthy")
    );

    let printed = refused_leaving_everything(&procly, &main, &[&["restart", "e2e"], &["restart", "e2e", "--json"]], 5);

    assert_eq!(printed, [refusal_over("web"), refusal_over("web")]);
}

#[test]
fn restart_of_a_group_starts_none_of_what_it_needs_over_a_covered_service_running_on_its_own() {
    let procly = Procly::new();
    let db = server_service("db", free_port(), "");
    let main = monorepo_with(&procly, &format!("needs = ['db']\n{db}"));
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    assert_success(&procly.procly_in(&main, &["down", "dev"]));
    assert_success(&procly.procly_in(&main, &["down", "db"]));
    // `down dev` does not stop `api`, which now runs on its own: the Restart stops only `dev`.
    assert_success(&procly.procly_in(&main, &["up", "api"]));

    let printed = refused_leaving_everything(&procly, &main, &[&["restart", "dev"]], 5);

    assert_eq!(printed, [refusal_over("api")]);
}

/// A Repository where the Group `dev` covers `web` alone while it runs and `extra` runs on its own, whose configuration
/// then makes `dev` cover `extra` too.
fn running_group_that_now_covers_a_service_running_on_its_own(procly: &Procly) -> std::path::PathBuf {
    let main = git_repository(procly.scratch(), "app");
    let services = format!(
        "{}{}",
        server_service("web", free_port(), ""),
        server_service("extra", free_port(), "")
    );
    let dev = |covers: &str| {
        format!(
            "{services}[services.dev]\ncovers = [{covers}]\nrun = '{server} --port $PORT_WEB_HTTP'\n",
            server = test_server().display(),
        )
    };
    write(&main, "procly.toml", &dev("'web'"));
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    assert_success(&procly.procly_in(&main, &["up", "extra"]));
    write(&main, "procly.toml", &dev("'web', 'extra'"));
    main
}

#[test]
fn up_reuses_a_running_group_even_when_a_service_it_covers_runs_on_its_own() {
    let procly = Procly::new();
    let main = running_group_that_now_covers_a_service_running_on_its_own(&procly);
    let before = service_rows(&procly, &main);

    let reused = procly.procly_in(&main, &["up"]);

    assert_success(&reused);
    assert!(stdout(&reused).starts_with("dev reused"), "{}", stdout(&reused));
    assert_eq!(service_rows(&procly, &main), before);
}

#[test]
fn restart_of_a_running_group_over_a_service_running_on_its_own_leaves_the_group_running() {
    let procly = Procly::new();
    let main = running_group_that_now_covers_a_service_running_on_its_own(&procly);

    let printed = refused_leaving_everything(&procly, &main, &[&["restart", "dev"]], 5);

    assert_eq!(printed, [refusal_over("extra")]);
}

#[test]
fn restart_of_a_group_nothing_started_is_refused_for_the_group_before_the_missing_environment() {
    let procly = Procly::new();
    let main = monorepo_with(&procly, "");
    assert_success(&procly.procly_in(&main, &["up", "web"]));

    let printed = refused_leaving_everything(&procly, &main, &[&["restart", "dev"]], 5);

    assert_eq!(printed, [refusal_over("web")]);
}

#[test]
fn a_refused_up_still_holds_its_environment_for_a_restart() {
    let procly = Procly::new();
    let main = monorepo_with(&procly, "");
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    assert_eq!(procly.procly_in(&main, &["up", "dev"]).status.code(), Some(5));
    assert_success(&procly.procly_in(&main, &["down", "web"]));

    assert_success(&procly.procly_in(&main, &["restart", "dev"]));
}

/// A Repository where `e2e` needs `needs`, in this order, among `db` and the Group `dev`, with every refusal in place
/// at once: the declared port of `db` moved to one that the returned listener holds, and `web` runs on its own while
/// `dev` is stopped. `e2e` runs.
fn both_refusals_in_one_plan(procly: &Procly, needs: &str) -> (std::path::PathBuf, std::net::TcpListener, u16) {
    let main = git_repository(procly.scratch(), "app");
    let (starts, seen) = (procly.scratch().join("starts"), procly.scratch().join("seen"));
    let monorepo = monorepo(free_port(), free_port(), &starts, &seen);
    let e2e = server_service("e2e", free_port(), &format!("needs = [{needs}]\n"));
    let (old, new) = (free_port(), free_port());
    let config = |db: u16| format!("{monorepo}{}{e2e}", server_service("db", db, ""));
    write(&main, "procly.toml", &config(old));
    assert_success(&procly.procly_in(&main, &["up", "e2e"]));
    assert_success(&procly.procly_in(&main, &["down", "db"]));
    assert_success(&procly.procly_in(&main, &["down", "dev"]));
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    write(&main, "procly.toml", &config(new));
    let foreign = std::net::TcpListener::bind(("127.0.0.1", new)).expect("hold the new declared port of db");
    (main, foreign, new)
}

#[test]
fn a_declared_port_refused_before_a_group_in_the_start_order_wins_and_nothing_moves() {
    let procly = Procly::new();
    let (main, _foreign, new) = both_refusals_in_one_plan(&procly, "'db', 'dev'");

    let printed = refused_leaving_everything(&procly, &main, &[&["up", "e2e"], &["restart", "e2e"]], 125);

    for stderr in printed {
        assert!(
            stderr.contains(&format!("the declared port {new} of Port name http of service db")),
            "{stderr}"
        );
    }
}

#[test]
fn a_group_refused_before_a_declared_port_in_the_start_order_wins_and_nothing_moves() {
    let procly = Procly::new();
    let (main, _foreign, _) = both_refusals_in_one_plan(&procly, "'dev', 'db'");

    let printed = refused_leaving_everything(&procly, &main, &[&["up", "e2e"], &["restart", "e2e"]], 5);

    assert_eq!(printed, [refusal_over("web"), refusal_over("web")]);
}

#[test]
fn up_without_arguments_starts_nothing_before_a_declared_port_it_must_refuse() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let aaa = server_service("aaa", free_port(), "");
    let (old, new) = (free_port(), free_port());
    let config = |zzz: u16| format!("{aaa}{}", server_service("zzz", zzz, ""));
    write(&main, "procly.toml", &config(old));
    assert_success(&procly.procly_in(&main, &["up", "zzz"]));
    assert_success(&procly.procly_in(&main, &["down", "zzz"]));
    write(&main, "procly.toml", &config(new));
    let _foreign = std::net::TcpListener::bind(("127.0.0.1", new)).expect("hold the new declared port of zzz");

    let printed = refused_leaving_everything(&procly, &main, &[&["up"], &["up", "--json"]], 125);

    for stderr in printed {
        assert!(stderr.contains(&format!("declared port {new}")), "{stderr}");
    }
}

/// A Process service `name` that creates `reached` when it starts, then listens on its Lease, declared as `port`, only
/// once `gate` exists, so that a test acts while an `up` that has checked its start order still waits for it.
fn gated_service(name: &str, port: u16, reached: &Path, gate: &Path) -> String {
    format!(
        "[services.{name}]\nrun = \"touch {reached}; while [ ! -e {gate} ]; do sleep 0.05; done; \
         exec {server} --port {{ports.http}}\"\nports = {{ http = {port} }}\n",
        reached = reached.display(),
        gate = gate.display(),
        server = test_server().display(),
    )
}

/// `procly up dev` from `dir`, left running.
fn spawn_up_dev(procly: &Procly, dir: &Path) -> std::process::Child {
    procly
        .command()
        .current_dir(dir)
        .args(["up", "dev"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the procly binary runs")
}

#[test]
fn a_declared_port_taken_while_up_runs_still_refuses_the_group_without_moving_a_lease() {
    let procly = Procly::new();
    let main = git_repository(procly.scratch(), "app");
    let (reached, gate) = (procly.scratch().join("reached"), procly.scratch().join("gate"));
    let slow = gated_service("slow", free_port(), &reached, &gate);
    // No template reads the Leases of `web` and `api`, which would move them at the start of `slow`.
    let config = |web: u16, api: u16| {
        format!(
            "{}{}[services.dev]\ncovers = ['web', 'api']\nneeds = ['slow']\n\
             run = '{server} --port $PORT_WEB_HTTP & exec {server} --port $PORT_API_HTTP'\n{slow}",
            server_service("web", web, ""),
            server_service("api", api, ""),
            server = test_server().display(),
        )
    };
    let (web, api) = (free_port(), free_port());
    write(&main, "procly.toml", &config(web, api));
    std::fs::write(&gate, "").expect("open the gate");
    assert_success(&procly.procly_in(&main, &["up", "dev"]));
    assert_success(&procly.procly_in(&main, &["down"]));
    std::fs::remove_file(&gate).expect("close the gate");
    std::fs::remove_file(&reached).expect("forget the first start");
    let (new_web, new_api) = (free_port(), free_port());
    write(&main, "procly.toml", &config(new_web, new_api));
    let up = spawn_up_dev(&procly, &main);
    eventually("the first Service of the start order to start", || reached.exists());
    let _foreign = std::net::TcpListener::bind(("127.0.0.1", new_api)).expect("hold the new declared port of api");
    std::fs::write(&gate, "").expect("open the gate");

    let refused = up.wait_with_output().expect("up ends");

    assert_eq!(refused.status.code(), Some(125), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains(&format!("the declared port {new_api} of Port name http of service api")),
        "{}",
        stderr(&refused)
    );
    assert_eq!(stored_lease(&procly, "web"), u64::from(web));
}

#[test]
fn a_service_started_on_its_own_while_up_runs_still_gets_the_group_refused() {
    let procly = Procly::new();
    let (reached, gate) = (procly.scratch().join("reached"), procly.scratch().join("gate"));
    let slow = gated_service("slow", free_port(), &reached, &gate);
    let main = monorepo_with(&procly, &format!("needs = ['slow']\n{slow}"));
    let up = spawn_up_dev(&procly, &main);
    eventually("the first Service of the start order to start", || reached.exists());
    assert_success(&procly.procly_in(&main, &["up", "web"]));
    std::fs::write(&gate, "").expect("open the gate");

    let refused = up.wait_with_output().expect("up ends");

    assert_eq!(refused.status.code(), Some(5), "{}", stderr(&refused));
    assert_eq!(stderr(&refused), refusal_over("web"));
}

//! What `up` says of a port it gives an `http://` URL and that answers TLS, which a TCP health check does not see.

mod common;

use std::io::Read as _;
use std::path::PathBuf;

use common::{
    Procly, assert_success, eventually, free_port, git_repository, json_succeeded, require_docker, stderr, stdout,
    test_server,
};

struct Fixture {
    procly: Procly,
    main: PathBuf,
    port: u16,
}

impl Fixture {
    /// A Repository whose `procly.toml` is `config`, where `{server}` is the command of a test server that tells each
    /// TLS greeting it gets, and `{port}` a free port.
    fn new(config: &str) -> Self {
        let procly = Procly::new();
        let main = git_repository(procly.scratch(), "app");
        let port = free_port();
        let greetings = procly.scratch().join("greetings");
        let server = format!(
            "exec {} --greetings {} --port {port}",
            test_server().display(),
            greetings.display()
        );
        let config = config.replace("{server}", &server).replace("{port}", &port.to_string());
        std::fs::write(main.join("procly.toml"), config).expect("write the config");
        Self { procly, main, port }
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.procly.procly_in(&self.main, args)
    }

    /// How long, in milliseconds, the server waited for the end of a line in each TLS greeting it got.
    fn greetings(&self) -> Vec<u64> {
        std::fs::read_to_string(self.procly.scratch().join("greetings"))
            .unwrap_or_default()
            .lines()
            .map(|ms| ms.parse().expect("a number of milliseconds"))
            .collect()
    }
}

/// A Service `api` whose Port `http` answers TLS only.
const TLS_ONLY: &str = "[services.api]\nrun = '{server} --tls'\nports = { http = {port} }\n";

#[test]
fn up_warns_when_a_port_it_gives_an_http_url_answers_tls() {
    let fixture = Fixture::new(TLS_ONLY);
    let port = fixture.port;

    let up = fixture.run(&["up", "api"]);

    assert_success(&up);
    assert_eq!(
        stdout(&up),
        format!("api started http://localhost:{port} port {port}\n")
    );
    let warning = stderr(&up);
    assert_eq!(warning.lines().count(), 1, "{warning}");
    for expected in ["api", "port http", &port.to_string(), "https in procly.toml"] {
        assert!(warning.contains(expected), "{expected:?} is missing: {warning}");
    }
}

#[test]
fn up_json_holds_the_warning_in_the_warnings_of_the_service() {
    let fixture = Fixture::new(TLS_ONLY);

    let document = json_succeeded(&fixture.run(&["up", "api", "--json"]));

    let service = &document["services"][0];
    assert_eq!(
        service["url"],
        format!("http://localhost:{}", fixture.port),
        "{document}"
    );
    let warnings = service["warnings"].as_array().expect("the warnings of api");
    assert_eq!(warnings.len(), 1, "{document}");
    assert!(
        warnings[0]
            .as_str()
            .is_some_and(|warning| warning.contains("port http of api")),
        "{document}"
    );
}

#[test]
fn a_reuse_repeats_the_warning_without_greeting_the_server_again() {
    let fixture = Fixture::new(TLS_ONLY);
    let first = fixture.run(&["up", "api"]);

    let again = fixture.run(&["up", "api"]);

    assert_success(&again);
    assert!(stdout(&again).starts_with("api reused "), "{}", stdout(&again));
    assert_ne!(stderr(&again), "");
    assert_eq!(stderr(&again), stderr(&first));
    assert_eq!(fixture.greetings().len(), 1);
}

#[test]
fn two_up_waiting_for_the_same_start_greet_the_server_once_and_both_warn() {
    let fixture = Fixture::new("[services.api]\nrun = '{server} --tls --after 1000'\nports = { http = {port} }\n");
    // So that both find a Daemon that runs.
    assert_success(&fixture.run(&["status"]));

    let ups = std::thread::scope(|scope| {
        let up = || fixture.run(&["up", "api"]);
        let both = [scope.spawn(up), scope.spawn(up)];
        both.map(|up| up.join().expect("procly up runs"))
    });

    for up in ups {
        assert_success(&up);
        assert!(stderr(&up).contains("port http of api"), "{}", stderr(&up));
    }
    assert_eq!(fixture.greetings().len(), 1);
}

#[test]
fn a_restart_greets_the_server_again_and_warns() {
    let fixture = Fixture::new(TLS_ONLY);
    assert_success(&fixture.run(&["up", "api"]));

    let restarted = fixture.run(&["restart", "api"]);

    assert_success(&restarted);
    assert!(
        stderr(&restarted).contains("port http of api"),
        "{}",
        stderr(&restarted)
    );
    assert_eq!(fixture.greetings().len(), 2);
}

#[test]
fn an_automatic_restart_after_a_crash_does_not_greet_the_server_again() {
    let pids = tempfile::NamedTempFile::new().expect("a file for the pids");
    let fixture = Fixture::new(&format!(
        "[services.api]\nrun = 'echo $$ >> {}; {{server}} --tls'\nports = {{ http = {{port}} }}\n",
        pids.path().display()
    ));
    let started = || {
        let pids = std::fs::read_to_string(pids.path()).unwrap_or_default();
        pids.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    assert_success(&fixture.run(&["up", "api"]));
    let pid = started()[0].parse().expect("a pid");

    nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGKILL)
        .expect("kill the server");
    eventually("the Service to start again", || started().len() == 2);
    let reused = fixture.run(&["up", "api"]);

    assert_success(&reused);
    assert!(stdout(&reused).starts_with("api reused "), "{}", stdout(&reused));
    assert!(stderr(&reused).contains("port http of api"), "{}", stderr(&reused));
    assert_eq!(fixture.greetings().len(), 1);
}

#[test]
fn a_service_a_previous_daemon_started_is_warned_of_too() {
    let fixture = Fixture::new(TLS_ONLY);
    assert_success(&fixture.run(&["up", "api"]));
    fixture.procly.kill_daemon();

    let reused = fixture.run(&["up", "api"]);

    assert_success(&reused);
    assert!(stdout(&reused).starts_with("api reused "), "{}", stdout(&reused));
    assert!(stderr(&reused).contains("port http of api"), "{}", stderr(&reused));
}

#[test]
fn a_plain_http_server_gets_no_warning_and_answers_the_greeting_at_once() {
    let fixture = Fixture::new("[services.api]\nrun = '{server}'\nports = { http = {port} }\n");

    let up = fixture.run(&["up", "api"]);

    assert_success(&up);
    assert_eq!(stderr(&up), "");
    // The server reads a line before it answers, so without one in the greeting it waits until Procly gives up, 1 s later.
    let greetings = fixture.greetings();
    assert_eq!(greetings.len(), 1, "{greetings:?}");
    assert!(greetings[0] < 500, "the server waited for a line: {greetings:?}");
}

#[test]
fn a_server_that_never_answers_gets_no_warning() {
    let fixture = Fixture::new("[services.api]\nrun = '{server} --silent'\nports = { http = {port} }\n");

    let up = fixture.run(&["up", "api"]);

    assert_success(&up);
    assert_eq!(stderr(&up), "");
    assert_eq!(fixture.greetings().len(), 1);
}

#[test]
fn a_port_that_has_no_http_url_or_was_just_answered_over_http_is_not_greeted() {
    for config in [
        "[services.api]\nrun = '{server} --tls'\nports = { https = {port} }\n",
        "[services.api]\nrun = '{server}'\nports = { http = {port} }\nhealth = { path = '/' }\n",
    ] {
        let fixture = Fixture::new(config);

        let up = fixture.run(&["up", "api"]);

        assert_success(&up);
        assert_eq!(stderr(&up), "", "{config}");
        assert_eq!(fixture.greetings(), Vec::<u64>::new(), "{config}");
    }
}

#[test]
fn a_port_for_a_foreign_process_is_not_greeted_and_the_one_the_health_check_probes_is_whatever_its_name() {
    let other = free_port();
    let fixture = Fixture::new(&format!(
        "[services.api]\nrun = '{{server}} --tls --also {other}'\nhealth = {{ port = 'web' }}\n\
         ports = {{ web = {{port}}, http = {{ port = {other}, foreign = true }} }}\n"
    ));

    let up = fixture.run(&["up", "api"]);

    assert_success(&up);
    let warnings = stderr(&up);
    assert_eq!(warnings.lines().count(), 1, "{warnings}");
    assert!(warnings.contains("port web of api"), "{warnings}");
    assert_eq!(fixture.greetings().len(), 1);
}

#[test]
fn a_group_is_warned_of_the_services_it_covers() {
    let fixture = Fixture::new(
        "[services.api]\nrun = '{server}'\nports = { http = {port} }\n\
         [services.dev]\ncovers = ['api']\nrun = '{server} --tls'\n",
    );

    for (service, outcome) in [("dev", "started"), ("api", "reused")] {
        let up = fixture.run(&["up", service]);

        assert_success(&up);
        assert!(stdout(&up).contains(outcome), "{}", stdout(&up));
        let warnings = stderr(&up);
        assert_eq!(warnings.lines().count(), 1, "{warnings}");
        assert!(warnings.contains("port http of api"), "{warnings}");
    }
    assert_eq!(fixture.greetings().len(), 1);
}

/// Removes the container and the network of a test project when the test ends, passed or failed.
struct Project(String);

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::process::Command::new("docker")
            .args(["compose", "-p", &self.0, "down", "--volumes", "--remove-orphans"])
            .output();
    }
}

#[test]
fn docker_a_compose_service_gets_no_warning() {
    let Some(_docker) = require_docker() else {
        return;
    };
    let fixture = Fixture::new(
        "[services.api]\ncompose = 'api'\nports = { http = {port} }\n\
         env = { API_PORT = '{services.api.ports.http}' }\n",
    );
    let project = Project(format!("pcl-{}-0", std::process::id()));
    // Answers the alert of `--tls` to whoever connects.
    std::fs::write(
        fixture.main.join("compose.yaml"),
        format!(
            "name: {}\nservices:\n  api:\n    image: alpine\n    init: true\n    command: [\"nc\", \"-lk\", \"-p\", \"80\", \"-e\", \
             \"printf\", '\\025\\003\\003\\000\\002\\002\\050']\n    ports:\n      - \"${{API_PORT:-1}}:80\"\n",
            project.0
        ),
    )
    .expect("write the compose file");

    let up = fixture.run(&["up", "api"]);

    assert_success(&up);
    let port = fixture.port;
    assert_eq!(
        stdout(&up),
        format!("api started http://localhost:{port} port {port}\n")
    );
    assert_eq!(stderr(&up), "");
    // A greeting would have taken it for a TLS server.
    eventually("the container to answer as a TLS server does", || {
        let mut answer = [0];
        let read =
            std::net::TcpStream::connect(("127.0.0.1", port)).and_then(|mut stream| stream.read_exact(&mut answer));
        read.is_ok() && answer == [0x15]
    });
}

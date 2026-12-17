//! The signal that stops a Service, and what is said of one that only the `SIGKILL` of the stop timeout ended.

mod common;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{Procly, assert_success, eventually, git_repository, json_succeeded, stderr, stdout};

/// Well under the 5 s of the stop timeout, and long enough for a busy machine to end a shell that was signalled.
const PROMPT: Duration = Duration::from_secs(4);

/// The Repository of a test, whose Services are shells that write each signal they get to a file. As the dev server of
/// `AdonisJS` does, they survive `SIGTERM` and end on `SIGINT`, about 1 s later, so that a second signal would be seen.
struct Fixture {
    procly: Procly,
    main: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let procly = Procly::new();
        let main = git_repository(procly.scratch(), "app");
        Self { procly, main }
    }

    /// The command of the Service `name`, which ends by itself after 60 s, so that a test that fails never leaves it
    /// running. `on_term` is what it does on `SIGTERM` once it has written it.
    fn command(&self, name: &str, on_term: &str) -> String {
        let script = self.procly.scratch().join(format!("{name}.sh"));
        std::fs::write(
            &script,
            format!(
                "trap 'echo SIGTERM >> {signals}; {on_term}' TERM\n\
                 trap 'echo SIGINT >> {signals}; n=1180' INT\n\
                 n=0\n\
                 echo ready >> {ready}\n\
                 while [ $n -lt 1200 ]; do sleep 0.05; n=$((n + 1)); done\n",
                signals = self.signals_of(name).display(),
                ready = self.ready(name).display(),
            ),
        )
        .expect("write the script");
        format!("exec /bin/sh {}", script.display())
    }

    /// The command of a Service that survives `SIGTERM`.
    fn stubborn(&self, name: &str) -> String {
        self.command(name, ":")
    }

    fn signals_of(&self, name: &str) -> PathBuf {
        self.procly.scratch().join(format!("{name}.signals"))
    }

    fn ready(&self, name: &str) -> PathBuf {
        self.procly.scratch().join(format!("{name}.ready"))
    }

    /// The signals the Service `name` got, in the order it got them.
    fn signals(&self, name: &str) -> Vec<String> {
        lines(&self.signals_of(name))
    }

    /// How many times the Daemon logged that it killed the Service `name` at the stop timeout.
    fn kills_logged(&self, name: &str) -> usize {
        self.procly
            .daemon_log()
            .lines()
            .filter(|line| {
                line.contains(&format!("service {name} of "))
                    && line.contains("/app did not stop on SIGTERM within 5s, it was killed")
            })
            .count()
    }

    fn configure(&self, config: &str) {
        std::fs::write(self.main.join("procly.toml"), config).expect("write the config");
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        self.procly.procly_in(&self.main, args)
    }

    /// Starts every Service of `procly.toml` and waits until each shell of `names` has set its traps.
    fn up(&self, names: &[&str]) {
        assert_success(&self.run(&["up"]));
        for name in names {
            eventually("the shell to set its traps", || self.ready(name).exists());
        }
    }
}

fn lines(file: &Path) -> Vec<String> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[test]
fn down_sends_the_stop_signal_a_service_declares_in_place_of_sigterm() {
    let fixture = Fixture::new();
    fixture.configure(&format!(
        "[services.api]\nrun = '{}'\nstop_signal = 'SIGINT'\n",
        fixture.stubborn("api")
    ));
    fixture.up(&["api"]);

    let asked = Instant::now();
    let down = fixture.run(&["down", "api"]);

    assert_success(&down);
    assert!(
        asked.elapsed() < PROMPT,
        "the stop ran to its timeout: {:?}",
        asked.elapsed()
    );
    assert_eq!(stdout(&down), "api stopped\n");
    assert_eq!(stderr(&down), "");
    assert_eq!(fixture.signals("api"), ["SIGINT"]);
}

#[test]
fn down_names_the_service_only_the_stop_timeout_ended_and_the_key_that_may_stop_it() {
    let fixture = Fixture::new();
    fixture.configure(&format!("[services.api]\nrun = '{}'\n", fixture.stubborn("api")));
    fixture.up(&["api"]);

    let down = fixture.run(&["down", "api"]);

    assert_success(&down);
    assert_eq!(stdout(&down), "api stopped\n");
    let message = stderr(&down);
    assert_eq!(message.lines().count(), 1, "{message}");
    for expected in ["api", "SIGTERM", "5s", "stop_signal"] {
        assert!(message.contains(expected), "{expected} is missing: {message}");
    }
    assert_eq!(fixture.signals("api"), ["SIGTERM"]);
    assert_eq!(fixture.kills_logged("api"), 1, "{}", fixture.procly.daemon_log());
}

#[test]
fn down_json_tells_the_services_that_were_killed_among_the_ones_it_stopped() {
    let fixture = Fixture::new();
    fixture.configure(&format!(
        "[services.api]\nrun = '{}'\n[services.web]\nrun = '{}'\n",
        fixture.stubborn("api"),
        fixture.command("web", "exit 0")
    ));
    fixture.up(&["api", "web"]);

    let document = json_succeeded(&fixture.run(&["down", "--json"]));

    assert_eq!(document["stopped"], serde_json::json!(["api", "web"]), "{document}");
    assert_eq!(document["killed"], serde_json::json!(["api"]), "{document}");
    assert_eq!(fixture.kills_logged("web"), 0, "{}", fixture.procly.daemon_log());
}

#[test]
fn down_json_tells_that_nothing_was_killed() {
    let fixture = Fixture::new();
    fixture.configure(&format!(
        "[services.api]\nrun = '{}'\nstop_signal = 'SIGINT'\n",
        fixture.stubborn("api")
    ));
    fixture.up(&["api"]);

    let document = json_succeeded(&fixture.run(&["down", "api", "--json"]));

    assert_eq!(document["killed"], serde_json::json!([]), "{document}");
}

#[test]
fn a_task_in_a_process_group_of_its_own_gets_the_stop_signal_of_its_service_once() {
    let fixture = Fixture::new();
    let task = fixture.stubborn("task");
    // A shell with no job control has what it starts with `&` ignore `SIGINT`, which `perl` takes back for the task.
    fixture.configure(&format!(
        "[services.api]\nrun = '''perl -e '$SIG{{INT}} = q(DEFAULT); setpgrp(0, 0); exec @ARGV' {} & exec sleep 60'''\n\
         stop_signal = 'SIGINT'\n",
        task.trim_start_matches("exec ")
    ));
    fixture.up(&["task"]);

    let document = json_succeeded(&fixture.run(&["down", "api", "--json"]));

    assert_eq!(document["killed"], serde_json::json!([]), "{document}");
    assert_eq!(fixture.signals("task"), ["SIGINT"]);
}

#[test]
fn a_group_is_stopped_with_its_own_stop_signal() {
    let fixture = Fixture::new();
    fixture.configure(&format!(
        "[services.api]\nrun = 'exec sleep 60'\n\
         [services.dev]\ncovers = ['api']\nrun = '{}'\nstop_signal = 'SIGINT'\n",
        fixture.stubborn("dev")
    ));
    fixture.up(&["dev"]);

    let document = json_succeeded(&fixture.run(&["down", "dev", "--json"]));

    assert_eq!(document["killed"], serde_json::json!([]), "{document}");
    assert_eq!(fixture.signals("dev"), ["SIGINT"]);
}

#[test]
fn a_reattached_service_is_stopped_with_the_signal_it_was_started_with() {
    let fixture = Fixture::new();
    let run = fixture.stubborn("api");
    fixture.configure(&format!("[services.api]\nrun = '{run}'\nstop_signal = 'SIGINT'\n"));
    fixture.up(&["api"]);

    fixture.procly.kill_daemon();
    fixture.configure(&format!("[services.api]\nrun = '{run}'\n"));

    let document = json_succeeded(&fixture.run(&["down", "api", "--json"]));
    assert_eq!(document["stopped"], serde_json::json!(["api"]), "{document}");
    assert_eq!(document["killed"], serde_json::json!([]), "{document}");
    assert_eq!(fixture.signals("api"), ["SIGINT"]);
}

#[test]
fn a_service_recorded_before_the_key_existed_is_stopped_with_sigterm() {
    let fixture = Fixture::new();
    fixture.configure(&format!(
        "[services.api]\nrun = '{}'\nstop_signal = 'SIGINT'\n",
        fixture.stubborn("api")
    ));
    fixture.up(&["api"]);

    fixture.procly.kill_daemon();
    let record = fixture.procly.state_dir().join("services.json");
    let mut document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record).expect("read the record")).expect("the record is JSON");
    let service = document["services"][0].as_object_mut().expect("the record of api");
    assert!(
        service.remove("stop_signal").is_some(),
        "the record holds no stop signal"
    );
    std::fs::write(&record, document.to_string()).expect("write the record");

    let document = json_succeeded(&fixture.run(&["down", "api", "--json"]));
    assert_eq!(document["killed"], serde_json::json!(["api"]), "{document}");
    assert_eq!(fixture.signals("api"), ["SIGTERM"]);
    assert_eq!(fixture.kills_logged("api"), 1, "{}", fixture.procly.daemon_log());
}

#[test]
fn another_signal_and_a_stop_signal_on_a_compose_service_are_refused() {
    let fixture = Fixture::new();

    for config in [
        "[services.api]\nrun = 'exec sleep 60'\nstop_signal = 'SIGHUP'\n",
        "[services.db]\ncompose = 'db'\nstop_signal = 'SIGINT'\n",
    ] {
        fixture.configure(config);
        let refused = fixture.run(&["up"]);
        assert_eq!(refused.status.code(), Some(125), "{}", stdout(&refused));
        assert!(stderr(&refused).contains("stop_signal"), "{}", stderr(&refused));
    }
}
